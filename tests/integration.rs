use std::process::Command;

fn tpf_bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tpf"));
    // Use a temp DB so tests don't pollute user data
    cmd.env(
        "TPF_DB_PATH",
        std::env::temp_dir().join("tpf_integration_test.db"),
    );
    // Clear TPF_PIPE / TPF_RAW to prevent leakage from parent environment
    cmd.env_remove("TPF_PIPE");
    cmd.env_remove("TPF_RAW");
    cmd
}

#[cfg(unix)]
mod fallback_executables {
    use super::tpf_bin;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use tempfile::{tempdir, TempDir};

    fn fixture() -> (TempDir, Command) {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let tool = dir.path().join("installed tool");
        fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$PATH\" \"$#\" \"$1\"\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            &config,
            format!(
                "[fallback_executables]\nrg = '{0}'\n'python3.12' = '{0}'\n'./rg' = '{0}'\nrelative = './installed tool'\n",
                tool.display()
            ),
        )
        .unwrap();
        let mut cmd = tpf_bin();
        cmd.current_dir(dir.path())
            .env("TPF_HOME", dir.path())
            .env("TPF_CONFIG_PATH", config)
            .env("PATH", dir.path());
        (dir, cmd)
    }

    #[test]
    fn resolves_missing_tools_without_rewriting_arguments_or_path() {
        for args in [
            vec!["rg", "two words"],
            vec!["--raw", "python3.12", "two words"],
            vec!["--passthrough-tty", "rg", "two words"],
        ] {
            let (dir, mut cmd) = fixture();
            let output = cmd.args(args).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim_end(),
                format!("{}\n1\ntwo words", dir.path().display())
            );
        }
    }

    #[test]
    fn preserves_path_precedence_and_spawn_errors() {
        let (dir, mut cmd) = fixture();
        let rg = dir.path().join("rg");
        fs::write(&rg, "#!/bin/sh\nexit 17\n").unwrap();
        cmd.arg("rg");
        assert!(!cmd.output().unwrap().status.success());
        fs::set_permissions(&rg, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(cmd.output().unwrap().status.code(), Some(17));
        fs::write(&rg, "#!/nonexistent/interpreter\n").unwrap();
        assert!(!cmd.output().unwrap().status.success());
    }

    #[test]
    fn ignores_explicit_paths_relative_targets_and_unconfigured_names() {
        for name in ["./rg", "relative", "missing"] {
            let (_dir, mut cmd) = fixture();
            assert!(!cmd.arg(name).output().unwrap().status.success());
        }
    }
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
    assert!(stdout.contains("--raw"));
    assert!(stdout.contains("TPF_HOME"));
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
    let art_dir = tmp.path().join("artifacts");

    let mut child = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &art_dir)
        .env_remove("TPF_RAW")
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
fn test_read_past_eof_reports_offset_and_length_before_tracking() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("AGENTS.md");
    let db = tmp.path().join("read.db");
    let artifacts = tmp.path().join("artifacts");
    std::fs::write(&path, "line\n".repeat(151)).unwrap();

    for (flags, offset) in [(&["--raw"][..], "180"), (&[][..], "152")] {
        let output = tpf_bin()
            .env("TPF_DB_PATH", &db)
            .env("TPF_ARTIFACT_DIR", &artifacts)
            .args(flags)
            .arg("read")
            .arg(&path)
            .args(["--offset", offset, "--limit", "10", "--numbered"])
            .output()
            .unwrap();

        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty());
        let notice = String::from_utf8_lossy(&output.stderr);
        assert!(notice.contains("AGENTS.md"), "{notice}");
        assert!(notice.contains(&format!("--offset {offset}")), "{notice}");
        assert!(notice.contains("EOF (151 lines)"), "{notice}");
    }
    assert!(!db.exists());
    assert!(!artifacts.exists());
}

#[test]
fn test_read_past_eof_does_not_mask_missing_file() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tpf_bin()
        .args(["--raw", "read"])
        .arg(tmp.path().join("absent.md"))
        .args(["--offset", "180", "--numbered"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Failed to read file"));
}

#[test]
fn test_read_last_line_and_intentionally_empty_reads_succeed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("notes.md");
    let read = |args: &[&str]| {
        let output = tpf_bin()
            .env("TPF_DB_PATH", tmp.path().join("read.db"))
            .env("TPF_ARTIFACT_DIR", tmp.path().join("artifacts"))
            .args(["--raw", "read"])
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        output.stdout
    };

    std::fs::write(&path, "first\nlast").unwrap();
    assert_eq!(read(&["--offset", "2", "--limit", "10"]), b"last\n");
    assert!(read(&["--offset", "3", "--limit", "0"]).is_empty());
    std::fs::write(&path, "").unwrap();
    assert!(read(&[]).is_empty());
}

