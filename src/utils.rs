//! Shared utility functions: ANSI stripping, token estimation, command execution,
//! shell quoting, pipeline pattern extraction, and project root resolution.

use anyhow::{Context, Result};
use lazy_static::lazy_static;
use regex::Regex;
use std::process::Command;

lazy_static! {
    static ref ANSI_RE: Regex =
        Regex::new(r"\x1b\[[0-9;]*[a-zA-Z]|\x1b\].*?\x07").expect("valid ANSI regex");
    static ref PATTERN_ENV_PREFIX_RE: Regex =
        Regex::new(r"^(?:sudo\s+|[A-Z_][A-Z0-9_]*=[^\s]*\s+)*").expect("valid env prefix regex");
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

/// Maximum bytes read per captured stream from a temporary output file (64 MiB).
/// Large enough for multi-megabyte JSON payloads piped into `TPF_PIPE='jq ...'`
/// while still bounding memory against runaway child output.
const MAX_CAPTURE_BYTES: u64 = 64 * 1024 * 1024;

pub fn execute_command(cmd: &str, args: &[&str]) -> Result<(String, String, i32)> {
    execute_command_with_stdin(cmd, args, None)
}

pub fn execute_command_with_stdin(
    cmd: &str,
    args: &[&str],
    stdin_data: Option<&[u8]>,
) -> Result<(String, String, i32)> {
    use std::io::Write;

    // Prefer unlinked temporary files (`S_IFREG`) over kernel pipes (`S_IFIFO`).
    // `isatty` remains false, while runtimes such as Node.js (`hoplon`, `eslint`,
    // `vitest`, `node -e`) use synchronous file writes instead of non-blocking
    // 64 KiB pipe writes that drop trailing bytes on `process.exit(0)`.
    if let (Ok(mut out_file), Ok(mut err_file)) = (tempfile::tempfile(), tempfile::tempfile()) {
        if let (Ok(out_child), Ok(err_child)) = (out_file.try_clone(), err_file.try_clone()) {
            let stdin_cfg = if stdin_data.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::inherit()
            };
            let mut child = Command::new(cmd)
                .args(args)
                .stdin(stdin_cfg)
                .stdout(std::process::Stdio::from(out_child))
                .stderr(std::process::Stdio::from(err_child))
                .spawn()
                .with_context(|| format!("Failed to execute: {} {:?}", cmd, args))?;

            let status = if let Some(bytes) = stdin_data {
                let child_stdin = child.stdin.take();
                std::thread::scope(|s| {
                    if let Some(mut stdin) = child_stdin {
                        s.spawn(move || {
                            let _ = stdin.write_all(bytes);
                        });
                    }
                    child.wait()
                })
                .with_context(|| format!("Failed to wait on: {} {:?}", cmd, args))?
            } else {
                child
                    .wait()
                    .with_context(|| format!("Failed to wait on: {} {:?}", cmd, args))?
            };

            let stdout = read_captured_file(&mut out_file)
                .with_context(|| format!("Failed to read captured stdout: {} {:?}", cmd, args))?;
            let stderr = read_captured_file(&mut err_file)
                .with_context(|| format!("Failed to read captured stderr: {} {:?}", cmd, args))?;
            let code = status.code().unwrap_or(-1);
            return Ok((stdout, stderr, code));
        }
    }

    // Fallback when temporary file creation is blocked (e.g. strict zero-write sandbox).
    let stdin_cfg = if stdin_data.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::inherit()
    };
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(stdin_cfg)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("Failed to execute: {} {:?}", cmd, args))?;

    let output = if let Some(bytes) = stdin_data {
        let child_stdin = child.stdin.take();
        std::thread::scope(|s| {
            if let Some(mut stdin) = child_stdin {
                s.spawn(move || {
                    let _ = stdin.write_all(bytes);
                });
            }
            child.wait_with_output()
        })
        .with_context(|| format!("Failed to wait on: {} {:?}", cmd, args))?
    } else {
        child
            .wait_with_output()
            .with_context(|| format!("Failed to wait on: {} {:?}", cmd, args))?
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code().unwrap_or(-1);

    Ok((stdout, stderr, code))
}

