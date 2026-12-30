//! Raw output recovery - saves full command output to disk on failure.
//!
//! When a command exits non-zero, the raw (unfiltered) output is written to
//! `$TPF_DATA_DIR/tee/` (or `~/.local/share/tpf/tee/`) with a timestamp and command slug.
//! A hint path is printed to stderr so the user can retrieve the full output.

use chrono::Local;

use crate::config::TeeConfig;

pub struct TeeCapture {
    pub hint: String,
    pub artifact_handle: Option<String>,
}

pub fn tee_and_hint(
    raw: &str,
    command_slug: &str,
    source_cmd: &str,
    exit_code: i32,
    config: &TeeConfig,
) -> Option<TeeCapture> {
    // Check TPF_TEE=0 env var
    if std::env::var("TPF_TEE").unwrap_or_default() == "0" {
        return None;
    }

    // Check mode
    match config.mode.as_str() {
        "never" => return None,
        "failures" if exit_code == 0 => return None,
        "always" | "failures" => {}
        _ => return None,
    }

    // Check minimum size
    if raw.len() < config.min_size {
        return None;
    }

    // Try to write tee file, silently return None on any error
    write_tee_file(raw, command_slug, source_cmd, exit_code, config)
}

fn write_tee_file(
    raw: &str,
    command_slug: &str,
    source_cmd: &str,
    exit_code: i32,
    config: &TeeConfig,
) -> Option<TeeCapture> {
    let primary_dir = crate::config::tee_dir()?;
    match write_tee_file_in_dir(
        &primary_dir,
        raw,
        command_slug,
        source_cmd,
        exit_code,
        config,
    ) {
        Ok(capture) => Some(capture),
        Err(err)
            if crate::config::non_empty_env("TPF_TEE_DIR").is_none()
                && crate::config::is_io_permission_error(&err) =>
        {
            let fallback_dir = crate::config::sandbox_fallback_data_dir().join("tee");
            if fallback_dir == primary_dir {
                return None;
            }
            crate::config::ensure_private_sandbox_dir(&fallback_dir).ok()?;
            write_tee_file_in_dir(
                &fallback_dir,
                raw,
                command_slug,
                source_cmd,
                exit_code,
                config,
            )
            .ok()
        }
        Err(_) => None,
    }
}