#[test]
fn test_read_tracks_read_metadata_and_numbers_lines() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("should create tempdir");
    let db_path = tmp.path().join("read.db");
    let art_dir = tmp.path().join("artifacts");
    let file_path = tmp.path().join("notes.md");
    std::fs::write(&file_path, "alpha\nbeta\n\ngamma\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_ARTIFACT_DIR", &art_dir)
        .env_remove("TPF_RAW")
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
        .env_remove("TPF_RAW")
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
        .env_remove("TPF_RAW")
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
        .env_remove("TPF_RAW")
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
        .env_remove("TPF_RAW")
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
        .env_remove("TPF_RAW")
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
        .env("HOME", tmp.path())
        .output()
        .expect("git init should run");
    assert!(init.status.success());

    std::fs::write(repo.join("notes.txt"), "hello\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("HOME", tmp.path())
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_CONFIG_PATH", &config_path)
        .env("TPF_RECIPES_DIR", tmp.path().join("empty_recipes"))
        .env_remove("TPF_RAW")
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
        .env("HOME", tmp.path())
        .output()
        .expect("git init should run");
    assert!(init.status.success());

    std::fs::write(repo.join("notes.txt"), "hello\n").expect("should write file");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("HOME", tmp.path())
        .env("TPF_DB_PATH", &db_path)
        .env("TPF_CONFIG_PATH", &config_path)
        .env_remove("TPF_RAW")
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
    let tmp = tempfile::tempdir().expect("tempdir");
    let output = tpf_bin()
        .env("TPF_HOME", tmp.path())
        .arg("init")
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tpf init"));
}

#[test]
fn test_uninstall_runs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let output = tpf_bin()
        .env("TPF_HOME", tmp.path())
        .arg("uninstall")
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tpf uninstall"));
}

// ---------------------------------------------------------------------------
// Issue 1: Sampled stdout emits detail handle + JSON autodetect + --raw guard
// ---------------------------------------------------------------------------

#[test]
fn test_exit_zero_summary_persists_artifact_and_detail_recovers_all_lines() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let script = tmp.path().join("emit151.sh");
    let lines: String = (1..=151)
        .map(|i| format!("echo \"line-{:03} payload alpha beta gamma delta\"", i))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&script, format!("#!/bin/sh\n{}\n", lines)).expect("write script");

    let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", script.to_str().expect("utf8")])
        .output()
        .expect("run tpf");
    assert!(out.status.success());

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("151 total lines"), "stdout: {}", stdout);
    let handle = extract_detail_handle(&stdout)
        .unwrap_or_else(|| panic!("expected detail handle on sampled stdout, got:\n{}", stdout));

    let detail = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_ARTIFACT_DIR")
        .args(["detail", &handle])
        .output()
        .expect("run tpf detail");
    assert!(detail.status.success());
    let detail_stdout = String::from_utf8_lossy(&detail.stdout);
    assert!(detail_stdout.contains("line-001 payload"));
    assert!(detail_stdout.contains("line-075 payload"));
    assert!(detail_stdout.contains("line-151 payload"));
    assert_eq!(detail_stdout.lines().count(), 151);

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let (ft, art_id): (String, String) = conn
        .query_row(
            "SELECT filter_type, artifact_id FROM commands LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("query tracked row");
    assert_eq!(ft, "generic:summary");
    assert_eq!(art_id, handle);
}

#[test]
fn test_large_pretty_json_with_error_keys_passes_through_valid() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let items: Vec<serde_json::Value> = (0..35)
        .map(|i| {
            serde_json::json!({
                "id": i,
                "error_count": 0,
                "warnings": [],
                "nested": { "status": "ok" }
            })
        })
        .collect();
    let payload = serde_json::to_string_pretty(&serde_json::json!({
        "errors": [],
        "items": items
    }))
    .expect("serialize json");
    assert!(payload.lines().count() > 150);
    let json_file = tmp.path().join("payload.json");
    std::fs::write(&json_file, &payload).expect("write json");

    let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args([
            "sh",
            "-c",
            &format!("cat '{}'", json_file.to_str().expect("utf8")),
        ])
        .output()
        .expect("run tpf");
    assert!(out.status.success());

    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout must stay valid JSON");
    assert_eq!(parsed["items"].as_array().expect("items array").len(), 35);

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let ft: String = conn
        .query_row("SELECT filter_type FROM commands LIMIT 1", [], |r| r.get(0))
        .expect("query filter_type");
    assert_eq!(ft, "passthrough:json");
}

