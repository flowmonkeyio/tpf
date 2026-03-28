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
