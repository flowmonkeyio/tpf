//! Command classification, stub filters, and the rewrite engine.
//!
//! Four-tier classification: recipe > stub > generic fallback > passthrough.
//! Rewrite handles chains (`&&`, `;`), pipelines (`|` via `TPF_PIPE`), env prefixes, and sudo.

use lazy_static::lazy_static;
use regex::{Regex, RegexSet};

use super::context::FilterContext;
use super::generic;
use super::recipes::{RecipeBook, RecipeMatch};
use crate::utils::strip_ansi;

lazy_static! {
    static ref COMMAND_PATTERNS: RegexSet = RegexSet::new([
        r"^git\s+(status|log|diff|show|branch|stash|remote|add|commit|push|pull|fetch|merge|rebase|tag|cherry-pick)",
        r"^cargo\s+(build|test|clippy|check|bench|run|doc)",
        r"^(ls|eza|exa)(\s|$)",
        r"^find\s",
        r"^tree(\s|$)",
    ]).expect("valid command patterns");

    static ref CATEGORIES: Vec<&'static str> = vec!["git", "cargo", "ls", "find", "tree"];

    static ref GIT_HINT_RE: Regex =
        Regex::new(r#"(?m)^\s*\(use "git .*\)\s*$"#).expect("valid git hint regex");

    static ref CARGO_NOISE_RE: Regex =
        Regex::new(r"(?m)^\s*(Compiling|Downloading|Downloaded)\s+.*$").expect("valid cargo noise regex");

    static ref ENV_PREFIX_RE: Regex =
        Regex::new(r"^(?:sudo\s+|[A-Z_][A-Z0-9_]*=[^\s]*\s+)*").expect("valid env prefix regex");
}

const IGNORED_COMMANDS: &[&str] = &[
    "cd", "echo", "export", "source", "mkdir", "rm", "mv", "cp", "chmod", "touch", "which", "pwd",
    "true", "false", "cat", "head", "tail", "printf", "test", "set", "unset", "alias", "read",
];

#[derive(Debug)]
pub enum Classification {
    Supported { category: String },
    Unsupported,
    Ignored,
}

pub fn classify_command(cmd: &str) -> Classification {
    let stripped = strip_env_prefix(cmd.trim());
    let first_word = stripped.split_whitespace().next().unwrap_or("");

    if IGNORED_COMMANDS.contains(&first_word) {
        return Classification::Ignored;
    }

    let matches: Vec<usize> = COMMAND_PATTERNS.matches(stripped).into_iter().collect();
    if let Some(&idx) = matches.first() {
        Classification::Supported {
            category: CATEGORIES[idx].to_string(),
        }
    } else {
        Classification::Unsupported
    }
}

pub fn apply_filter(category: &str, _cmd: &str, output: &str) -> String {
    match category {
        "git" => filter_git(output),
        "cargo" => filter_cargo(output),
        "ls" => filter_ls(output),
        "find" => filter_find(output),
        "tree" => filter_tree(output),
        _ => output.to_string(),
    }
}

/// The brain's unified filter decision: recipe > stub > generic fallback > passthrough.
/// Returns (filtered_output, filter_type_string).
pub fn filter_output(
    context: &FilterContext,
    output: &str,
    recipes: &RecipeBook,
) -> (String, String) {
    // 1. Check recipes (more specific, learned knowledge)
    for cmd in context.matching_commands() {
        if let Some(recipe_match) = recipes.resolve(cmd, &context.project_path) {
            match recipe_match {
                RecipeMatch::Apply(recipe) => {
                    let filtered = recipe.apply_with_context(output, context);
                    return (filtered, recipe.filter_type(context.exit_code));
                }
                RecipeMatch::Passthrough(recipe) => {
                    return (
                        strip_ansi(output),
                        format!("recipe:{}:passthrough", recipe.name),
                    );
                }
            }
        }
    }

    // 2. Check hardcoded stubs (generic knowledge)
    let stub_cmd = if !context.normalized_cmd.is_empty() {
        context.normalized_cmd.as_str()
    } else {
        context.source_cmd.as_str()
    };
    let classification = classify_command(stub_cmd);
    match classification {
        Classification::Supported { ref category } => {
            (apply_filter(category, stub_cmd, output), "stub".to_string())
        }
        _ => generic::filter_output(context, output).unwrap_or_else(|| {
            let cleaned = strip_ansi(output);
            let ft = if generic::is_json_payload(&cleaned) {
                "passthrough:json"
            } else {
                "passthrough"
            };
            (cleaned, ft.to_string())
        }),
    }
}

pub fn rewrite_command(cmd: &str, excluded: &[String]) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Skip if already prefixed with tpf
    if trimmed.starts_with("tpf ") || trimmed == "tpf" {
        return None;
    }

    // Reject dangerous operators (||, >, <, `, lone &, $())
    // Note: && and ; are handled by chain splitting below
    if has_dangerous_operators(trimmed) {
        return None;
    }

    // Split on && and ; (quote-aware)
    let chain = split_chain(trimmed);

    // Single segment (no && or ;) — use pipeline rewrite directly
    if chain.len() == 1 {
        return rewrite_pipeline(trimmed, excluded);
    }

    // Multi-segment: rewrite each independently, pass through unrewritable ones
    let mut any_rewritten = false;
    let mut parts: Vec<String> = Vec::new();

    for (segment, _) in &chain {
        let seg = segment.trim();
        if seg.is_empty() {
            parts.push(String::new());
            continue;
        }
        match rewrite_pipeline(seg, excluded) {
            Some(r) => {
                any_rewritten = true;
                parts.push(r);
            }
            None => parts.push(seg.to_string()),
        }
    }

    if !any_rewritten {
        return None;
    }

    // Reassemble with separators
    let mut result = parts[0].clone();
    for i in 1..parts.len() {
        let sep = chain[i - 1].1;
        result.push_str(&format!(" {} ", sep));
        result.push_str(&parts[i]);
    }

    Some(result)
}