#[test]
fn test_large_ndjson_passes_through_intact() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let ndjson: String = (0..50)
        .map(|i| format!("{{\"row\":{},\"error_count\":0,\"msg\":\"payload\"}}", i))
        .collect::<Vec<_>>()
        .join("\n");
    let ndjson_file = tmp.path().join("rows.jsonl");
    std::fs::write(&ndjson_file, format!("{}\n", ndjson)).expect("write ndjson");

    let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args([
            "sh",
            "-c",
            &format!("cat '{}'", ndjson_file.to_str().expect("utf8")),
        ])
        .output()
        .expect("run tpf");
    assert!(out.status.success());

    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 50);
    for line in lines {
        let _: serde_json::Value = serde_json::from_str(line).expect("valid ndjson row");
    }
}

#[test]
fn test_raw_flag_and_tpf_raw_env_bypass_filtering_and_preserve_child_raw_flag() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let script = tmp.path().join("emit100.sh");
    let lines: String = (1..=100)
        .map(|i| format!("echo \"raw-line-{:03} alpha beta gamma delta epsilon\"", i))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&script, format!("#!/bin/sh\n{}\n", lines)).expect("write script");

    // 1. `tpf --raw sh emit100.sh` emits all 100 lines with no truncation
    let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["--raw", "sh", script.to_str().expect("utf8")])
        .output()
        .expect("run tpf --raw");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.lines().count(), 100);
    assert!(extract_detail_handle(&stdout).is_none());

    // 2. `TPF_RAW=1` env var also bypasses sampling
    let out_env = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env("TPF_RAW", "1")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .args(["sh", script.to_str().expect("utf8")])
        .output()
        .expect("run TPF_RAW=1");
    assert!(out_env.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out_env.stdout).lines().count(),
        100
    );

    // 3. `tpf echo --raw` forwards `--raw` to child command untouched
    let child_raw = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args(["echo", "--raw"])
        .output()
        .expect("run tpf echo --raw");
    assert!(child_raw.status.success());
    assert_eq!(String::from_utf8_lossy(&child_raw.stdout).trim(), "--raw");

    // 4. `tpf rewrite git diff --raw` preserves `--raw` in rewritten command
    let rewrite_raw = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .args(["rewrite", "git", "diff", "--raw"])
        .output()
        .expect("run tpf rewrite git diff --raw");
    assert!(rewrite_raw.status.success());
    assert_eq!(
        String::from_utf8_lossy(&rewrite_raw.stdout).trim(),
        "tpf git diff --raw"
    );

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let ft: String = conn
        .query_row(
            "SELECT filter_type FROM commands ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("query filter_type");
    assert_eq!(ft, "passthrough:raw");
}

// ---------------------------------------------------------------------------
// Issue 2: Child stdin / heredocs forwarded across direct, exec, and TPF_PIPE
// ---------------------------------------------------------------------------

#[test]
fn test_stdin_forwarded_direct_exec_and_tpf_pipe() {
    use std::io::Write;
    use std::process::Stdio;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    // 1. Direct command (`tpf sh -c 'cat'`)
    let mut direct = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", "-c", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn direct");
    direct
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"{\"a\":1}\n")
        .expect("write stdin");
    let out = direct.wait_with_output().expect("wait direct");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "{\"a\":1}\n");

    // 2. `tpf exec 'cat | tr a-z A-Z'`
    let mut exec_child = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["exec", "cat | tr a-z A-Z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn exec");
    exec_child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"hello stdin\n")
        .expect("write stdin");
    let out = exec_child.wait_with_output().expect("wait exec");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "HELLO STDIN\n");

    // 3. `TPF_PIPE='tr a-z A-Z' tpf sh -c 'cat'`
    let mut pipe_child = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env("TPF_PIPE", "tr a-z A-Z")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args(["sh", "-c", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pipe");
    pipe_child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"piped stdin\n")
        .expect("write stdin");
    let out = pipe_child.wait_with_output().expect("wait pipe");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "PIPED STDIN\n");
}

// ---------------------------------------------------------------------------
// Issue 3: Capped full-file baseline accounting for `tpf read`
// ---------------------------------------------------------------------------

