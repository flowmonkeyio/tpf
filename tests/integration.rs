use std::process::Command;

fn tpf_bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tpf"));
    // Use a temp DB so tests don't pollute user data
    cmd.env(
        "TPF_DB_PATH",
        std::env::temp_dir().join("tpf_integration_test.db"),
    );
    // Clear TPF_PIPE to prevent leakage from parent environment
    cmd.env_remove("TPF_PIPE");
    cmd
}

fn extract_detail_handle(text: &str) -> Option<String> {
    let marker = "[detail: tpf detail ";
    let start = text.find(marker)? + marker.len();
    let end = text[start..].find(']')?;
    Some(text[start..start + end].to_string())
}

#[test]
fn test_version() {
    let output = tpf_bin().arg("--version").output().expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tpf"));
}

#[test]
fn test_rewrite_git_status() {
    let output = tpf_bin()
        .args(["rewrite", "git", "status"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "tpf git status");
}

#[test]
fn test_rewrite_unsupported_proxied() {
    let output = tpf_bin()
        .args(["rewrite", "python", "x.py"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "tpf python x.py");
}

#[test]
fn test_rewrite_pipe_accepted() {
    let output = tpf_bin()
        .args(["rewrite", "git", "log", "|", "head"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "TPF_PIPE='head' tpf git log");
}

#[test]
fn test_exec_simple_pipeline() {
    let output = tpf_bin()
        .args(["exec", "echo hello | cat"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("hello"));
}

#[test]
fn test_exec_preserves_exit_code() {
    let output = tpf_bin()
        .args(["exec", "false"])
        .output()
        .expect("should run");
    assert!(!output.status.success());
}

#[test]
fn test_rewrite_double_pipe_rejected() {
    let output = tpf_bin()
        .args(["rewrite", "git", "log", "||", "echo", "fail"])
        .output()
        .expect("should run");
    assert!(!output.status.success());
}

#[test]
fn test_guide_prints_instructions() {
    let output = tpf_bin().arg("guide").output().expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("TPF (Token Proxy Filter)"));
    assert!(stdout.contains("Prefix commands with tpf"));
    assert!(stdout.contains("TPF_PIPE"));
    assert!(stdout.contains("--passthrough-tty"));
    assert!(stdout.contains("automatically retry"));
    assert!(stdout.contains("tpf filter"));
    assert!(stdout.contains("tpf analyze"));
    assert!(stdout.contains("tpf recipes"));
}

#[test]
fn test_filter_stdin() {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = tpf_bin()
        .args(["filter", "--cmd", "test-cmd", "-v"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("should spawn");

    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"line1\nline2\nline3\n")
        .expect("write stdin");

    let output = child.wait_with_output().expect("should complete");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("line1"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("tpf filter"));
    assert!(stderr.contains("tokens"));
}

#[test]
fn test_filter_stdin_source_cmd_tracks_metadata() {
    use rusqlite::Connection;
    use std::io::Write;
    use std::process::Stdio;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("phase0.db");

    let mut child = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .args([
            "filter",
            "--source-cmd",
            "env RUST_LOG=debug cargo test -- --nocapture",
            "--route",
            "prompt-compress",
            "--kind",
            "test",
            "--exit-code",
            "1",
            "--tool",
            "codex",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("should spawn");

    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Compiling demo\nFinished test profile\n")
        .expect("write stdin");

    let output = child.wait_with_output().expect("should complete");
    assert!(output.status.success());

    let conn = Connection::open(&db_path).expect("should open tracking db");
    let row = conn
        .query_row(
            "SELECT original_cmd, normalized_cmd, exit_code, route, content_kind FROM commands LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .expect("should read tracked row");

    assert_eq!(row.0, "env RUST_LOG=debug cargo test -- --nocapture");
    assert_eq!(row.1, "cargo test -- --nocapture");
    assert_eq!(row.2, 1);
    assert_eq!(row.3, "prompt-compress");
    assert_eq!(row.4, "test");
}

#[test]
fn test_read_tracks_read_metadata_and_numbers_lines() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("read.db");
    let file_path = tmp.path().join("notes.md");
    std::fs::write(&file_path, "alpha\nbeta\n\ngamma\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "2",
            "--limit",
            "2",
            "--mode",
            "auto",
            "--numbered",
        ])
        .output()
        .expect("should run read");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("     2 beta"));
    assert!(stdout.contains("     3 "));

    let conn = Connection::open(&db_path).expect("should open tracking db");
    let row = conn
        .query_row(
            "SELECT route, content_kind, read_path, read_offset, read_limit, read_mode, content_hash FROM commands LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .expect("should read tracked row");

    assert_eq!(row.0, "read");
    assert_eq!(row.1, "read");
    assert_eq!(row.2, file_path.to_str().expect("utf8 path"));
    assert_eq!(row.3, 2);
    assert_eq!(row.4, 2);
    assert_eq!(row.5, "doc");
    assert!(!row.6.is_empty());
}

#[test]
fn test_detail_reads_back_full_slice_from_handle() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("detail.db");
    let artifact_dir = tmp.path().join("artifacts");
    let file_path = tmp.path().join("doc.md");
    let content = (1..=80)
        .map(|idx| format!("line {} body body body", idx))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&file_path, format!("{}\n", content)).expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .env("TPF_SESSION_ID", "detail-session")
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "1",
            "--limit",
            "40",
        ])
        .output()
        .expect("should run initial read");
    assert!(output.status.success());

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .env("TPF_SESSION_ID", "detail-session")
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "1",
            "--limit",
            "40",
        ])
        .output()
        .expect("should run read");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let handle = extract_detail_handle(&stdout).unwrap_or_else(|| {
        panic!("expected detail handle in output, got:\n{}", stdout);
    });

    let detail = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .args(["detail", &handle])
        .output()
        .expect("should run detail");

    assert!(detail.status.success());
    let detail_stdout = String::from_utf8_lossy(&detail.stdout);
    assert!(detail_stdout.contains("line 1 body body body"));
    assert!(detail_stdout.contains("line 40 body body body"));
}

