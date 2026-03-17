use lazy_static::lazy_static;
use regex::{Regex, RegexSet};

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

pub fn rewrite_command(cmd: &str, excluded: &[String]) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Skip if already prefixed with tpf
    if trimmed.starts_with("tpf ") || trimmed == "tpf" {
        return None;
    }

    // Skip compound commands
    if has_shell_operators(trimmed) {
        return None;
    }

    // Strip env prefix for classification, but preserve it for the rewrite
    let stripped = strip_env_prefix(trimmed);
    if stripped.is_empty() {
        return None;
    }
    let prefix = &trimmed[..trimmed.len() - stripped.len()];

    let first_word = stripped.split_whitespace().next().unwrap_or("");

    // Skip if in excluded list
    if excluded.iter().any(|e| e == first_word) {
        return None;
    }

    // Skip if ignored
    if IGNORED_COMMANDS.contains(&first_word) {
        return None;
    }

    // Classify on stripped command, but rewrite preserves the prefix
    match classify_command(stripped) {
        Classification::Supported { .. } => {
            if prefix.is_empty() {
                Some(format!("tpf {}", stripped))
            } else {
                Some(format!("{}tpf {}", prefix, stripped))
            }
        }
        _ => None,
    }
}

fn has_shell_operators(cmd: &str) -> bool {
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
            '|' => return true,
            ';' => return true,
            '>' => return true,
            '<' => return true,
            '`' => return true,
            '&' if i + 1 < len && chars[i + 1] == '&' => return true,
            '$' if i + 1 < len && chars[i + 1] == '(' => return true,
            _ => {}
        }
        i += 1;
    }
    false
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
        assert_eq!(rewrite_command("git log | head", &[]), None);
    }

    #[test]
    fn test_rewrite_redirect() {
        assert_eq!(rewrite_command("git log > output.txt", &[]), None);
    }

    #[test]
    fn test_rewrite_and() {
        assert_eq!(rewrite_command("git add . && git commit", &[]), None);
    }

    #[test]
    fn test_rewrite_semicolon() {
        assert_eq!(rewrite_command("git status; ls", &[]), None);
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
    fn test_rewrite_unsupported() {
        assert_eq!(rewrite_command("python script.py", &[]), None);
    }

    #[test]
    fn test_rewrite_empty() {
        assert_eq!(rewrite_command("", &[]), None);
    }

    #[test]
    fn test_shell_operators_in_quotes_ok() {
        // Pipes inside quotes should NOT be detected as shell operators
        assert!(!has_shell_operators("git log --format='%H | %s'"));
        assert!(!has_shell_operators(r#"git log --format="%H | %s""#));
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
        let fixture = include_str!("../tests/fixtures/git_status_raw.txt");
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
        let fixture = include_str!("../tests/fixtures/cargo_test_raw.txt");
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
        let fixture = include_str!("../tests/fixtures/find_raw.txt");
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