#[test]
fn test_read_first_slice_credits_full_file_and_second_slice_caps_baseline() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let file_path = tmp.path().join("excavate.py");
    let content = (1..=200)
        .map(|i| {
            format!(
                "def func_{}(): return {} # padding padding padding padding",
                i, i
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file_path, &content).expect("write file");
    let expected_full_tokens = content.len().div_ceil(4);

    let run_slice = |offset: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
            .env("TPF_CONFIG_DIR", &cfg_dir)
            .env("TPF_DATA_DIR", &data_dir)
            .env("TPF_LLM_TOOL", "gemini")
            .env_remove("TPF_DB_PATH")
            .env_remove("TPF_ARTIFACT_DIR")
            .env_remove("TPF_SESSION_ID")
            .env_remove("TPF_RAW")
            .args([
                "read",
                file_path.to_str().expect("utf8 path"),
                "--offset",
                offset,
                "--limit",
                "10",
            ])
            .output()
            .expect("run tpf read");
        assert!(out.status.success());
    };

    run_slice("1");
    run_slice("50");

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let mut stmt = conn
        .prepare(
            "SELECT input_tokens, output_tokens, saved_tokens, savings_pct, filter_type
             FROM commands ORDER BY id ASC",
        )
        .expect("prepare");
    let rows: Vec<(i64, i64, i64, f64, String)> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();

    assert_eq!(rows.len(), 2);
    // Slice 1 credits full-file baseline
    assert_eq!(rows[0].0 as usize, expected_full_tokens);
    assert!(rows[0].2 > 0);
    assert!(rows[0].3 > 85.0);
    assert_eq!(rows[0].4, "read:sliced");

    // Slice 2 on the same file in the same tool window caps baseline at slice size
    assert_eq!(rows[1].0, rows[1].1);
    assert_eq!(rows[1].2, 0);
    assert_eq!(rows[1].4, "read:sliced-repeat");

    // `tpf gain --tool gemini --format json` reports positive read savings
    let gain_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .args(["gain", "--tool", "gemini", "--format", "json"])
        .output()
        .expect("run tpf gain");
    assert!(gain_out.status.success());
    let gain_json: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&gain_out.stdout)).expect("parse gain json");
    assert!(gain_json["total_saved_tokens"].as_u64().expect("saved") > 0);
}

#[test]
fn test_read_canonical_path_dedup_preserves_raw_read_path_column() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let file_path = tmp.path().join("verify.py");
    let content = (1..=100)
        .map(|i| format!("x_{} = {}", i, i))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file_path, &content).expect("write file");

    // Read 1 via relative `./verify.py`
    let out1 = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(tmp.path())
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env("TPF_SESSION_ID", "canon-session")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args(["read", "./verify.py", "--offset", "1", "--limit", "5"])
        .output()
        .expect("read relative");
    assert!(out1.status.success());

    // Read 2 via canonical absolute path
    let canon = std::fs::canonicalize(&file_path).expect("canonicalize");
    let out2 = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(tmp.path())
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env("TPF_SESSION_ID", "canon-session")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args([
            "read",
            canon.to_str().expect("utf8"),
            "--offset",
            "20",
            "--limit",
            "5",
        ])
        .output()
        .expect("read canonical");
    assert!(out2.status.success());

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let mut stmt = conn
        .prepare("SELECT read_path, saved_tokens, filter_type FROM commands ORDER BY id ASC")
        .expect("prepare");
    let rows: Vec<(String, i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "./verify.py");
    assert!(rows[0].1 > 0);
    assert_eq!(rows[0].2, "read:sliced");
    assert_eq!(rows[1].1, 0);
    assert_eq!(rows[1].2, "read:sliced-repeat");
}

#[test]
fn test_read_full_file_numbered_logs_zero_saved_tokens() {
    use rusqlite::Connection;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    let file_path = tmp.path().join("short.py");
    std::fs::write(&file_path, "a = 1\nb = 2\nc = 3\n").expect("write file");

    let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args(["read", file_path.to_str().expect("utf8"), "--numbered"])
        .output()
        .expect("read full numbered");
    assert!(out.status.success());

    let conn = Connection::open(data_dir.join("tracking.db")).expect("open db");
    let (inp, out_tok, sav): (i64, i64, i64) = conn
        .query_row(
            "SELECT input_tokens, output_tokens, saved_tokens FROM commands LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("query");
    assert_eq!(inp, out_tok);
    assert_eq!(sav, 0);
}

// ---------------------------------------------------------------------------
// Issue 4: TPF_CONFIG_DIR / TPF_DATA_DIR / TPF_HOME decouple from $HOME
// ---------------------------------------------------------------------------

#[test]
fn test_tpf_config_and_data_dirs_isolate_from_home() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let fake_home = tmp.path().join("sandbox_home");
    let cfg_dir = tmp.path().join("tpf_cfg");
    let data_dir = tmp.path().join("tpf_data");
    let recipes_dir = cfg_dir.join("recipes");
    let repo_dir = tmp.path().join("repo");

    std::fs::create_dir_all(&fake_home).expect("create fake_home");
    std::fs::create_dir_all(&recipes_dir).expect("create recipes_dir");
    std::fs::create_dir_all(&data_dir).expect("create data_dir");
    std::fs::create_dir_all(&repo_dir).expect("create repo_dir");

    std::fs::write(cfg_dir.join("config.toml"), "[tracking]\nenabled = true\n")
        .expect("write config.toml");

    std::fs::write(
        recipes_dir.join("custom.toml"),
        r#"schema_version = 1

[[recipes]]
name = "custom-echo-rewrite"
match_command = "^sh -c echo hello-from-recipe"

[recipes.filter]
replace = [{ pattern = "hello-from-recipe", replacement = "recipe-applied" }]
"#,
    )
    .expect("write recipe");

    // Recipe loaded from TPF_CONFIG_DIR/recipes applies cleanly
    let recipe_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("HOME", &fake_home)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_HOME")
        .env_remove("TPF_CONFIG_PATH")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RECIPES_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", "-c", "echo hello-from-recipe"])
        .output()
        .expect("run custom recipe");
    assert!(recipe_out.status.success());
    assert!(
        String::from_utf8_lossy(&recipe_out.stdout).contains("recipe-applied"),
        "stdout: {}",
        String::from_utf8_lossy(&recipe_out.stdout)
    );

    // Initialize local git repo and verify `tpf git status` succeeds with isolated HOME
    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repo_dir)
        .env("HOME", &fake_home)
        .output()
        .expect("git init");
    assert!(init.status.success());

    let git_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", &fake_home)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env_remove("TPF_HOME")
        .env_remove("TPF_CONFIG_PATH")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["git", "status"])
        .output()
        .expect("tpf git status");
    assert!(
        git_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&git_out.stderr)
    );
    assert!(data_dir.join("tracking.db").exists());
    assert!(!fake_home.join(".local/share/tpf").exists());
    assert!(!fake_home.join(".config/tpf").exists());
}