#[test]
fn test_detail_rejects_invalid_handle() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_ARTIFACT_DIR", tmp.path())
        .args(["detail", "../escape"])
        .output()
        .expect("should run detail");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid"));
}

#[test]
fn test_detail_reports_truncated_artifact() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let artifact_dir = tmp.path().join("artifacts");
    std::fs::create_dir_all(artifact_dir.join("meta")).expect("meta dir");
    std::fs::create_dir_all(artifact_dir.join("content")).expect("content dir");
    std::fs::write(artifact_dir.join("content/art_demo.txt"), "partial content").expect("content");
    std::fs::write(
        artifact_dir.join("meta/art_demo.json"),
        r#"{
  "handle": "art_demo",
  "kind": "tee",
  "created_at": "2026-03-28T00:00:00Z",
  "source_cmd": "cargo test",
  "filter_type": "tee",
  "exit_code": 1,
  "session_id": null,
  "parent_handle": null,
  "read_path": null,
  "read_offset": null,
  "read_limit": null,
  "read_mode": null,
  "content_hash": "abc123",
  "original_bytes": 100,
  "stored_bytes": 15,
  "truncated": true,
  "content_file": "art_demo.txt"
}"#,
    )
    .expect("meta");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .args(["detail", "art_demo"])
        .output()
        .expect("should run detail");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("partial content"));
    assert!(stdout.contains("artifact truncated"));
}

#[test]
fn test_repeated_read_in_same_session_returns_reference_then_diff() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("stateful.db");
    let artifact_dir = tmp.path().join("artifacts");
    let file_path = tmp.path().join("notes.md");
    let content = (1..=80)
        .map(|idx| format!("line {} value value value", idx))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&file_path, format!("{}\n", content)).expect("should write file");

    let first = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .env("TPF_SESSION_ID", "session-a")
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "1",
            "--limit",
            "40",
        ])
        .output()
        .expect("should run first read");
    assert!(first.status.success());
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(first_stdout.contains("line 1 value value value"));

    let second = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .env("TPF_SESSION_ID", "session-a")
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "1",
            "--limit",
            "40",
        ])
        .output()
        .expect("should run second read");
    assert!(second.status.success());
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    assert!(second_stdout.contains("[same as previous read in this session:"));
    let second_handle = extract_detail_handle(&second_stdout).expect("reference handle");

    let updated = content.replace("line 2 value value value", "line 2 value changed changed");
    std::fs::write(&file_path, format!("{}\n", updated)).expect("should rewrite file");

    let third = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &artifact_dir)
        .env("TPF_SESSION_ID", "session-a")
        .args([
            "read",
            file_path.to_str().expect("utf8 path"),
            "--offset",
            "1",
            "--limit",
            "40",
        ])
        .output()
        .expect("should run third read");
    assert!(third.status.success());
    let third_stdout = String::from_utf8_lossy(&third.stdout);
    assert!(third_stdout.contains("@@ line 2 @@"));
    assert!(third_stdout.contains("-line 2 value value value"));
    assert!(third_stdout.contains("+line 2 value changed changed"));
    let third_handle = extract_detail_handle(&third_stdout).expect("diff handle");
    assert_ne!(second_handle, third_handle);
}

