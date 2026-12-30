//! Learn mode — silently captures raw and filtered output to disk for recipe development.
//!
//! Each command gets its own directory under `~/.local/share/tpf/learn/<slug>/`
//! with `meta.json` (invocation stats) and timestamped raw/filtered text files.
//! Activated via `tpf learn on` (config) or `TPF_LEARN=1` (env).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::utils::estimate_tokens;

const MAX_RAW_FILES: usize = 10;

fn learn_dir() -> Option<PathBuf> {
    crate::config::learn_dir()
}

/// Derive a directory name from a command: "git status" → "git_status", "git log --stat -3" → "git_log"
fn command_slug(cmd: &str) -> String {
    let normalized = crate::filter::context::normalize_source_command(cmd);
    let words: Vec<&str> = normalized.split_whitespace().collect();
    // Take first two words max (command + subcommand), skip flags
    let mut parts: Vec<&str> = words
        .iter()
        .filter(|w| !w.starts_with('-'))
        .take(2)
        .copied()
        .collect();
    if parts.is_empty() {
        return "unknown".to_string();
    }
    if let Some(base) = parts[0].rsplit('/').next().filter(|s| !s.is_empty()) {
        parts[0] = base;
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

pub fn is_active_with_config(config: &crate::config::Config) -> bool {
    let env_override = std::env::var("TPF_LEARN").unwrap_or_default() == "1";
    env_override || config.learn.enabled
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
    #[serde(default)]
    raw_artifact: Option<String>,
    #[serde(default)]
    filtered_artifact: Option<String>,
    raw_bytes: usize,
    filtered_bytes: usize,
    project: String,
    tool: String,
    model: String,
}

#[cfg(test)]
fn capture(command: &str, raw: &str, filtered: &str, filter_type: &str, exit_code: i32) {
    capture_with_verbosity(command, raw, filtered, filter_type, exit_code, false);
}

pub fn capture_with_verbosity(
    command: &str,
    raw: &str,
    filtered: &str,
    filter_type: &str,
    exit_code: i32,
    verbose: bool,
) {
    if let Err(e) = try_capture(command, raw, filtered, filter_type, exit_code) {
        if verbose {
            eprintln!("tpf: learn warning: {}", e);
        }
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
    #[cfg(unix)]
    let base_existed = base.exists();
    #[cfg(unix)]
    let cmd_dir_existed = cmd_dir.exists();
    std::fs::create_dir_all(&cmd_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !base_existed {
            let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
        }
        if !cmd_dir_existed {
            let _ = std::fs::set_permissions(&cmd_dir, std::fs::Permissions::from_mode(0o700));
        }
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
    let artifact_store = crate::artifacts::ArtifactStore::open();
    let raw_artifact = artifact_store.as_ref().and_then(|store| {
        store
            .store_text(crate::artifacts::StoreRequest {
                kind: "learn-raw",
                source_cmd: command,
                content: &raw_content,
                original_bytes: Some(raw.len()),
                filter_type: Some(filter_type),
                exit_code: Some(exit_code),
                session_id: std::env::var("TPF_SESSION_ID").ok().as_deref(),
                parent_handle: None,
                read_path: None,
                read_offset: None,
                read_limit: None,
                read_mode: None,
                content_hash: None,
                max_bytes: Some(512 * 1024),
            })
            .ok()
            .map(|meta| meta.handle)
    });
    let filtered_artifact = artifact_store.as_ref().and_then(|store| {
        store
            .store_text(crate::artifacts::StoreRequest {
                kind: "learn-filtered",
                source_cmd: command,
                content: filtered,
                original_bytes: None,
                filter_type: Some(filter_type),
                exit_code: Some(exit_code),
                session_id: std::env::var("TPF_SESSION_ID").ok().as_deref(),
                parent_handle: raw_artifact.as_deref(),
                read_path: None,
                read_offset: None,
                read_limit: None,
                read_mode: None,
                content_hash: None,
                max_bytes: Some(512 * 1024),
            })
            .ok()
            .map(|meta| meta.handle)
    });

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
        raw_artifact,
        filtered_artifact,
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

/// A learn sample with content and its file path on disk.
pub struct LearnSample {
    pub full_command: String,
    pub content: String,
    pub raw_path: String,
    pub filtered_path: String,
    pub tokens: usize,
}

/// Find raw output samples matching a command pattern.
/// Searches all learn dirs, checks captures[].full_command against the pattern regex.
/// Returns up to `limit` samples as (full_command, raw_output_content).
pub fn find_samples(cmd_pattern: &str, limit: usize) -> Vec<(String, String)> {
    find_samples_detailed(cmd_pattern, limit)
        .into_iter()
        .map(|s| (s.full_command, s.content))
        .collect()
}

/// Like find_samples but returns full metadata including file paths.
pub fn find_samples_detailed(cmd_pattern: &str, limit: usize) -> Vec<LearnSample> {
    find_samples_inner(cmd_pattern, limit).unwrap_or_default()
}

fn find_samples_inner(cmd_pattern: &str, limit: usize) -> Result<Vec<LearnSample>> {
    let base = learn_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;
    if !base.exists() {
        return Ok(Vec::new());
    }

    let re = regex::Regex::new(cmd_pattern)
        .with_context(|| format!("Invalid sample search pattern: {}", cmd_pattern))?;

    let mut results = Vec::new();

    let dirs = std::fs::read_dir(&base)?;
    for entry in dirs.flatten() {
        if !entry.path().is_dir() {
            continue;
        }

        let meta_path = entry.path().join("meta.json");
        let content = match std::fs::read_to_string(&meta_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let meta: Meta = match serde_json::from_str(&content) {
            Ok(m) => m,
            Err(_) => continue,
        };

        for capture in meta.captures.iter().rev() {
            if !re.is_match(&capture.full_command) {
                continue;
            }

            let raw_path = entry.path().join(&capture.raw_file);
            let filtered_path = entry.path().join(&capture.filtered_file);
            let raw_content = match std::fs::read_to_string(&raw_path) {
                Ok(c) => c,
                Err(_) => continue,
            };

            let tokens = crate::utils::estimate_tokens(&raw_content);

            // Truncate content for embedding, but keep full path for file access
            let truncated = if raw_content.len() > 4000 {
                let mut end = 4000;
                while end > 0 && !raw_content.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}... (truncated)", &raw_content[..end])
            } else {
                raw_content
            };

            results.push(LearnSample {
                full_command: capture.full_command.clone(),
                content: truncated,
                raw_path: raw_path.to_string_lossy().into_owned(),
                filtered_path: filtered_path.to_string_lossy().into_owned(),
                tokens,
            });

            if results.len() >= limit {
                return Ok(results);
            }
        }
    }

    Ok(results)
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
    fn test_is_active_with_config() {
        let prev = std::env::var("TPF_LEARN").ok();

        // Neither env nor config → inactive
        std::env::remove_var("TPF_LEARN");
        let mut config = crate::config::Config::default();
        assert!(!is_active_with_config(&config));

        // Config enabled → active
        config.learn.enabled = true;
        assert!(is_active_with_config(&config));

        // Env override → active even with config off
        config.learn.enabled = false;
        std::env::set_var("TPF_LEARN", "1");
        assert!(is_active_with_config(&config));

        // Restore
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

    #[test]
    fn test_command_slug_strips_env_prefixes_and_binary_paths() {
        assert_eq!(
            command_slug("CI=true SECRET=hidden git remote get-url origin"),
            "git_remote"
        );
        assert_eq!(
            command_slug("sudo env RUST_LOG=debug /Users/alice/.cargo/bin/hoplon query see"),
            "hoplon_query"
        );
    }
}
