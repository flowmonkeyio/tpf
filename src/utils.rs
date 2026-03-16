use anyhow::{Context, Result};
use lazy_static::lazy_static;
use regex::Regex;
use std::process::Command;

lazy_static! {
    static ref ANSI_RE: Regex =
        Regex::new(r"\x1b\[[0-9;]*[a-zA-Z]|\x1b\].*?\x07").expect("valid ANSI regex");
}

pub fn strip_ansi(text: &str) -> String {
    ANSI_RE.replace_all(text, "").into_owned()
}

pub fn truncate(s: &str, max_len: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_len {
        s.to_string()
    } else {
        let mut result: String = chars[..max_len].iter().collect();
        result.push_str("...");
        result
    }
}

pub fn execute_command(cmd: &str, args: &[&str]) -> Result<(String, String, i32)> {
    let output = Command::new(cmd)
        .args(args)
        .output()
        .with_context(|| format!("Failed to execute: {} {:?}", cmd, args))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code().unwrap_or(-1);

    Ok((stdout, stderr, code))
}

/// Estimate token count using the industry-standard heuristic: 1 token ~ 4 characters.
/// ~90-95% accurate for English/code (vs ~75% for word-based counting).
/// BPE tokenizer crates (tiktoken-rs, bpe-openai) would be exact but add 3-5MB to binary
/// and 15-50ms startup cost for vocabulary loading — both exceed our constraints.
/// Since TPF measures *relative* savings (input vs output), consistent estimation
/// produces accurate savings percentages regardless of absolute accuracy.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    (text.len() + 3) / 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_ansi_with_codes() {
        let input = "\x1b[31mred text\x1b[0m normal";
        assert_eq!(strip_ansi(input), "red text normal");
    }

    #[test]
    fn test_strip_ansi_without_codes() {
        let input = "plain text";
        assert_eq!(strip_ansi(input), "plain text");
    }

    #[test]
    fn test_strip_ansi_osc() {
        let input = "\x1b]0;title\x07content";
        assert_eq!(strip_ansi(input), "content");
    }

    #[test]
    fn test_truncate_short() {
        assert_eq!(truncate("hello", 10), "hello");
    }

    #[test]
    fn test_truncate_exact() {
        assert_eq!(truncate("hello", 5), "hello");
    }

    #[test]
    fn test_truncate_long() {
        assert_eq!(truncate("hello world", 5), "hello...");
    }

    #[test]
    fn test_estimate_tokens_empty() {
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn test_estimate_tokens_char_based() {
        // "hello world foo" = 15 chars → (15+3)/4 = 4 tokens
        assert_eq!(estimate_tokens("hello world foo"), 4);
    }

    #[test]
    fn test_estimate_tokens_short() {
        // "hi" = 2 chars → (2+3)/4 = 1 token
        assert_eq!(estimate_tokens("hi"), 1);
    }

    #[test]
    fn test_estimate_tokens_code() {
        // Typical code line: "fn main() { println!(\"hello\"); }" = 34 chars → 9 tokens
        let code = "fn main() { println!(\"hello\"); }";
        assert_eq!(estimate_tokens(code), (code.len() + 3) / 4);
    }

    #[test]
    fn test_execute_command_success() {
        let (stdout, _stderr, code) =
            execute_command("echo", &["hello"]).expect("echo should work");
        assert_eq!(stdout.trim(), "hello");
        assert_eq!(code, 0);
    }

    #[test]
    fn test_execute_command_failure() {
        let (_stdout, _stderr, code) = execute_command("false", &[]).expect("false should run");
        assert_ne!(code, 0);
    }
}