#[test]
fn test_tpf_home_leaves_child_home_untouched() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let real_home = tmp.path().join("real_home");
    let tpf_home = tmp.path().join("tpf_home");
    std::fs::create_dir_all(&real_home).expect("create real_home");
    std::fs::create_dir_all(&tpf_home).expect("create tpf_home");

    let output = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("HOME", &real_home)
        .env("TPF_HOME", &tpf_home)
        .env_remove("TPF_CONFIG_DIR")
        .env_remove("TPF_DATA_DIR")
        .env_remove("TPF_CONFIG_PATH")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", "-c", "echo $HOME"])
        .output()
        .expect("tpf sh -c echo $HOME");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), real_home.to_string_lossy());
    assert!(tpf_home.join(".local/share/tpf/tracking.db").exists());
    assert!(!real_home.join(".local/share/tpf").exists());
}

// ---------------------------------------------------------------------------
// Issue 5: Sandboxed read-only TPF store silences learn warning & keeps detail/tee working
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn test_readonly_tpf_store_silences_learn_warning_and_falls_back_for_detail_and_tee() {
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    struct PermReset(Vec<(std::path::PathBuf, u32)>);
    impl Drop for PermReset {
        fn drop(&mut self) {
            for (path, mode) in self.0.iter().rev() {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode));
            }
        }
    }

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let ro_data = tmp.path().join("readonly_data");
    let sandbox_tmp = tmp.path().join("sandbox_tmp");
    let repo_dir = tmp.path().join("repo");

    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&sandbox_tmp).expect("sandbox_tmp");
    std::fs::create_dir_all(&repo_dir).expect("repo");
    std::fs::write(
        cfg_dir.join("config.toml"),
        "[tracking]\nenabled = true\n\n[learn]\nenabled = true\n",
    )
    .expect("write config");
    std::fs::write(repo_dir.join(".tpf-quarantine-domain"), "fab-isolated\n")
        .expect("write quarantine marker");
    std::fs::write(repo_dir.join("README.md"), "line 1\nline 2\nline 3\n").expect("write readme");

    // Pre-create subdirectories so `create_dir_all` succeeds on existing dirs while file writes
    // fail with PermissionDenied (matching macOS Seatbelt workspace-write behavior).
    let precreated = [
        ro_data.clone(),
        ro_data.join("learn"),
        ro_data.join("learn/git_status"),
        ro_data.join("tee"),
        ro_data.join("artifacts"),
        ro_data.join("artifacts/meta"),
        ro_data.join("artifacts/content"),
        ro_data.join("artifacts/sessions"),
    ];
    for dir in &precreated {
        std::fs::create_dir_all(dir).expect("precreate dir");
    }

    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .output()
        .expect("git init");
    assert!(init.status.success());

    let mut reset = Vec::new();
    for dir in precreated.iter().rev() {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod readonly");
        reset.push((dir.clone(), 0o755));
    }
    let _guard = PermReset(reset);

    // 1. Default `tpf git status` emits zero `tpf: learn warning` on stderr
    let git_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_LEARN_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["git", "status", "--short"])
        .output()
        .expect("tpf git status");
    assert!(git_out.status.success());
    let git_stderr = String::from_utf8_lossy(&git_out.stderr);
    assert!(
        !git_stderr.contains("learn warning"),
        "unexpected learn warning on stderr: {git_stderr}"
    );

    // 2. `-v` (`--verbose`) still surfaces the learn warning for explicit diagnostics
    let verbose_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_LEARN_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["-v", "git", "status", "--short"])
        .output()
        .expect("tpf -v git status");
    assert!(verbose_out.status.success());
    assert!(
        String::from_utf8_lossy(&verbose_out.stderr).contains("tpf: learn warning:"),
        "expected verbose learn warning, got: {}",
        String::from_utf8_lossy(&verbose_out.stderr)
    );

    // 3. `tpf read` succeeds cleanly without crashing or emitting learn warnings
    let read_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_LEARN_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["read", "README.md", "--offset", "1", "--limit", "2"])
        .output()
        .expect("tpf read");
    assert!(
        read_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    assert!(String::from_utf8_lossy(&read_out.stderr).is_empty());
    assert!(String::from_utf8_lossy(&read_out.stdout).contains("line 1"));

    // 4. Sampled command output falls back to domain-isolated temp artifact store and recovers via `tpf detail`
    let emit_script = sandbox_tmp.join("emit140.sh");
    let lines: String = (1..=140)
        .map(|i| format!("echo \"sandbox-line-{:03} alpha beta gamma delta\"", i))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&emit_script, format!("#!/bin/sh\n{}\n", lines)).expect("write emit140");

    let sampled = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_LEARN_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", emit_script.to_str().expect("utf8")])
        .output()
        .expect("run sampled");
    assert!(sampled.status.success());
    assert!(String::from_utf8_lossy(&sampled.stderr).is_empty());
    let sampled_stdout = String::from_utf8_lossy(&sampled.stdout);
    let handle = extract_detail_handle(&sampled_stdout).unwrap_or_else(|| {
        panic!("expected fallback detail handle, got:\n{sampled_stdout}");
    });

    let detail = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_ARTIFACT_DIR")
        .args(["detail", &handle])
        .output()
        .expect("tpf detail");
    assert!(detail.status.success());
    let detail_stdout = String::from_utf8_lossy(&detail.stdout);
    assert!(detail_stdout.contains("sandbox-line-001"));
    assert!(detail_stdout.contains("sandbox-line-140"));

    // 5. Failing command tee output also falls back to domain-isolated temp tee directory
    let fail_script = sandbox_tmp.join("fail_big.sh");
    std::fs::write(
        &fail_script,
        format!(
            "#!/bin/sh\n{}\nexit 2\n",
            "echo 'failure-payload-line-0123456789abcdef'\n".repeat(30)
        ),
    )
    .expect("write fail_big");

    let failed = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("HOME", tmp.path())
        .env("TMPDIR", &sandbox_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_LEARN_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_TEE")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", fail_script.to_str().expect("utf8")])
        .output()
        .expect("run failing command");
    assert_eq!(failed.status.code(), Some(2));
    let failed_stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        !failed_stderr.contains("learn warning"),
        "unexpected learn warning on failing stderr: {failed_stderr}"
    );
    assert!(
        failed_stderr.contains("[full output:")
            && failed_stderr.contains("/fab-isolated-")
            && failed_stderr.contains("/tee/"),
        "expected domain-isolated fallback tee hint on stderr, got: {failed_stderr}"
    );
}

