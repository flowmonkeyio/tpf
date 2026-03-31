//! Shared filter metadata used across command execution, stdin filtering, and MCP reads.

#[derive(Debug, Clone)]
pub struct FilterContext {
    pub source_cmd: String,
    pub normalized_cmd: String,
    pub effective_cmd: Option<String>,
    pub normalized_effective_cmd: Option<String>,
    pub injected_profile: Option<String>,
    pub route: String,
    pub content_kind: String,
    pub exit_code: i32,
    pub session_id: Option<String>,
    pub artifact_id: Option<String>,
    pub parent_artifact_id: Option<String>,
    pub read_path: Option<String>,
    pub read_offset: Option<usize>,
    pub read_limit: Option<usize>,
    pub read_mode: Option<String>,
    pub content_hash: Option<String>,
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
            effective_cmd: None,
            normalized_effective_cmd: None,
            injected_profile: None,
            route,
            content_kind,
            exit_code,
            session_id: std::env::var("TPF_SESSION_ID")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            artifact_id: None,
            parent_artifact_id: None,
            read_path: None,
            read_offset: None,
            read_limit: None,
            read_mode: None,
            content_hash: None,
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
        push_unique_command(&mut commands, self.effective_cmd.as_deref().unwrap_or(""));
        push_unique_command(
            &mut commands,
            self.effective_cmd
                .as_deref()
                .map(crate::utils::extract_first_pipe_segment)
                .unwrap_or(""),
        );
        push_unique_command(
            &mut commands,
            self.normalized_effective_cmd.as_deref().unwrap_or(""),
        );
        push_unique_command(
            &mut commands,
            self.normalized_effective_cmd
                .as_deref()
                .map(crate::utils::extract_first_pipe_segment)
                .unwrap_or(""),
        );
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

    pub fn with_read_metadata(
        mut self,
        read_path: impl Into<String>,
        read_offset: usize,
        read_limit: Option<usize>,
        read_mode: impl Into<String>,
        content_hash: impl Into<String>,
    ) -> Self {
        self.read_path = Some(read_path.into());
        self.read_offset = Some(read_offset);
        self.read_limit = read_limit;
        self.read_mode = Some(read_mode.into());
        self.content_hash = Some(content_hash.into());
        self
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_artifact_metadata(
        mut self,
        artifact_id: impl Into<String>,
        parent_artifact_id: Option<String>,
    ) -> Self {
        self.artifact_id = Some(artifact_id.into());
        self.parent_artifact_id = parent_artifact_id;
        self
    }

    pub fn with_effective_command(
        mut self,
        effective_cmd: impl Into<String>,
        injected_profile: impl Into<String>,
    ) -> Self {
        let effective_cmd = effective_cmd.into();
        let normalized_effective_cmd = normalize_source_command(&effective_cmd);
        let injected_profile = injected_profile.into();

        self.effective_cmd = Some(effective_cmd);
        self.normalized_effective_cmd = if normalized_effective_cmd.is_empty() {
            None
        } else {
            Some(normalized_effective_cmd)
        };
        if !injected_profile.trim().is_empty() {
            self.injected_profile = Some(injected_profile);
        }
        self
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

    if route == "read"
        || route == "mcp-read"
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
    fn test_matching_commands_prioritize_effective_command() {
        let ctx = FilterContext::from_parts("git status", None, None, 0, false, false, None)
            .with_effective_command(
                "git status --porcelain=v1 --branch",
                "git_status_porcelain_v1",
            );

        assert_eq!(
            ctx.matching_commands(),
            vec!["git status --porcelain=v1 --branch", "git status",]
        );
        assert_eq!(
            ctx.injected_profile.as_deref(),
            Some("git_status_porcelain_v1")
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

    #[test]
    fn test_with_read_metadata_sets_read_fields() {
        let ctx = FilterContext::from_parts(
            "read /tmp/demo.md",
            Some("read"),
            Some("read"),
            0,
            false,
            false,
            Some("codex".to_string()),
        )
        .with_read_metadata("/tmp/demo.md", 10, Some(25), "doc", "deadbeef");

        assert_eq!(ctx.read_path.as_deref(), Some("/tmp/demo.md"));
        assert_eq!(ctx.read_offset, Some(10));
        assert_eq!(ctx.read_limit, Some(25));
        assert_eq!(ctx.read_mode.as_deref(), Some("doc"));
        assert_eq!(ctx.content_hash.as_deref(), Some("deadbeef"));
    }

    #[test]
    fn test_filter_context_reads_session_from_env() {
        let prev = std::env::var("TPF_SESSION_ID").ok();
        std::env::set_var("TPF_SESSION_ID", "session-demo");
        let ctx = FilterContext::from_parts("git status", None, None, 0, false, false, None);
        assert_eq!(ctx.session_id.as_deref(), Some("session-demo"));
        std::env::remove_var("TPF_SESSION_ID");
        if let Some(value) = prev {
            std::env::set_var("TPF_SESSION_ID", value);
        }
    }
}