fn read_captured_file(file: &mut std::fs::File) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};

    file.seek(SeekFrom::Start(0))?;
    let mut buf = Vec::new();
    file.take(MAX_CAPTURE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() > MAX_CAPTURE_BYTES as usize {
        buf.truncate(MAX_CAPTURE_BYTES as usize);
        if let Err(err) = std::str::from_utf8(&buf) {
            if err.error_len().is_none() {
                buf.truncate(err.valid_up_to());
            }
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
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

/// Resolve the current project root (git root, falling back to cwd).
pub fn resolve_project_root() -> String {
    if let Ok(output) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    {
        if output.status.success() {
            let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !root.is_empty() {
                return root;
            }
        }
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Resolve git root for an arbitrary path. Returns None if path doesn't exist or isn't in a repo.
pub fn resolve_git_root_for_path(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if !p.is_dir() {
        return None;
    }
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !root.is_empty() {
            return Some(root);
        }
    }
    None
}

/// Shell-escape a string by wrapping in single quotes, escaping internal `'` as `'\''`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Quote-aware extraction of text before the first unquoted `|`, trimmed.
/// Returns the full string (trimmed) if no unquoted pipe found.
pub fn extract_first_pipe_segment(cmd: &str) -> &str {
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let bytes = cmd.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let c = bytes[i];
        if c == b'\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
        } else if c == b'"' && !in_single_quote {
            in_double_quote = !in_double_quote;
        } else if !in_single_quote && !in_double_quote && c == b'|' {
            if i + 1 < len && bytes[i + 1] == b'|' {
                i += 2;
                continue;
            }
            return cmd[..i].trim();
        }
        i += 1;
    }
    cmd.trim()
}

/// Tools with subcommands — base pattern keeps first two words.
const PATTERN_SUBCOMMAND_TOOLS: &[&str] = &[
    "git",
    "cargo",
    "docker",
    "kubectl",
    "npm",
    "yarn",
    "pnpm",
    "go",
    "pip",
    "terraform",
    "helm",
    "make",
    "cmake",
    "systemctl",
    "brew",
];

/// Normalize a binary name by stripping directory path components.
fn normalize_binary_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Extract the base command from a single pipeline segment (no pipes).
fn extract_segment_base(segment: &str) -> String {
    let trimmed = segment.trim();
    let stripped = PATTERN_ENV_PREFIX_RE.replace(trimmed, "");
    let stripped = stripped.trim();
    if stripped.is_empty() {
        return String::new();
    }
    let mut words = stripped.split_whitespace();
    let first_raw = match words.next() {
        Some(w) => w,
        None => return String::new(),
    };
    let first = normalize_binary_name(first_raw);
    if PATTERN_SUBCOMMAND_TOOLS.contains(&first) {
        if let Some(sub) = words.next() {
            if !sub.starts_with('-') {
                return format!("{} {}", first, sub);
            }
        }
    }
    first.to_string()
}

/// Extract pipeline pattern from a command string.
/// Splits on ` | ` (space-pipe-space) to distinguish real shell pipes from regex `|`.
/// Shell strips quotes before tpf sees args, so `rg "foo|bar"` arrives as `rg foo|bar`
/// — the bare `|` without spaces must NOT be treated as a pipe.
///
/// `"jest --runInBand 2>&1 | grep -E PASS | tail -15"` → `"jest | grep | tail"`
/// `"git log --oneline"` → `"git log"`
/// `"rg foo|bar path"` → `"rg"` (regex `|`, not a pipe)
pub fn extract_pipeline_pattern(cmd: &str) -> String {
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
        } else if c == b'"' && !in_single_quote {
            in_double_quote = !in_double_quote;
        } else if !in_single_quote && !in_double_quote && c == b'|' {
            if i + 1 < len && bytes[i + 1] == b'|' {
                i += 2;
                continue;
            }
            // Only treat as pipe if surrounded by spaces (real pipes always have spaces;
            // regex | in args like `rg foo|bar` does not)
            let has_space_before = i > 0 && bytes[i - 1] == b' ';
            let has_space_after = i + 1 < len && bytes[i + 1] == b' ';
            if has_space_before && has_space_after {
                segments.push(&cmd[last_split..i]);
                last_split = i + 1;
            }
        }
        i += 1;
    }
    segments.push(&cmd[last_split..]);

    let bases: Vec<String> = segments
        .iter()
        .map(|s| extract_segment_base(s))
        .filter(|s| !s.is_empty())
        .collect();
    bases.join(" | ")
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

    #[test]
    fn test_shell_quote_simple() {
        assert_eq!(shell_quote("git log | head"), "'git log | head'");
    }

    #[test]
    fn test_shell_quote_with_single_quotes() {
        assert_eq!(
            shell_quote("git log --format='%s' | head"),
            "'git log --format='\\''%s'\\'' | head'"
        );
    }

    #[test]
    fn test_shell_quote_empty() {
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn test_extract_first_pipe_segment_simple() {
        assert_eq!(extract_first_pipe_segment("git log | head"), "git log");
    }

    #[test]
    fn test_extract_first_pipe_segment_no_pipe() {
        assert_eq!(extract_first_pipe_segment("git status"), "git status");
    }

    #[test]
    fn test_extract_first_pipe_segment_quoted_pipe() {
        assert_eq!(
            extract_first_pipe_segment("git log --format='%H | %s' | head"),
            "git log --format='%H | %s'"
        );
    }

    #[test]
    fn test_extract_first_pipe_segment_double_pipe_skipped() {
        assert_eq!(
            extract_first_pipe_segment("cmd1 || cmd2 | cmd3"),
            "cmd1 || cmd2"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_simple() {
        assert_eq!(extract_pipeline_pattern("git log --oneline"), "git log");
    }

    #[test]
    fn test_extract_pipeline_pattern_with_pipe() {
        assert_eq!(
            extract_pipeline_pattern("git log --oneline | head -5"),
            "git log | head"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_multi_pipe() {
        assert_eq!(
            extract_pipeline_pattern("jest --runInBand 2>&1 | grep -E PASS | tail -15"),
            "jest | grep | tail"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_path_normalization() {
        assert_eq!(
            extract_pipeline_pattern("../../node_modules/.bin/jest | head"),
            "jest | head"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_env_prefix() {
        assert_eq!(
            extract_pipeline_pattern("RUST_LOG=debug cargo test | grep FAIL"),
            "cargo test | grep"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_sudo() {
        assert_eq!(
            extract_pipeline_pattern("sudo git log | head"),
            "git log | head"
        );
    }

    #[test]
    fn test_extract_pipeline_pattern_regex_pipe_not_split() {
        // Regex | without spaces must NOT be treated as a pipe
        assert_eq!(extract_pipeline_pattern("rg foo|bar path"), "rg");
        assert_eq!(extract_pipeline_pattern("grep ON|CASCADE file"), "grep");
        assert_eq!(
            extract_pipeline_pattern("rg enableSelectAllMatching|otherThing src/"),
            "rg"
        );
    }

    #[test]
    fn test_normalize_binary_name() {
        assert_eq!(normalize_binary_name("jest"), "jest");
        assert_eq!(
            normalize_binary_name("../../node_modules/.bin/jest"),
            "jest"
        );
        assert_eq!(normalize_binary_name("./scripts/build.sh"), "build.sh");
        assert_eq!(normalize_binary_name("/usr/bin/git"), "git");
    }
}