// ---------------------------------------------------------------------------
// Issue 6: Large (>64 KiB and >5 MiB) TPF_PIPE JSON reads without truncation
// ---------------------------------------------------------------------------

#[test]
fn test_tpf_pipe_large_json_and_node_async_stdout_not_truncated() {
    use tempfile::tempdir;

    let has_jq = Command::new("jq")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_jq {
        return;
    }

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    // 1. Reproduce >64 KiB Node.js `process.stdout.write(...) + process.exit(0)` truncation
    //    (matching `hoplon query see --format json` piped into `TPF_PIPE='jq ...'`).
    let node_bin = ["/usr/local/bin/node", "/opt/homebrew/bin/node", "node"]
        .into_iter()
        .find(|candidate| {
            Command::new(candidate)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        });

    if let Some(node) = node_bin {
        let js_script = tmp.path().join("emit_hoplon_json.js");
        std::fs::write(
            &js_script,
            r##"
const payload = {
  ok: true,
  data: {
    data: {
      results: [
        {
          path: "docs/system/REVISED_PLAN.md",
          content: "# Header\n" + "x".repeat(180000) + "\n## P2d object recognition and assembly matching\n#### P2d qualification checks\n"
        }
      ]
    }
  }
};
console.error("incidental warning on stderr that must not corrupt jq stdin");
process.stdout.write(JSON.stringify(payload, null, 2) + "\n");
process.exit(0);
"##,
        )
        .expect("write js");

        let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
            .env("TPF_CONFIG_DIR", &cfg_dir)
            .env("TPF_DATA_DIR", &data_dir)
            .env(
                "TPF_PIPE",
                r##"jq -r ".data.data.results[0].content" | grep -n "^#""##,
            )
            .env_remove("TPF_DB_PATH")
            .env_remove("TPF_RAW")
            .args([node, js_script.to_str().expect("utf8")])
            .output()
            .expect("run node -> TPF_PIPE jq");

        assert!(
            out.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("P2d object recognition and assembly matching"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("P2d qualification checks"),
            "stdout: {stdout}"
        );
        assert!(
            !stdout.contains("parse error"),
            "jq hit parse error: {stdout}"
        );
    }

    // 2. Multi-megabyte (>5.5 MiB) JSON payload must not be pre-truncated at 5 MiB before `TPF_PIPE`
    let large_json = tmp.path().join("over_5mb.json");
    let big_body = "a".repeat(5_800_000);
    std::fs::write(
        &large_json,
        format!(
            "{{\"padding\":\"{}\",\"tail_marker\":\"intact-past-5mb\"}}\n",
            big_body
        ),
    )
    .expect("write >5MB json");

    let over5 = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &data_dir)
        .env("TPF_PIPE", "jq -r .tail_marker")
        .env_remove("TPF_DB_PATH")
        .env_remove("TPF_RAW")
        .args([
            "sh",
            "-c",
            &format!(
                "echo 'stderr notice' >&2; cat '{}'",
                large_json.to_str().expect("utf8")
            ),
        ])
        .output()
        .expect("run >5MB TPF_PIPE jq");

    assert!(
        over5.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&over5.stdout),
        String::from_utf8_lossy(&over5.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&over5.stdout).trim(),
        "intact-past-5mb"
    );
}

