use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::utils::estimate_tokens;

const MAX_RAW_FILES: usize = 10;

fn learn_dir() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".local/share/tpf/learn"))
}

/// Derive a directory name from a command: "git status" → "git_status", "git log --stat -3" → "git_log"
fn command_slug(cmd: &str) -> String {
    let words: Vec<&str> = cmd.split_whitespace().collect();
    // Take first two words max (command + subcommand), skip flags
    let parts: Vec<&str> = words
        .iter()
        .filter(|w| !w.starts_with('-'))
        .take(2)
        .copied()
        .collect();
    if parts.is_empty() {
        return "unknown".to_string();
    }
    parts
        .join("_")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn is_active() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WARNED: AtomicBool = AtomicBool::new(false);

    let active = std::env::var("TPF_LEARN").unwrap_or_default() == "1";
    if active && !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!("tpf: learn mode active — raw command output (which may include secrets) will be saved to ~/.local/share/tpf/learn/");
    }
    active
}

#[derive(Serialize, Deserialize)]
struct Meta {
    command_pattern: String,
    total_invocations: usize,
    captures: Vec<CaptureEntry>,
}

#[derive(Serialize, Deserialize)]
struct CaptureEntry {
    timestamp: String,
    full_command: String,
    input_tokens: usize,
    output_tokens: usize,
    saved_tokens: usize,
    savings_pct: f64,
    exit_code: i32,
    filter_type: String,
    raw_file: String,
    filtered_file: String,
    raw_bytes: usize,
    filtered_bytes: usize,
    project: String,
    tool: String,
    model: String,
}

pub fn capture(command: &str, raw: &str, filtered: &str, filter_type: &str, exit_code: i32) {
    if let Err(e) = try_capture(command, raw, filtered, filter_type, exit_code) {
        eprintln!("tpf: learn warning: {}", e);
    }
}

fn try_capture(
    command: &str,
    raw: &str,
    filtered: &str,
    filter_type: &str,
    exit_code: i32,
) -> Result<()> {
    let base = learn_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;
    let slug = command_slug(command);
    let cmd_dir = base.join(&slug);
    std::fs::create_dir_all(&cmd_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&cmd_dir, std::fs::Permissions::from_mode(0o700));
    }

    let input_tokens = estimate_tokens(raw);
    let output_tokens = estimate_tokens(filtered);
    let saved = input_tokens.saturating_sub(output_tokens);
    let pct = if input_tokens > 0 {
        (saved as f64 / input_tokens as f64) * 100.0
    } else {
        0.0
    };

    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f").to_string();
    let raw_file = format!("{}_raw.txt", ts);
    let filtered_file = format!("{}_filtered.txt", ts);

    // Write raw output (truncate at 512KB on a safe UTF-8 boundary)
    let raw_content = if raw.len() > 512 * 1024 {
        let mut end = 512 * 1024;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}... (truncated at 512KB)", &raw[..end])
    } else {
        raw.to_string()
    };
    let raw_path = cmd_dir.join(&raw_file);
    std::fs::write(&raw_path, &raw_content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&raw_path, std::fs::Permissions::from_mode(0o600));
    }

    // Write filtered output
    let filtered_path = cmd_dir.join(&filtered_file);
    std::fs::write(&filtered_path, filtered)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&filtered_path, std::fs::Permissions::from_mode(0o600));
    }

    // Load or create meta.json
    let meta_path = cmd_dir.join("meta.json");
    let mut meta = load_meta(&meta_path, &slug);

    meta.total_invocations += 1;
    meta.captures.push(CaptureEntry {
        timestamp: ts,
        full_command: command.to_string(),
        input_tokens,
        output_tokens,
        saved_tokens: saved,
        savings_pct: pct,
        exit_code,
        filter_type: filter_type.to_string(),
        raw_file: raw_file.clone(),
        filtered_file: filtered_file.clone(),
        raw_bytes: raw.len(),
        filtered_bytes: filtered.len(),
        project: std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        tool: std::env::var("TPF_LLM_TOOL").unwrap_or_default(),
        model: std::env::var("TPF_LLM_MODEL").unwrap_or_default(),
    });

    // Rotate: keep only last MAX_RAW_FILES raw captures on disk
    rotate_raw_files(&cmd_dir, &mut meta);

    // Write meta.json (once, after rotation)
    let json = serde_json::to_string_pretty(&meta)?;
    std::fs::write(&meta_path, &json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&meta_path, std::fs::Permissions::from_mode(0o600));
    }

    eprintln!(
        "tpf: learn: {} → {}/{} ({} in, {} out, {:.1}%)",
        command, slug, raw_file, input_tokens, output_tokens, pct
    );

    Ok(())
}

fn load_meta(path: &Path, slug: &str) -> Meta {
    if path.exists() {
        if let Ok(content) = std::fs::read_to_string(path) {
            if let Ok(meta) = serde_json::from_str::<Meta>(&content) {
                return meta;
            }
        }
    }
    Meta {
        command_pattern: slug.replace('_', " "),
        total_invocations: 0,
        captures: Vec::new(),
    }
}

fn rotate_raw_files(cmd_dir: &Path, meta: &mut Meta) {
    while meta.captures.len() > MAX_RAW_FILES {
        let old = meta.captures.remove(0);
        let _ = std::fs::remove_file(cmd_dir.join(&old.raw_file));
        let _ = std::fs::remove_file(cmd_dir.join(&old.filtered_file));
    }
}