/// Rewrite a single pipeline (may contain `|` but no `&&`/`;`).
/// Single commands: direct rewrite (`tpf git status`).
/// Piped commands: `TPF_PIPE` env var for exact argv on first command,
/// falling back to `tpf exec` for sudo (which resets env).
fn rewrite_pipeline(cmd: &str, excluded: &[String]) -> Option<String> {
    let segments = split_pipeline(cmd);
    let first = segments[0].trim();

    rewrite_single(first, excluded)?; // Gate: first segment must be rewritable

    if segments.len() == 1 {
        rewrite_single(first, excluded) // No pipes — direct path
    } else {
        let rest: Vec<&str> = segments[1..].iter().map(|s| s.trim()).collect();
        let pipe_cmd = rest.join(" | ");
        let rewritten_first = rewrite_single(first, excluded)?;

        // sudo resets env vars — fall back to exec for sudo + pipe
        if first.starts_with("sudo ") || first == "sudo" {
            Some(format!("tpf exec {}", crate::utils::shell_quote(cmd)))
        } else {
            Some(format!(
                "TPF_PIPE={} {}",
                crate::utils::shell_quote(&pipe_cmd),
                rewritten_first
            ))
        }
    }
}

fn rewrite_single(cmd: &str, excluded: &[String]) -> Option<String> {
    if cmd.is_empty() {
        return None;
    }

    // Strip env prefix for classification, but preserve it for the rewrite
    let stripped = strip_env_prefix(cmd);
    if stripped.is_empty() {
        return None;
    }
    let prefix = &cmd[..cmd.len() - stripped.len()];

    let first_word = stripped.split_whitespace().next().unwrap_or("");

    // Skip if in excluded list
    if excluded.iter().any(|e| e == first_word) {
        return None;
    }

    // Skip if ignored
    if IGNORED_COMMANDS.contains(&first_word) {
        return None;
    }

    if prefix.is_empty() {
        Some(format!("tpf {}", stripped))
    } else {
        Some(format!("{}tpf {}", prefix, stripped))
    }
}