#[cfg(unix)]
#[test]
fn test_adversarial_partial_readonly_primary_and_symlink_sandbox_rejection() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tempfile::tempdir;

    struct PermReset(Vec<(std::path::PathBuf, u32)>);
    impl Drop for PermReset {
        fn drop(&mut self) {
            for (path, mode) in self.0.iter().rev() {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode));
            }
        }
    }

    let tmp = tempdir().expect("tempdir");
    let my_uid = std::fs::metadata(tmp.path()).expect("uid").uid();
    let cfg_dir = tmp.path().join("cfg");
    let ro_data = tmp.path().join("partial_ro_data");
    let clean_tmp = tmp.path().join("clean_tmp");
    let poisoned_tmp = tmp.path().join("poisoned_tmp");
    let decoy_target = tmp.path().join("decoy_target");
    let repo_dir = tmp.path().join("repo");

    for d in [
        &cfg_dir,
        &clean_tmp,
        &poisoned_tmp,
        &decoy_target,
        &repo_dir,
    ] {
        std::fs::create_dir_all(d).expect("create dir");
    }
    std::fs::write(cfg_dir.join("config.toml"), "[tracking]\nenabled = false\n")
        .expect("write config");

    // Partial primary store: meta/ and content/ exist with a pre-existing artifact, but sessions/ is missing.
    let meta_dir = ro_data.join("artifacts/meta");
    let content_dir = ro_data.join("artifacts/content");
    std::fs::create_dir_all(&meta_dir).expect("meta");
    std::fs::create_dir_all(&content_dir).expect("content");
    std::fs::write(
        content_dir.join("art_preexisting.txt"),
        "primary-recovered-line\n",
    )
    .expect("write content");
    std::fs::write(
        meta_dir.join("art_preexisting.json"),
        r#"{
  "handle": "art_preexisting",
  "kind": "command",
  "created_at": "2026-12-30T00:00:00Z",
  "source_cmd": "git log",
  "filter_type": "generic:summary",
  "exit_code": 0,
  "session_id": null,
  "parent_handle": null,
  "read_path": null,
  "read_offset": null,
  "read_limit": null,
  "read_mode": null,
  "content_hash": "0123456789abcdef",
  "original_bytes": 23,
  "stored_bytes": 23,
  "truncated": false,
  "content_file": "art_preexisting.txt"
}"#,
    )
    .expect("write meta");

    let locked = [
        content_dir,
        meta_dir,
        ro_data.join("artifacts"),
        ro_data.clone(),
    ];
    let mut reset = Vec::new();
    for dir in &locked {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).expect("chmod 0555");
        reset.push((dir.clone(), 0o755));
    }
    let _guard = PermReset(reset);

    // 1. Pre-existing primary artifact remains readable even though `artifacts/sessions` could not be created.
    let detail_old = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("TMPDIR", &clean_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_ARTIFACT_DIR")
        .args(["detail", "art_preexisting"])
        .output()
        .expect("detail preexisting");
    assert!(
        detail_old.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&detail_old.stderr)
    );
    assert!(String::from_utf8_lossy(&detail_old.stdout).contains("primary-recovered-line"));

    // 2. Poisoned symlink at `$TMPDIR/tpf-sandbox-<uid>` is rejected: zero files written into `decoy_target`.
    let symlink_root = poisoned_tmp.join(format!("tpf-sandbox-{my_uid}"));
    std::os::unix::fs::symlink(&decoy_target, &symlink_root).expect("create symlink");

    let emit_script = tmp.path().join("emit130.sh");
    let lines: String = (1..=130)
        .map(|i| format!("echo \"poison-test-{:03} alpha beta gamma delta\"", i))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&emit_script, format!("#!/bin/sh\n{}\n", lines)).expect("write emit130");

    let poisoned_run = Command::new(env!("CARGO_BIN_EXE_tpf"))
        .current_dir(&repo_dir)
        .env("TMPDIR", &poisoned_tmp)
        .env("TPF_CONFIG_DIR", &cfg_dir)
        .env("TPF_DATA_DIR", &ro_data)
        .env_remove("TPF_ARTIFACT_DIR")
        .env_remove("TPF_TEE_DIR")
        .env_remove("TPF_PIPE")
        .env_remove("TPF_RAW")
        .args(["sh", emit_script.to_str().expect("utf8")])
        .output()
        .expect("run with poisoned TMPDIR");
    assert!(poisoned_run.status.success());
    assert_eq!(
        std::fs::read_dir(&decoy_target)
            .expect("read decoy")
            .count(),
        0,
        "symlinked sandbox root must never receive writes"
    );
}

