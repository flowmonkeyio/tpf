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

fn tpf_bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_tpf")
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
    assert_eq!(stdout.trim(), format!("{} git status", tpf_bin_path()));
}

#[test]
fn test_rewrite_unsupported_proxied() {
    let output = tpf_bin()
        .args(["rewrite", "python", "x.py"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), format!("{} python x.py", tpf_bin_path()));
}

#[test]
fn test_rewrite_pipe_accepted() {
    let output = tpf_bin()
        .args(["rewrite", "git", "log", "|", "head"])
        .output()
        .expect("should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), format!("TPF_PIPE='head' {} git log", tpf_bin_path()));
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
    let output = tpf_bin()
        .arg("guide")
        .output()
        .expect("should run");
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
    use std::process::Stdio;
    use std::io::Write;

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
