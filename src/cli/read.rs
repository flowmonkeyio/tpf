//! First-class read path for token-aware file exploration.

use anyhow::{Context, Result};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};

pub fn run(
    file_path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    mode: String,
    numbered: bool,
    route: Option<String>,
    tool: Option<String>,
    verbose: bool,
) -> Result<()> {
    let timer = crate::tracking::TimedExecution::start();
    let config = crate::config::Config::load().unwrap_or_default();
    let recipe_book = crate::filter::recipes::RecipeBook::load();
    let raw = fs::read_to_string(&file_path)
        .with_context(|| format!("Failed to read file: {}", file_path))?;

    let start_line = offset.unwrap_or(1).max(1);
    let selected = select_lines(&raw, start_line, limit);
    let rendered = render_lines(&selected, start_line, numbered);
    let read_mode = resolve_read_mode(&file_path, &mode);
    let source_cmd = format!("read {}", file_path);
    let context = crate::filter::context::FilterContext::from_parts(
        &source_cmd,
        route.as_deref().or(Some("read")),
        Some("read"),
        0,
        false,
        false,
        tool,
    )
    .with_read_metadata(
        &file_path,
        start_line,
        limit,
        &read_mode,
        hash_content(&selected.join("\n")),
    );

    let (filtered, filter_type) =
        crate::filter::registry::filter_output(&context, &rendered, &recipe_book);

    if !filtered.is_empty() {
        print!("{}", filtered);
        if !filtered.ends_with('\n') {
            println!();
        }
    }

    if verbose {
        let input_tokens = crate::utils::estimate_tokens(&rendered);
        let output_tokens = crate::utils::estimate_tokens(&filtered);
        let saved = input_tokens.saturating_sub(output_tokens);
        let pct = if input_tokens > 0 {
            (saved as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        eprintln!(
            "tpf read: {} tokens in, {} tokens out, {} saved ({:.1}%)",
            input_tokens, output_tokens, saved, pct
        );
    }

    if crate::capture::learn::is_active_with_config(&config) {
        crate::capture::learn::capture(
            &context.source_cmd,
            &rendered,
            &filtered,
            &filter_type,
            context.exit_code,
        );
    }

    if config.tracking.enabled {
        let db_path = config.resolve_db_path();
        timer.track(
            &db_path,
            &build_tpf_cmd(&file_path, start_line, limit, &mode, numbered, &context),
            &rendered,
            &filtered,
            &filter_type,
            config.tracking.history_days,
            &context,
        );
    }

    Ok(())
}

fn select_lines(text: &str, start_line: usize, limit: Option<usize>) -> Vec<String> {
    let lines: Vec<&str> = text.split_terminator('\n').collect();
    let start_idx = start_line.saturating_sub(1);
    if start_idx >= lines.len() {
        return Vec::new();
    }

    let end_idx = match limit {
        Some(0) => start_idx,
        Some(count) => usize::min(start_idx.saturating_add(count), lines.len()),
        None => lines.len(),
    };

    lines[start_idx..end_idx]
        .iter()
        .map(|line| (*line).to_string())
        .collect()
}

fn render_lines(lines: &[String], start_line: usize, numbered: bool) -> String {
    if !numbered {
        return lines.join("\n");
    }

    lines
        .iter()
        .enumerate()
        .map(|(idx, line)| format!("{:>6} {}", start_line + idx, line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn resolve_read_mode(file_path: &str, requested_mode: &str) -> String {
    if !requested_mode.eq_ignore_ascii_case("auto") {
        return requested_mode.trim().to_ascii_lowercase();
    }

    let lower = file_path.to_ascii_lowercase();
    if matches_extension(
        &lower,
        &[
            ".rs", ".go", ".py", ".js", ".jsx", ".ts", ".tsx", ".java", ".c", ".cc", ".cpp", ".h",
            ".hpp", ".rb", ".php", ".swift", ".kt", ".m", ".mm", ".scala", ".sh", ".zsh", ".bash",
            ".sql", ".toml", ".yaml", ".yml", ".tf", ".vue",
        ],
    ) {
        return "code".to_string();
    }
    if matches_extension(&lower, &[".md", ".txt", ".rst", ".adoc"]) {
        return "doc".to_string();
    }
    if matches_extension(&lower, &[".json", ".json5"]) {
        return "json".to_string();
    }
    if matches_extension(&lower, &[".jsonl", ".log"]) {
        return "log".to_string();
    }
    "read".to_string()
}

fn matches_extension(path: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|suffix| path.ends_with(suffix))
}

fn hash_content(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn build_tpf_cmd(
    file_path: &str,
    start_line: usize,
    limit: Option<usize>,
    mode: &str,
    numbered: bool,
    context: &crate::filter::context::FilterContext,
) -> String {
    let mut parts = vec!["tpf read".to_string(), crate::utils::shell_quote(file_path)];
    if start_line != 1 {
        parts.push(format!("--offset {}", start_line));
    }
    if let Some(limit) = limit {
        parts.push(format!("--limit {}", limit));
    }
    if !mode.eq_ignore_ascii_case("auto") {
        parts.push(format!("--mode {}", crate::utils::shell_quote(mode)));
    }
    if numbered {
        parts.push("--numbered".to_string());
    }
    if context.route != "read" {
        parts.push(format!(
            "--route {}",
            crate::utils::shell_quote(&context.route)
        ));
    }
    if !context.llm_tool.is_empty() {
        parts.push(format!(
            "--tool {}",
            crate::utils::shell_quote(&context.llm_tool)
        ));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_select_lines_does_not_create_extra_line_for_trailing_newline() {
        let lines = select_lines("alpha\nbeta\n", 2, Some(2));
        assert_eq!(lines, vec!["beta".to_string()]);
    }

    #[test]
    fn test_select_lines_preserves_explicit_blank_lines() {
        let lines = select_lines("alpha\n\nbeta\n", 2, Some(2));
        assert_eq!(lines, vec!["".to_string(), "beta".to_string()]);
    }

    #[test]
    fn test_render_lines_numbers_empty_content_lines() {
        let rendered = render_lines(&["".to_string()], 4, true);
        assert_eq!(rendered, "     4 ");
    }

    #[test]
    fn test_resolve_read_mode_auto() {
        assert_eq!(resolve_read_mode("/tmp/demo.md", "auto"), "doc");
        assert_eq!(resolve_read_mode("/tmp/demo.rs", "auto"), "code");
        assert_eq!(resolve_read_mode("/tmp/demo", "auto"), "read");
    }

    #[test]
    fn test_build_tpf_cmd_includes_internal_route_only_when_needed() {
        let context = crate::filter::context::FilterContext::from_parts(
            "read /tmp/demo.md",
            Some("mcp-read"),
            Some("read"),
            0,
            false,
            false,
            Some("claude".to_string()),
        );

        let cmd = build_tpf_cmd("/tmp/demo.md", 5, Some(10), "auto", true, &context);

        assert!(cmd.contains("tpf read"));
        assert!(cmd.contains("--offset 5"));
        assert!(cmd.contains("--limit 10"));
        assert!(cmd.contains("--numbered"));
        assert!(cmd.contains("--route 'mcp-read'"));
        assert!(cmd.contains("--tool 'claude'"));
    }
}