#[test]
fn test_adversarial_ansi_json_and_node_tpf_pipe_stage_not_truncated() {
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg");
    std::fs::create_dir_all(&data_dir).expect("data");

    // 1. ANSI-wrapped JSON on stdout + stderr noise must still parse cleanly in `TPF_PIPE='jq ...'`.
    let has_jq = Command::new("jq")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_jq {
        let ansi_out = Command::new(env!("CARGO_BIN_EXE_tpf"))
            .env("TPF_CONFIG_DIR", &cfg_dir)
            .env("TPF_DATA_DIR", &data_dir)
            .env("TPF_PIPE", "jq -r .status")
            .env_remove("TPF_DB_PATH")
            .env_remove("TPF_RAW")
            .args([
                "sh",
                "-c",
                "printf 'warn on stderr\\n' >&2; printf '\\033[32m{\"status\":\"clean-ansi-json\"}\\033[0m\\n'",
            ])
            .output()
            .expect("run ansi json -> jq");
        assert!(
            ansi_out.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&ansi_out.stdout),
            String::from_utf8_lossy(&ansi_out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&ansi_out.stdout).trim(),
            "clean-ansi-json"
        );
    }

    // 2. Node.js inside `TPF_PIPE` emitting >64 KiB JSON + `process.exit(0)` must not truncate.
    let node_bin = ["/usr/local/bin/node", "/opt/homebrew/bin/node", "node"]
        .into_iter()
        .find(|candidate| {
            Command::new(candidate)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        });
    if let Some(node) = node_bin {
        let pipe_js = tmp.path().join("pipe_emit_big.js");
        std::fs::write(
            &pipe_js,
            r##"
let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (c) => { buf += c; });
process.stdin.on("end", () => {
  const out = JSON.stringify({ echo: buf.trim(), pad: "z".repeat(140000), end: "tail-ok" });
  process.stdout.write(out + "\n");
  process.exit(0);
});
"##,
        )
        .expect("write pipe_js");

        let pipe_cmd = format!("'{}' '{}'", node, pipe_js.to_str().expect("utf8"));
        let out = Command::new(env!("CARGO_BIN_EXE_tpf"))
            .env("TPF_CONFIG_DIR", &cfg_dir)
            .env("TPF_DATA_DIR", &data_dir)
            .env("TPF_PIPE", &pipe_cmd)
            .env_remove("TPF_DB_PATH")
            .env_remove("TPF_RAW")
            .args(["echo", "hello-pipe"])
            .output()
            .expect("run node inside TPF_PIPE");
        assert!(out.status.success());
        let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .expect("TPF_PIPE Node >64 KiB JSON output must remain valid");
        assert_eq!(parsed["echo"], "hello-pipe");
        assert_eq!(parsed["end"], "tail-ok");
    }
}