/// Show summary of all captured learn data
pub fn show() -> Result<()> {
    let base = learn_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;

    if !base.exists() {
        println!("No learn data yet. Enable: TPF_LEARN=1 tpf <command>");
        return Ok(());
    }

    let mut cmd_dirs: Vec<_> = std::fs::read_dir(&base)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .collect();
    cmd_dirs.sort_by_key(|e| e.file_name());

    if cmd_dirs.is_empty() {
        println!("No learn data yet. Enable: TPF_LEARN=1 tpf <command>");
        return Ok(());
    }

    println!("Learn data: {}\n", base.display());
    println!(
        "  {:25} {:>6} {:>10} {:>10} {:>10} {:>7}",
        "COMMAND", "RUNS", "AVG IN", "AVG OUT", "AVG SAVED", "AVG %"
    );
    println!("  {}", "-".repeat(75));

    for entry in &cmd_dirs {
        let meta_path = entry.path().join("meta.json");
        if let Ok(content) = std::fs::read_to_string(&meta_path) {
            if let Ok(meta) = serde_json::from_str::<Meta>(&content) {
                let n = meta.total_invocations;
                if n == 0 {
                    continue;
                }
                let (avg_in, avg_out, avg_saved, avg_pct) = if meta.captures.is_empty() {
                    (0, 0, 0, 0.0)
                } else {
                    let c = &meta.captures;
                    let sum_in: usize = c.iter().map(|e| e.input_tokens).sum();
                    let sum_out: usize = c.iter().map(|e| e.output_tokens).sum();
                    let sum_saved: usize = c.iter().map(|e| e.saved_tokens).sum();
                    let sum_pct: f64 = c.iter().map(|e| e.savings_pct).sum();
                    let len = c.len();
                    (
                        sum_in / len,
                        sum_out / len,
                        sum_saved / len,
                        sum_pct / len as f64,
                    )
                };
                println!(
                    "  {:25} {:>6} {:>10} {:>10} {:>10} {:>6.1}%",
                    meta.command_pattern, n, avg_in, avg_out, avg_saved, avg_pct
                );
            }
        }
    }

    println!("\nBrowse: ls {}/{{command_dir}}/", base.display());
    println!("Raw:    cat {}/{{command_dir}}/*_raw.txt", base.display());
    println!("Clear:  rm -rf {}", base.display());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_slug() {
        assert_eq!(command_slug("git status"), "git_status");
        assert_eq!(command_slug("git log --stat -3"), "git_log");
        assert_eq!(command_slug("cargo test --all"), "cargo_test");
        assert_eq!(command_slug("ls -la"), "ls");
        assert_eq!(command_slug("find . -name '*.rs'"), "find__");
        assert_eq!(command_slug(""), "unknown");
    }

    #[test]
    fn test_is_active() {
        let prev = std::env::var("TPF_LEARN").ok();
        std::env::remove_var("TPF_LEARN");
        assert!(!is_active());
        std::env::set_var("TPF_LEARN", "1");
        assert!(is_active());
        std::env::remove_var("TPF_LEARN");
        if let Some(v) = prev {
            std::env::set_var("TPF_LEARN", v);
        }
    }

    #[test]
    fn test_capture_creates_directory_structure() {
        let base = learn_dir().expect("should have learn dir");
        capture(
            "git status",
            "On branch main\n  (use \"git add\" to stage)\nmodified: foo.rs\n",
            "On branch main\nmodified: foo.rs\n",
            "stub",
            0,
        );

        let cmd_dir = base.join("git_status");
        assert!(cmd_dir.exists(), "command dir should exist");
        assert!(cmd_dir.join("meta.json").exists(), "meta.json should exist");

        // Verify meta.json content
        let content = std::fs::read_to_string(cmd_dir.join("meta.json")).expect("read meta");
        let meta: Meta = serde_json::from_str(&content).expect("parse meta");
        assert!(meta.total_invocations >= 1);
        assert!(!meta.captures.is_empty());
        assert_eq!(meta.captures.last().unwrap().full_command, "git status");

        // Verify raw file exists
        let last = meta.captures.last().unwrap();
        assert!(cmd_dir.join(&last.raw_file).exists());
        assert!(cmd_dir.join(&last.filtered_file).exists());

        // Clean up
        let _ = std::fs::remove_dir_all(&cmd_dir);
    }

    #[test]
    fn test_meta_accumulates() {
        let base = learn_dir().expect("should have learn dir");
        let cmd_dir = base.join("git_branch");
        let _ = std::fs::remove_dir_all(&cmd_dir);

        capture(
            "git branch",
            "* main\n  dev\n",
            "* main\n  dev\n",
            "stub",
            0,
        );
        capture(
            "git branch -a",
            "* main\n  dev\n  remotes/origin/main\n",
            "* main\n  dev\n  remotes/origin/main\n",
            "stub",
            0,
        );

        let content = std::fs::read_to_string(cmd_dir.join("meta.json")).expect("read meta");
        let meta: Meta = serde_json::from_str(&content).expect("parse meta");
        assert_eq!(meta.total_invocations, 2);
        assert_eq!(meta.captures.len(), 2);

        // Clean up
        let _ = std::fs::remove_dir_all(&cmd_dir);
    }
}