#[test]
fn test_execution_shaping_tracks_effective_git_status_command() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let repo = tmp.path().join("repo");
    let db_path = tmp.path().join("phase5.db");
    let config_path = tmp.path().join("tpf-config.toml");
    std::fs::create_dir_all(&repo).expect("should create repo");
    std::fs::write(
        &config_path,
        "[execution_shaping]\nenabled = true\nprofiles = [\"git_status_porcelain_v1\"]\n",
    )
    .expect("should write config");

    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repo)
        .output()
        .expect("git init should run");
    assert!(init.status.success());

    std::fs::write(repo.join("notes.txt"), "hello\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_CONFIG_PATH", &config_path)
        .current_dir(&repo)
        .args(["git", "status"])
        .output()
        .expect("should run tpf git status");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("?? notes.txt"));
    assert!(stdout.contains("## "));

    let conn = Connection::open(&db_path).expect("should open tracking db");
    let row = conn
        .query_row(
            "SELECT original_cmd, effective_cmd, injected_profile FROM commands LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .expect("should read tracked row");

    assert_eq!(row.0, "git status");
    assert_eq!(row.1, "git status --porcelain=v1 --branch");
    assert_eq!(row.2, "git_status_porcelain_v1");
}

#[test]
fn test_execution_shaping_is_disabled_without_profile_config() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let repo = tmp.path().join("repo");
    let db_path = tmp.path().join("phase5-default.db");
    let config_path = tmp.path().join("empty-config.toml");
    std::fs::create_dir_all(&repo).expect("should create repo");
    std::fs::write(&config_path, "").expect("should write config");

    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repo)
        .output()
        .expect("git init should run");
    assert!(init.status.success());

    std::fs::write(repo.join("notes.txt"), "hello\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_CONFIG_PATH", &config_path)
        .current_dir(&repo)
        .args(["git", "status"])
        .output()
        .expect("should run tpf git status");

    assert!(output.status.success());

    let conn = Connection::open(&db_path).expect("should open tracking db");
    let row = conn
        .query_row(
            "SELECT effective_cmd, injected_profile FROM commands LIMIT 1",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .expect("should read tracked row");

    assert!(row.0.is_empty());
    assert!(row.1.is_empty());
}

#[test]
fn test_echo_passthrough() {
    let output = tpf_bin()
        .args(["echo", "hello"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("hello"));
}

#[test]
fn test_ls_runs() {
    let output = tpf_bin().arg("ls").output().expect("should run");
    assert!(output.status.success());
}

#[test]
fn test_pipe_strips_ansi() {
    let output = tpf_bin()
        .env("TPF_PIPE", "cat")
        .args(["echo", "-e", "\x1b[31mred\x1b[0m normal"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // ANSI codes should be stripped even though piped
    assert!(!stdout.contains("\x1b["));
    assert!(stdout.contains("red"));
    assert!(stdout.contains("normal"));
}

#[test]
fn test_passthrough_tty_inherits_stdio_and_tracks_metadata_only() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("tty.db");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .args([
            "--passthrough-tty",
            "sh",
            "-c",
            "printf 'out\\n'; printf 'err\\n' >&2",
        ])
        .output()
        .expect("should run passthrough tty command");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("out"));
    assert!(stderr.contains("err"));

    let conn = Connection::open(&db_path).expect("should open tracking db");
    let row = conn
        .query_row(
            "SELECT route, filter_type, input_tokens, output_tokens, saved_tokens FROM commands LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .expect("should read tracked row");

    assert_eq!(row.0, "command");
    assert_eq!(row.1, "passthrough:tty");
    assert_eq!(row.2, 0);
    assert_eq!(row.3, 0);
    assert_eq!(row.4, 0);
}

#[test]
fn test_passthrough_tty_rejects_tpf_pipe() {
    let output = tpf_bin()
        .env("TPF_PIPE", "cat")
        .args(["--passthrough-tty", "echo", "hello"])
        .output()
        .expect("should run");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--passthrough-tty cannot be combined with TPF_PIPE"));
}

#[test]
fn test_gain_empty_or_summary() {
    let output = tpf_bin().arg("gain").output().expect("should run");
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        panic!("gain failed.\nstdout: {}\nstderr: {}", stdout, stderr);
    }
}

#[test]
fn test_init_runs() {
    let output = tpf_bin().arg("init").output().expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tpf init"));
}

#[test]
fn test_uninstall_runs() {
    let output = tpf_bin().arg("uninstall").output().expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tpf uninstall"));
}
