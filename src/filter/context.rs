//! Shared filter metadata used across command execution, stdin filtering, and MCP reads.

#[derive(Debug, Clone)]
pub struct FilterContext {
    pub source_cmd: String,
    pub normalized_cmd: String,
    pub route: String,
    pub content_kind: String,
    pub exit_code: i32,
    pub project_path: String,
    pub llm_tool: String,
    pub llm_model: String,
    pub piped: bool,
    pub exec_mode: bool,
}

impl FilterContext {
    pub fn from_parts(
        source_cmd: &str,
        route: Option<&str>,
        content_kind: Option<&str>,
        exit_code: i32,
        piped: bool,
        exec_mode: bool,
        llm_tool_override: Option<String>,
    ) -> Self {
        let source_cmd = source_cmd.trim().to_string();
        let normalized_cmd = normalize_source_command(&source_cmd);
        let route = canonicalize_route(route.unwrap_or(if exec_mode { "exec" } else { "command" }));
        let content_kind = content_kind
            .map(normalize_content_kind)
            .filter(|kind| kind != "auto")
            .unwrap_or_else(|| infer_content_kind(&source_cmd, &normalized_cmd, &route));

        Self {
            source_cmd,
            normalized_cmd,
            route,
            content_kind,
            exit_code,
            project_path: crate::utils::resolve_project_root(),
            llm_tool: llm_tool_override
                .filter(|tool| !tool.trim().is_empty())
                .unwrap_or_else(|| std::env::var("TPF_LLM_TOOL").unwrap_or_default()),
            llm_model: std::env::var("TPF_LLM_MODEL").unwrap_or_default(),
            piped,
            exec_mode,
        }
    }

    pub fn matching_commands(&self) -> Vec<&str> {
        let mut commands = Vec::new();
        push_unique_command(&mut commands, self.source_cmd.as_str());
        push_unique_command(
            &mut commands,
            crate::utils::extract_first_pipe_segment(&self.source_cmd),
        );
        push_unique_command(&mut commands, self.normalized_cmd.as_str());
        push_unique_command(
            &mut commands,
            crate::utils::extract_first_pipe_segment(&self.normalized_cmd),
        );
        commands
    }
}

pub fn normalize_source_command(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let trimmed = trimmed.strip_prefix("tpf exec ").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return String::new();
    }

    let mut result = Vec::new();
    let mut skipping_prefix = true;

    for token in trimmed.split_whitespace() {
        if skipping_prefix {
            if token == "sudo" || token == "env" {
                continue;
            }
            if looks_like_env_assignment(token) {
                continue;
            }
            skipping_prefix = false;
        }
        result.push(token);
    }

    if result.is_empty() {
        trimmed.to_string()
    } else {
        result.join(" ")
    }
}

fn push_unique_command<'a>(commands: &mut Vec<&'a str>, candidate: &'a str) {
    if candidate.is_empty() || commands.contains(&candidate) {
        return;
    }
    commands.push(candidate);
}

fn looks_like_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_uppercase() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn canonicalize_route(route: &str) -> String {
    let route = route.trim().to_ascii_lowercase();
    if route.is_empty() {
        "command".to_string()
    } else {
        route
    }
}

fn normalize_content_kind(kind: &str) -> String {
    let kind = kind.trim().to_ascii_lowercase();
    if kind.is_empty() {
        "generic".to_string()
    } else {
        kind
    }
}

fn infer_content_kind(source_cmd: &str, normalized_cmd: &str, route: &str) -> String {
    let cmd = if !normalized_cmd.is_empty() {
        normalized_cmd
    } else {
        source_cmd
    }
    .to_ascii_lowercase();

    if route == "mcp-read"
        || cmd.starts_with("read ")
        || cmd.starts_with("sed ")
        || cmd.starts_with("nl ")
        || cmd.starts_with("cat ")
    {
        return "read".to_string();
    }

    if cmd.starts_with("cargo test")
        || cmd.starts_with("go test")
        || cmd.starts_with("pytest")
        || cmd.starts_with("npm test")
        || cmd.starts_with("yarn test")
        || cmd.contains(" jest ")
        || cmd.starts_with("jest ")
    {
        return "test".to_string();
    }

    if cmd.starts_with("jq ")
        || cmd.starts_with("psql ")
        || cmd.ends_with(".json")
        || cmd.contains(".json ")
    {
        return "structured".to_string();
    }

    if cmd.starts_with("rg ")
        || cmd.starts_with("grep ")
        || cmd.ends_with(".log")
        || cmd.ends_with(".jsonl")
        || cmd.contains(".log ")
        || cmd.contains(".jsonl ")
    {
        return "log".to_string();
    }

    "generic".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_source_command_strips_sudo_env_and_assignments() {
        assert_eq!(
            normalize_source_command(
                "sudo env RUST_LOG=debug GOFLAGS=-v cargo test -- --nocapture"
            ),
            "cargo test -- --nocapture"
        );
    }

    #[test]
    fn test_normalize_source_command_preserves_plain_commands() {
        assert_eq!(
            normalize_source_command("git diff -- src/main.rs"),
            "git diff -- src/main.rs"
        );
    }

    #[test]
    fn test_filter_context_defaults_for_prompt_compress() {
        let ctx = FilterContext::from_parts(
            "cargo test -- --nocapture",
            Some("prompt-compress"),
            Some("auto"),
            1,
            false,
            false,
            Some("codex".to_string()),
        );

        assert_eq!(ctx.route, "prompt-compress");
        assert_eq!(ctx.content_kind, "test");
        assert_eq!(ctx.exit_code, 1);
        assert_eq!(ctx.llm_tool, "codex");
    }

    #[test]
    fn test_matching_commands_returns_source_then_normalized() {
        let ctx = FilterContext::from_parts(
            "env PGPASSWORD=secret psql -c 'select 1'",
            Some("stdin"),
            None,
            0,
            false,
            false,
            None,
        );

        assert_eq!(
            ctx.matching_commands(),
            vec![
                "env PGPASSWORD=secret psql -c 'select 1'",
                "psql -c 'select 1'"
            ]
        );
    }

    #[test]
    fn test_matching_commands_include_primary_pipe_segment() {
        let ctx = FilterContext::from_parts(
            "env RUST_LOG=info cargo test -- --nocapture | grep FAIL",
            Some("prompt-compress"),
            None,
            1,
            true,
            false,
            None,
        );

        assert_eq!(
            ctx.matching_commands(),
            vec![
                "env RUST_LOG=info cargo test -- --nocapture | grep FAIL",
                "env RUST_LOG=info cargo test -- --nocapture",
                "cargo test -- --nocapture | grep FAIL",
                "cargo test -- --nocapture"
            ]
        );
    }
}