/// Check for shell operators that are too dangerous to rewrite.
/// Rejects: ||, >, <, `, lone & (background), $()
/// Does NOT reject: && and ; (handled by split_chain)
fn has_dangerous_operators(cmd: &str) -> bool {
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let chars: Vec<char> = cmd.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        let c = chars[i];

        if c == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            i += 1;
            continue;
        }
        if c == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            i += 1;
            continue;
        }

        if in_single_quote || in_double_quote {
            i += 1;
            continue;
        }

        match c {
            '|' if i + 1 < len && chars[i + 1] == '|' => return true,
            '>' if i > 0
                && chars[i - 1].is_ascii_digit()
                && i + 2 < len
                && chars[i + 1] == '&'
                && chars[i + 2].is_ascii_digit() =>
            {
                // fd duplication like 2>&1 — safe, skip
                i += 3;
                continue;
            }
            '>' => return true,
            '<' => return true,
            '`' => return true,
            '&' if i + 1 < len && chars[i + 1] == '&' => {
                // && is handled by chain splitting, skip both chars
                i += 2;
                continue;
            }
            '&' => return true, // lone & (background) is still dangerous
            '$' if i + 1 < len && chars[i + 1] == '(' => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Split a command on unquoted `&&` and `;` operators.
/// Returns Vec of (segment, separator) where separator is "&&", ";", or "" for the last.
fn split_chain(cmd: &str) -> Vec<(&str, &str)> {
    let mut segments = Vec::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let bytes = cmd.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut last_split = 0;

    while i < len {
        let c = bytes[i];

        if c == b'\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            i += 1;
            continue;
        }
        if c == b'"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            i += 1;
            continue;
        }

        if in_single_quote || in_double_quote {
            i += 1;
            continue;
        }

        if c == b'&' && i + 1 < len && bytes[i + 1] == b'&' {
            segments.push((&cmd[last_split..i], "&&"));
            last_split = i + 2;
            i += 2;
            continue;
        }
        if c == b';' {
            segments.push((&cmd[last_split..i], ";"));
            last_split = i + 1;
            i += 1;
            continue;
        }

        i += 1;
    }
    segments.push((&cmd[last_split..], ""));
    segments
}

fn split_pipeline(cmd: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let bytes = cmd.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut last_split = 0;

    while i < len {
        let c = bytes[i];

        if c == b'\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            i += 1;
            continue;
        }
        if c == b'"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            i += 1;
            continue;
        }

        if in_single_quote || in_double_quote {
            i += 1;
            continue;
        }

        if c == b'|' {
            if i + 1 < len && bytes[i + 1] == b'|' {
                // || — skip both (shouldn't reach here, has_non_pipe_operators catches it)
                i += 2;
                continue;
            }
            segments.push(&cmd[last_split..i]);
            last_split = i + 1;
        }

        i += 1;
    }
    segments.push(&cmd[last_split..]);
    segments
}

fn strip_env_prefix(cmd: &str) -> &str {
    if let Some(m) = ENV_PREFIX_RE.find(cmd) {
        if m.end() > 0 {
            return &cmd[m.end()..];
        }
    }
    cmd
}

fn filter_git(output: &str) -> String {
    let cleaned = strip_ansi(output);
    let lines: Vec<&str> = cleaned
        .lines()
        .filter(|line| !GIT_HINT_RE.is_match(line))
        .collect();
    let result = collapse_blank_lines(&lines);
    truncate_lines(&result, 50)
}

fn filter_cargo(output: &str) -> String {
    let cleaned = strip_ansi(output);
    let lines: Vec<&str> = cleaned
        .lines()
        .filter(|line| !CARGO_NOISE_RE.is_match(line))
        .collect();
    collapse_blank_lines(&lines)
}