fn write_tee_file_in_dir(
    tee_dir: &std::path::Path,
    raw: &str,
    command_slug: &str,
    source_cmd: &str,
    exit_code: i32,
    config: &TeeConfig,
) -> std::io::Result<TeeCapture> {
    #[cfg(unix)]
    let parent_existed = tee_dir.parent().map(|p| p.exists()).unwrap_or(true);
    #[cfg(unix)]
    let tee_existed = tee_dir.exists();

    #[cfg(unix)]
    if let Some(parent) = tee_dir.parent() {
        let _ = std::fs::create_dir_all(parent);
        if !parent_existed {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    std::fs::create_dir_all(tee_dir)?;
    #[cfg(unix)]
    if !tee_existed {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(tee_dir, std::fs::Permissions::from_mode(0o700));
    }

    let sanitized_slug: String = command_slug
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(50)
        .collect();

    let timestamp = Local::now().format("%Y%m%d_%H%M%S");
    let filename = format!("{}_{}.log", timestamp, sanitized_slug);
    let path = tee_dir.join(&filename);

    // Truncate if exceeds max_file_size (safe UTF-8 boundary)
    let content = if raw.len() > config.max_file_size {
        let mut end = config.max_file_size;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    } else {
        raw
    };

    std::fs::write(&path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }

    // Rotate: keep only last max_files
    rotate_tee_files(tee_dir, config.max_files);

    let artifact_handle = crate::artifacts::ArtifactStore::open().and_then(|store| {
        store
            .store_text(crate::artifacts::StoreRequest {
                kind: "tee",
                source_cmd,
                content,
                original_bytes: Some(raw.len()),
                filter_type: Some("tee"),
                exit_code: Some(exit_code),
                session_id: std::env::var("TPF_SESSION_ID").ok().as_deref(),
                parent_handle: None,
                read_path: None,
                read_offset: None,
                read_limit: None,
                read_mode: None,
                content_hash: None,
                max_bytes: Some(config.max_file_size),
            })
            .ok()
            .map(|meta| meta.handle)
    });

    let mut hint = format!("[full output: {}]", path.display());
    if let Some(handle) = artifact_handle.as_deref() {
        hint.push('\n');
        hint.push_str(&crate::artifacts::detail_hint(handle));
    }

    Ok(TeeCapture {
        hint,
        artifact_handle,
    })
}

fn rotate_tee_files(tee_dir: &std::path::Path, max_files: usize) {
    if let Ok(entries) = std::fs::read_dir(tee_dir) {
        let mut files: Vec<_> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "log"))
            .collect();

        if files.len() > max_files {
            files.sort_by_key(|e| e.file_name());
            let to_remove = files.len() - max_files;
            for entry in files.iter().take(to_remove) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Serialize tests that touch TPF_TEE* env vars to prevent parallel races
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn test_config() -> TeeConfig {
        TeeConfig {
            mode: "failures".to_string(),
            max_files: 20,
            max_file_size: 1_048_576,
            min_size: 500,
        }
    }

    #[test]
    fn test_disabled_via_env() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("TPF_TEE").ok();
        std::env::set_var("TPF_TEE", "0");
        let result = tee_and_hint(
            "x".repeat(1000).as_str(),
            "test",
            "cargo test",
            1,
            &test_config(),
        );
        assert!(result.is_none());
        std::env::remove_var("TPF_TEE");
        if let Some(v) = prev {
            std::env::set_var("TPF_TEE", v);
        }
    }

    #[test]
    fn test_never_mode() {
        let config = TeeConfig {
            mode: "never".to_string(),
            ..test_config()
        };
        let result = tee_and_hint("x".repeat(1000).as_str(), "test", "cargo test", 1, &config);
        assert!(result.is_none());
    }

    #[test]
    fn test_failures_only_success() {
        let result = tee_and_hint(
            "x".repeat(1000).as_str(),
            "test",
            "cargo test",
            0,
            &test_config(),
        );
        assert!(result.is_none());
    }

    #[test]
    fn test_min_size_skip() {
        let result = tee_and_hint("short", "test", "cargo test", 1, &test_config());
        assert!(result.is_none());
    }

    #[test]
    fn test_failures_with_failure() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev_tee = std::env::var("TPF_TEE").ok();
        let prev_tee_dir = std::env::var("TPF_TEE_DIR").ok();
        let prev_art_dir = std::env::var("TPF_ARTIFACT_DIR").ok();
        std::env::remove_var("TPF_TEE");
        std::env::set_var("TPF_TEE_DIR", tmp.path().join("tee"));
        std::env::set_var("TPF_ARTIFACT_DIR", tmp.path().join("artifacts"));
        let raw = "x".repeat(1000);
        let result = tee_and_hint(&raw, "test_cmd", "cargo test --lib", 1, &test_config());
        assert!(result.is_some());
        let hint = result.expect("should have hint");
        assert!(hint.hint.contains("[full output:"));
        assert!(hint.hint.contains("test_cmd"));
        match prev_tee {
            Some(v) => std::env::set_var("TPF_TEE", v),
            None => std::env::remove_var("TPF_TEE"),
        }
        match prev_tee_dir {
            Some(v) => std::env::set_var("TPF_TEE_DIR", v),
            None => std::env::remove_var("TPF_TEE_DIR"),
        }
        match prev_art_dir {
            Some(v) => std::env::set_var("TPF_ARTIFACT_DIR", v),
            None => std::env::remove_var("TPF_ARTIFACT_DIR"),
        }
    }

    #[test]
    fn test_always_mode_success() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev_tee = std::env::var("TPF_TEE").ok();
        let prev_tee_dir = std::env::var("TPF_TEE_DIR").ok();
        let prev_art_dir = std::env::var("TPF_ARTIFACT_DIR").ok();
        std::env::remove_var("TPF_TEE");
        std::env::set_var("TPF_TEE_DIR", tmp.path().join("tee"));
        std::env::set_var("TPF_ARTIFACT_DIR", tmp.path().join("artifacts"));
        let config = TeeConfig {
            mode: "always".to_string(),
            ..test_config()
        };
        let raw = "x".repeat(1000);
        let result = tee_and_hint(&raw, "always_test", "cargo build", 0, &config);
        assert!(result.is_some());
        match prev_tee {
            Some(v) => std::env::set_var("TPF_TEE", v),
            None => std::env::remove_var("TPF_TEE"),
        }
        match prev_tee_dir {
            Some(v) => std::env::set_var("TPF_TEE_DIR", v),
            None => std::env::remove_var("TPF_TEE_DIR"),
        }
        match prev_art_dir {
            Some(v) => std::env::set_var("TPF_ARTIFACT_DIR", v),
            None => std::env::remove_var("TPF_ARTIFACT_DIR"),
        }
    }
}