fn filter_ls(output: &str) -> String {
    let cleaned = strip_ansi(output);
    cleaned
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn filter_find(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let total = lines.len();
    if total <= 100 {
        return output.to_string();
    }
    let truncated: Vec<&str> = lines[..100].to_vec();
    format!(
        "{}\n... ({} total lines, showing first 100)",
        truncated.join("\n"),
        total
    )
}

fn filter_tree(output: &str) -> String {
    let cleaned = strip_ansi(output);
    let lines: Vec<&str> = cleaned.lines().collect();
    let total = lines.len();
    if total <= 50 {
        return cleaned;
    }
    let truncated: Vec<&str> = lines[..50].to_vec();
    format!(
        "{}\n... ({} total lines, showing first 50)",
        truncated.join("\n"),
        total
    )
}

fn collapse_blank_lines(lines: &[&str]) -> String {
    let mut result = Vec::new();
    let mut prev_blank = false;
    for line in lines {
        if line.trim().is_empty() {
            if !prev_blank {
                result.push(*line);
            }
            prev_blank = true;
        } else {
            result.push(*line);
            prev_blank = false;
        }
    }
    result.join("\n")
}

fn truncate_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total <= max_lines {
        return text.to_string();
    }
    let truncated: Vec<&str> = lines[..max_lines].to_vec();
    format!(
        "{}\n... ({} total lines, showing first {})",
        truncated.join("\n"),
        total,
        max_lines
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_git() {
        match classify_command("git status") {
            Classification::Supported { category } => assert_eq!(category, "git"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_cargo() {
        match classify_command("cargo test") {
            Classification::Supported { category } => assert_eq!(category, "cargo"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_ls() {
        match classify_command("ls -la") {
            Classification::Supported { category } => assert_eq!(category, "ls"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_eza() {
        match classify_command("eza --tree") {
            Classification::Supported { category } => assert_eq!(category, "ls"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_find() {
        match classify_command("find . -name '*.rs'") {
            Classification::Supported { category } => assert_eq!(category, "find"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_tree() {
        match classify_command("tree") {
            Classification::Supported { category } => assert_eq!(category, "tree"),
            _ => panic!("expected Supported"),
        }
    }

    #[test]
    fn test_classify_unknown() {
        match classify_command("python script.py") {
            Classification::Unsupported => {}
            _ => panic!("expected Unsupported"),
        }
    }

    #[test]
    fn test_classify_ignored() {
        match classify_command("echo hello") {
            Classification::Ignored => {}
            _ => panic!("expected Ignored"),
        }
    }

    #[test]
    fn test_classify_cat_ignored() {
        match classify_command("cat file.txt") {
            Classification::Ignored => {}
            _ => panic!("expected Ignored"),
        }
    }

    #[test]
    fn test_rewrite_basic() {
        assert_eq!(
            rewrite_command("git status", &[]),
            Some("tpf git status".to_string())
        );
    }

    #[test]
    fn test_rewrite_already_tpf() {
        assert_eq!(rewrite_command("tpf git status", &[]), None);
    }

    #[test]
    fn test_rewrite_pipe() {
        assert_eq!(
            rewrite_command("git log | head", &[]),
            Some("TPF_PIPE='head' tpf git log".to_string())
        );
    }

    #[test]
    fn test_rewrite_multi_pipe() {
        assert_eq!(
            rewrite_command("git log | grep main | head", &[]),
            Some("TPF_PIPE='grep main | head' tpf git log".to_string())
        );
    }

    #[test]
    fn test_rewrite_env_prefix_pipe() {
        assert_eq!(
            rewrite_command("GIT_PAGER=cat git log | head", &[]),
            Some("TPF_PIPE='head' GIT_PAGER=cat tpf git log".to_string())
        );
    }

    #[test]
    fn test_rewrite_sudo_pipe() {
        // sudo resets env — falls back to exec
        assert_eq!(
            rewrite_command("sudo git log | head", &[]),
            Some("tpf exec 'sudo git log | head'".to_string())
        );
    }

    #[test]
    fn test_rewrite_ignored_first_pipe() {
        assert_eq!(rewrite_command("echo hello | wc", &[]), None);
    }

    #[test]
    fn test_rewrite_or() {
        assert_eq!(rewrite_command("git log || echo fail", &[]), None);
    }

    #[test]
    fn test_rewrite_pipe_in_quotes() {
        assert_eq!(
            rewrite_command("git log --format='%H | %s' | head", &[]),
            Some("TPF_PIPE='head' tpf git log --format='%H | %s'".to_string())
        );
    }

    #[test]
    fn test_rewrite_chain_with_pipe() {
        assert_eq!(
            rewrite_command("git log | head && echo done", &[]),
            Some("TPF_PIPE='head' tpf git log && echo done".to_string())
        );
    }

    #[test]
    fn test_rewrite_redirect() {
        assert_eq!(rewrite_command("git log > output.txt", &[]), None);
    }

    #[test]
    fn test_rewrite_and() {
        assert_eq!(
            rewrite_command("git add . && git commit", &[]),
            Some("tpf git add . && tpf git commit".to_string())
        );
    }

    #[test]
    fn test_rewrite_semicolon() {
        assert_eq!(
            rewrite_command("git status; ls", &[]),
            Some("tpf git status ; tpf ls".to_string())
        );
    }

    #[test]
    fn test_rewrite_subshell() {
        assert_eq!(rewrite_command("echo $(git status)", &[]), None);
    }

    #[test]
    fn test_rewrite_backtick() {
        assert_eq!(rewrite_command("echo `git status`", &[]), None);
    }

    #[test]
    fn test_rewrite_sudo() {
        assert_eq!(
            rewrite_command("sudo git status", &[]),
            Some("sudo tpf git status".to_string())
        );
    }

    #[test]
    fn test_rewrite_env_prefix() {
        assert_eq!(
            rewrite_command("GIT_PAGER=cat git log", &[]),
            Some("GIT_PAGER=cat tpf git log".to_string())
        );
    }

    #[test]
    fn test_rewrite_excluded() {
        assert_eq!(rewrite_command("git status", &["git".to_string()]), None);
    }

    #[test]
    fn test_rewrite_ignored() {
        assert_eq!(rewrite_command("echo hello", &[]), None);
    }

    #[test]
    fn test_rewrite_unsupported_proxied() {
        assert_eq!(
            rewrite_command("python script.py", &[]),
            Some("tpf python script.py".to_string())
        );
    }

    #[test]
    fn test_rewrite_empty() {
        assert_eq!(rewrite_command("", &[]), None);
    }

    #[test]
    fn test_dangerous_operators_in_quotes_ok() {
        // Operators inside quotes should NOT be detected
        assert!(!has_dangerous_operators("git log --format='%H | %s'"));
        assert!(!has_dangerous_operators(r#"git log --format="%H | %s""#));
        assert!(!has_dangerous_operators("git log --format='a && b'"));
    }

    #[test]
    fn test_dangerous_operators_standalone_pipe_ok() {
        // Standalone pipe is NOT a dangerous operator
        assert!(!has_dangerous_operators("git log | head"));
    }

    #[test]
    fn test_dangerous_operators_catches_double_pipe() {
        assert!(has_dangerous_operators("git log || echo fail"));
    }

    #[test]
    fn test_dangerous_operators_allows_and_and_semicolon() {
        // && and ; are now handled by chain splitting, not rejected
        assert!(!has_dangerous_operators("git add . && git commit"));
        assert!(!has_dangerous_operators("git status; ls"));
    }

    #[test]
    fn test_dangerous_operators_catches_lone_ampersand() {
        assert!(has_dangerous_operators("sleep 10 &"));
    }

    #[test]
    fn test_split_chain_basic() {
        let chain = split_chain("source .env && psql db");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], ("source .env ", "&&"));
        assert_eq!(chain[1], (" psql db", ""));
    }

    #[test]
    fn test_split_chain_semicolon() {
        let chain = split_chain("echo hi; ls -la");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], ("echo hi", ";"));
        assert_eq!(chain[1], (" ls -la", ""));
    }

    #[test]
    fn test_split_chain_no_split() {
        let chain = split_chain("git status");
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0], ("git status", ""));
    }

    #[test]
    fn test_split_chain_quoted() {
        // && inside quotes should NOT split
        let chain = split_chain(r#"grep "a && b" file"#);
        assert_eq!(chain.len(), 1);
    }

    #[test]
    fn test_rewrite_source_and_psql() {
        assert_eq!(
            rewrite_command("source .env && psql db", &[]),
            Some("source .env && tpf psql db".to_string())
        );
    }

    #[test]
    fn test_rewrite_cd_and_git() {
        assert_eq!(
            rewrite_command("cd /tmp && git status", &[]),
            Some("cd /tmp && tpf git status".to_string())
        );
    }

    #[test]
    fn test_rewrite_chain_all_supported() {
        assert_eq!(
            rewrite_command("git add . && git commit -m \"msg\"", &[]),
            Some("tpf git add . && tpf git commit -m \"msg\"".to_string())
        );
    }

    #[test]
    fn test_rewrite_semicolon_mixed() {
        assert_eq!(
            rewrite_command("echo hi; ls -la", &[]),
            Some("echo hi ; tpf ls -la".to_string())
        );
    }

    #[test]
    fn test_rewrite_chain_with_pipe_in_segment() {
        assert_eq!(
            rewrite_command("source .env && psql db | grep foo", &[]),
            Some("source .env && TPF_PIPE='grep foo' tpf psql db".to_string())
        );
    }

    #[test]
    fn test_rewrite_chain_still_rejects_or() {
        assert_eq!(rewrite_command("cmd1 && cmd2 || cmd3", &[]), None);
    }

    #[test]
    fn test_rewrite_chain_still_rejects_redirect() {
        assert_eq!(rewrite_command("cmd1 && cmd2 > file", &[]), None);
    }

    #[test]
    fn test_rewrite_quoted_and_not_split() {
        assert_eq!(
            rewrite_command(r#"grep "a && b" file"#, &[]),
            Some(r#"tpf grep "a && b" file"#.to_string())
        );
    }

    #[test]
    fn test_rewrite_chain_all_ignored() {
        // If no segment gets rewritten, return None
        assert_eq!(rewrite_command("echo hi && echo bye", &[]), None);
    }

    #[test]
    fn test_split_pipeline_simple() {
        let segments = split_pipeline("git log | head");
        assert_eq!(segments, vec!["git log ", " head"]);
    }

    #[test]
    fn test_split_pipeline_no_pipe() {
        let segments = split_pipeline("git log");
        assert_eq!(segments, vec!["git log"]);
    }

    #[test]
    fn test_split_pipeline_quoted_pipe() {
        let segments = split_pipeline("git log --format='%H | %s' | head");
        assert_eq!(segments, vec!["git log --format='%H | %s' ", " head"]);
    }

    #[test]
    fn test_split_pipeline_multi() {
        let segments = split_pipeline("git log | grep main | head");
        assert_eq!(segments, vec!["git log ", " grep main ", " head"]);
    }

    #[test]
    fn test_filter_git_strips_hints() {
        let input = "On branch main\n  (use \"git add <file>...\" to include)\nmodified: foo.rs\n";
        let filtered = filter_git(input);
        assert!(!filtered.contains("use \"git"));
        assert!(filtered.contains("modified: foo.rs"));
    }

    #[test]
    fn test_filter_cargo_strips_noise() {
        let input = "   Compiling foo v0.1.0\n   Compiling bar v0.2.0\nwarning: unused variable\ntest result: ok. 5 passed\n";
        let filtered = filter_cargo(input);
        assert!(!filtered.contains("Compiling"));
        assert!(filtered.contains("warning: unused variable"));
        assert!(filtered.contains("test result: ok"));
    }

    #[test]
    fn test_filter_find_truncates() {
        let lines: Vec<String> = (0..200).map(|i| format!("./file_{}.txt", i)).collect();
        let input = lines.join("\n");
        let filtered = filter_find(&input);
        assert!(filtered.contains("200 total lines"));
        assert!(filtered.lines().count() < 110);
    }

    #[test]
    fn test_filter_ls_removes_blanks() {
        let input = "file1.txt\n\nfile2.txt\n\n\nfile3.txt\n";
        let filtered = filter_ls(input);
        assert_eq!(filtered, "file1.txt\nfile2.txt\nfile3.txt");
    }

    #[test]
    fn test_filter_tree_truncates() {
        let lines: Vec<String> = (0..80).map(|i| format!("├── file_{}.txt", i)).collect();
        let input = lines.join("\n");
        let filtered = filter_tree(&input);
        assert!(filtered.contains("80 total lines"));
    }

    #[test]
    fn test_filter_savings_git() {
        let fixture = include_str!("../../tests/fixtures/git_status_raw.txt");
        let filtered = apply_filter("git", "git status", fixture);
        let input_tokens = crate::utils::estimate_tokens(fixture);
        let output_tokens = crate::utils::estimate_tokens(&filtered);
        let savings = if input_tokens > 0 {
            ((input_tokens - output_tokens) as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        assert!(
            savings >= 15.0,
            "git filter savings too low: {:.1}%",
            savings
        );
    }

    #[test]
    fn test_filter_savings_cargo() {
        let fixture = include_str!("../../tests/fixtures/cargo_test_raw.txt");
        let filtered = apply_filter("cargo", "cargo test", fixture);
        let input_tokens = crate::utils::estimate_tokens(fixture);
        let output_tokens = crate::utils::estimate_tokens(&filtered);
        let savings = if input_tokens > 0 {
            ((input_tokens - output_tokens) as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        assert!(
            savings >= 15.0,
            "cargo filter savings too low: {:.1}%",
            savings
        );
    }

    #[test]
    fn test_filter_savings_find() {
        let fixture = include_str!("../../tests/fixtures/find_raw.txt");
        let filtered = apply_filter("find", "find . -name '*.rs'", fixture);
        let input_tokens = crate::utils::estimate_tokens(fixture);
        let output_tokens = crate::utils::estimate_tokens(&filtered);
        let savings = if input_tokens > 0 {
            ((input_tokens - output_tokens) as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        assert!(
            savings >= 15.0,
            "find filter savings too low: {:.1}%",
            savings
        );
    }
}
