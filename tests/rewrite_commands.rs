//! Comprehensive test suite for `rewrite_command` covering every command pattern
//! an LLM coding assistant might run. Table-driven: each entry is (input, expected).
//!
//! TPF rewrites ALL non-ignored commands (supported AND unsupported). Only ignored
//! commands (echo, cat, cd, etc.) and excluded commands return None.

use std::process::Command;

fn tpf_bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tpf"));
    cmd.env(
        "TPF_DB_PATH",
        std::env::temp_dir().join("tpf_rewrite_test.db"),
    );
    cmd.env_remove("TPF_PIPE");
    cmd
}

fn tpf_bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_tpf")
}

/// Run `tpf rewrite <cmd>` and return Some(stdout) on success, None on exit 1.
/// Output is normalized: the full binary path is replaced with bare "tpf" so
/// test assertions stay readable and don't depend on the build directory.
fn rewrite(cmd: &str) -> Option<String> {
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let mut args = vec!["rewrite"];
    args.extend(words);
    let output = tpf_bin().args(&args).output().expect("tpf should run");
    if output.status.success() {
        let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Some(raw.replace(tpf_bin_path(), "tpf"))
    } else {
        None
    }
}

/// Compute expected TPF_PIPE rewrite for a piped command.
/// Splits on first unquoted `|`, produces `TPF_PIPE='<rest>' tpf <first>`.
fn pipe_expected(cmd: &str) -> String {
    // Quote-aware split on first unquoted |
    let mut in_sq = false;
    let mut in_dq = false;
    let bytes = cmd.as_bytes();
    let mut split_pos = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\'' && !in_dq {
            in_sq = !in_sq;
        } else if c == b'"' && !in_sq {
            in_dq = !in_dq;
        } else if !in_sq && !in_dq && c == b'|' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                i += 2;
                continue;
            }
            split_pos = Some(i);
            break;
        }
        i += 1;
    }

    let (first, rest) = match split_pos {
        Some(pos) => (cmd[..pos].trim(), cmd[pos + 1..].trim()),
        None => panic!("pipe_expected called on non-piped cmd: {:?}", cmd),
    };

    let quoted_rest = rest.replace('\'', "'\\''");
    format!("TPF_PIPE='{}' tpf {}", quoted_rest, first)
}

/// Assert a batch of (input, expected_output) pairs.
fn assert_rewrites(cases: &[(&str, Option<&str>)]) {
    let mut failures = Vec::new();
    for (input, expected) in cases {
        let actual = rewrite(input);
        let expected_owned = expected.map(|s| s.to_string());
        if actual != expected_owned {
            failures.push(format!(
                "  input:    {:?}\n  expected: {:?}\n  actual:   {:?}",
                input, expected_owned, actual
            ));
        }
    }
    if !failures.is_empty() {
        panic!(
            "\n{} rewrite assertion(s) failed:\n\n{}\n",
            failures.len(),
            failures.join("\n\n")
        );
    }
}

/// Assert that piped commands are rewritten to `TPF_PIPE='<rest>' tpf <first>`.
fn assert_pipe_rewrites(cases: &[&str]) {
    let mut failures = Vec::new();
    for input in cases {
        let actual = rewrite(input);
        let expected = Some(pipe_expected(input));
        if actual != expected {
            failures.push(format!(
                "  input:    {:?}\n  expected: {:?}\n  actual:   {:?}",
                input, expected, actual
            ));
        }
    }
    if !failures.is_empty() {
        panic!(
            "\n{} pipe rewrite assertion(s) failed:\n\n{}\n",
            failures.len(),
            failures.join("\n\n")
        );
    }
}

// ============================================================================
// 1. Simple supported commands (git, cargo, ls, find, tree)
// ============================================================================

#[test]
fn test_git_commands() {
    assert_rewrites(&[
        ("git status", Some("tpf git status")),
        ("git log", Some("tpf git log")),
        ("git log --oneline -20", Some("tpf git log --oneline -20")),
        (
            "git log --oneline --graph --all",
            Some("tpf git log --oneline --graph --all"),
        ),
        ("git diff", Some("tpf git diff")),
        ("git diff HEAD~3", Some("tpf git diff HEAD~3")),
        ("git diff --staged", Some("tpf git diff --staged")),
        ("git diff --cached", Some("tpf git diff --cached")),
        (
            "git diff main..feature-branch",
            Some("tpf git diff main..feature-branch"),
        ),
        (
            "git diff HEAD -- src/main.rs",
            Some("tpf git diff HEAD -- src/main.rs"),
        ),
        ("git show HEAD", Some("tpf git show HEAD")),
        ("git show abc1234", Some("tpf git show abc1234")),
        (
            "git show HEAD:src/main.rs",
            Some("tpf git show HEAD:src/main.rs"),
        ),
        ("git branch", Some("tpf git branch")),
        ("git branch -a", Some("tpf git branch -a")),
        ("git branch -vv", Some("tpf git branch -vv")),
        ("git stash list", Some("tpf git stash list")),
        ("git stash show -p", Some("tpf git stash show -p")),
        ("git remote -v", Some("tpf git remote -v")),
        ("git add -n .", Some("tpf git add -n .")),
        ("git commit --dry-run", Some("tpf git commit --dry-run")),
        ("git push --dry-run", Some("tpf git push --dry-run")),
        ("git pull", Some("tpf git pull")),
        ("git fetch --all", Some("tpf git fetch --all")),
        (
            "git merge --no-commit feature",
            Some("tpf git merge --no-commit feature"),
        ),
        ("git rebase main", Some("tpf git rebase main")),
        ("git tag -l", Some("tpf git tag -l")),
        (
            "git cherry-pick abc1234",
            Some("tpf git cherry-pick abc1234"),
        ),
    ]);
}

#[test]
fn test_cargo_commands() {
    assert_rewrites(&[
        ("cargo build", Some("tpf cargo build")),
        ("cargo build --release", Some("tpf cargo build --release")),
        ("cargo test", Some("tpf cargo test")),
        (
            "cargo test -- --nocapture",
            Some("tpf cargo test -- --nocapture"),
        ),
        ("cargo test test_name", Some("tpf cargo test test_name")),
        ("cargo test --lib", Some("tpf cargo test --lib")),
        ("cargo clippy", Some("tpf cargo clippy")),
        (
            "cargo clippy --all-targets",
            Some("tpf cargo clippy --all-targets"),
        ),
        ("cargo check", Some("tpf cargo check")),
        ("cargo bench", Some("tpf cargo bench")),
        ("cargo run", Some("tpf cargo run")),
        ("cargo run -- --help", Some("tpf cargo run -- --help")),
        ("cargo doc --open", Some("tpf cargo doc --open")),
    ]);
}

#[test]
fn test_ls_eza_exa_commands() {
    assert_rewrites(&[
        ("ls", Some("tpf ls")),
        ("ls -la", Some("tpf ls -la")),
        ("ls -la src/", Some("tpf ls -la src/")),
        ("ls -lah /tmp", Some("tpf ls -lah /tmp")),
        ("ls -R src/", Some("tpf ls -R src/")),
        ("eza -la", Some("tpf eza -la")),
        ("eza --tree --level=2", Some("tpf eza --tree --level=2")),
        ("exa -la", Some("tpf exa -la")),
    ]);
}

#[test]
fn test_find_commands() {
    assert_rewrites(&[
        ("find . -name '*.rs'", Some("tpf find . -name '*.rs'")),
        (
            "find . -type f -name '*.toml'",
            Some("tpf find . -type f -name '*.toml'"),
        ),
        (
            "find /usr/local -name 'lib*'",
            Some("tpf find /usr/local -name 'lib*'"),
        ),
        ("find . -mtime -7", Some("tpf find . -mtime -7")),
    ]);
}

#[test]
fn test_tree_commands() {
    assert_rewrites(&[
        ("tree", Some("tpf tree")),
        ("tree -L 2", Some("tpf tree -L 2")),
        ("tree -L 3 src/", Some("tpf tree -L 3 src/")),
    ]);
}

// ============================================================================
// 2. Unsupported commands — still rewritten (passthrough + tracked)
// ============================================================================

#[test]
fn test_unsupported_commands_still_rewritten() {
    assert_rewrites(&[
        ("docker ps", Some("tpf docker ps")),
        ("docker images", Some("tpf docker images")),
        ("docker compose up -d", Some("tpf docker compose up -d")),
        ("npm install", Some("tpf npm install")),
        ("npm test", Some("tpf npm test")),
        ("npm run build", Some("tpf npm run build")),
        ("npm list --depth=0", Some("tpf npm list --depth=0")),
        ("python -m pytest", Some("tpf python -m pytest")),
        ("python3 manage.py test", Some("tpf python3 manage.py test")),
        ("pip list", Some("tpf pip list")),
        ("go test ./...", Some("tpf go test ./...")),
        ("go build", Some("tpf go build")),
        ("kubectl get pods", Some("tpf kubectl get pods")),
        (
            "kubectl describe pod mypod",
            Some("tpf kubectl describe pod mypod"),
        ),
        ("terraform plan", Some("tpf terraform plan")),
        ("make", Some("tpf make")),
        ("make clean", Some("tpf make clean")),
        ("rustc --version", Some("tpf rustc --version")),
        ("node --version", Some("tpf node --version")),
        ("whoami", Some("tpf whoami")),
        ("hostname", Some("tpf hostname")),
        ("uname -a", Some("tpf uname -a")),
        ("df -h", Some("tpf df -h")),
        ("du -sh .", Some("tpf du -sh .")),
        ("wc -l file.txt", Some("tpf wc -l file.txt")),
        ("ps aux", Some("tpf ps aux")),
        ("lsof -i :8080", Some("tpf lsof -i :8080")),
        ("ssh host git status", Some("tpf ssh host git status")),
        ("ssh user@host git log", Some("tpf ssh user@host git log")),
        // Git/cargo subcommands not in Phase 1 registry — still rewritten
        (
            "git clone https://example.com",
            Some("tpf git clone https://example.com"),
        ),
        ("git init", Some("tpf git init")),
        ("git blame src/main.rs", Some("tpf git blame src/main.rs")),
        ("git config user.name", Some("tpf git config user.name")),
        ("cargo fmt", Some("tpf cargo fmt")),
        ("cargo add serde", Some("tpf cargo add serde")),
        ("cargo install ripgrep", Some("tpf cargo install ripgrep")),
        ("cargo update", Some("tpf cargo update")),
        ("cargo clean", Some("tpf cargo clean")),
        // Full path commands
        ("/usr/bin/git status", Some("tpf /usr/bin/git status")),
        ("./scripts/build.sh", Some("tpf ./scripts/build.sh")),
    ]);
}

// ============================================================================
// 3. Ignored commands — never rewritten
// ============================================================================

#[test]
fn test_ignored_commands() {
    assert_rewrites(&[
        ("cat src/main.rs", None),
        ("cat -n file.txt", None),
        ("head -20 file.txt", None),
        ("head -n 50 output.log", None),
        ("tail -f server.log", None),
        ("tail -100 build.log", None),
        ("echo hello", None),
        ("echo 'test string'", None),
        ("printf '%s\\n' hello", None),
        ("cd /tmp", None),
        ("cd ..", None),
        ("export FOO=bar", None),
        ("source ~/.bashrc", None),
        ("mkdir -p src/new_dir", None),
        ("rm -rf target/", None),
        ("rm file.txt", None),
        ("mv old.rs new.rs", None),
        ("cp file.rs backup.rs", None),
        ("cp -r src/ backup/", None),
        ("chmod +x script.sh", None),
        ("chmod 755 deploy.sh", None),
        ("touch new_file.rs", None),
        ("which rustc", None),
        ("which python3", None),
        ("pwd", None),
        ("true", None),
        ("false", None),
        ("test -f file.txt", None),
        ("test -d src/", None),
        ("set -e", None),
        ("unset FOO", None),
        ("read -p 'Enter:' input", None),
    ]);
}

// ============================================================================
// 4. Piped commands — wrap entire pipeline via `tpf exec '<cmd>'`
// ============================================================================

#[test]
fn test_pipe_with_grep() {
    assert_pipe_rewrites(&[
        "git status | grep modified",
        "git branch -a | grep feature",
        "git log --oneline | grep fix",
        "git diff --name-only | grep '.rs'",
        "cargo test | grep FAILED",
        "cargo clippy | grep warning",
        "ls -la | grep '.rs'",
        "find . -name '*.rs' | grep test",
    ]);
}

#[test]
fn test_pipe_with_head_tail() {
    assert_pipe_rewrites(&[
        "git log --oneline | head -20",
        "git log --oneline | head",
        "git log --all --oneline | tail -10",
        "find . -name '*.rs' | head -50",
        "cargo test | tail -5",
        "ls -la | tail -n +2",
    ]);
}

#[test]
fn test_pipe_with_wc() {
    assert_pipe_rewrites(&[
        "git log --oneline | wc -l",
        "find . -name '*.rs' | wc -l",
        "git diff --name-only | wc -l",
        "ls src/ | wc -l",
    ]);
}

#[test]
fn test_pipe_with_sort_uniq() {
    assert_pipe_rewrites(&[
        "git log --format='%an' | sort",
        "git log --format='%an' | sort -u",
        "find . -name '*.rs' | sort",
    ]);
}

#[test]
fn test_pipe_with_awk_sed() {
    assert_pipe_rewrites(&[
        "git log --oneline | awk '{print $1}'",
        "ls -la | awk '{print $5, $9}'",
    ]);
}

#[test]
fn test_multi_pipe_chains() {
    assert_pipe_rewrites(&[
        "git log --oneline | grep fix | head -5",
        "git log --format='%an' | sort | uniq -c | sort -rn",
        "git log --format='%an' | sort | uniq -c | sort -rn | head -10",
        "find . -name '*.rs' | xargs grep 'TODO' | wc -l",
        "git diff --stat | tail -1 | awk '{print $1}'",
        "ls -la | grep '^d' | awk '{print $9}' | sort",
    ]);
}

#[test]
fn test_pipe_with_tee() {
    // tee is just a command after a pipe, no redirect operators present
    assert_pipe_rewrites(&["git diff | tee changes.txt", "cargo build | tee build.log"]);
}

#[test]
fn test_pipe_with_xargs() {
    assert_pipe_rewrites(&[
        "find . -name '*.rs' | xargs wc -l",
        "git diff --name-only | xargs cargo fmt --",
    ]);
}

#[test]
fn test_pipe_ignored_first_command() {
    // First segment is ignored → entire command returns None
    assert_rewrites(&[
        ("cat file.txt | grep pattern", None),
        ("echo hello | wc -c", None),
        ("head -100 log.txt | grep ERROR", None),
        ("tail -f server.log | grep ERROR", None),
        ("cat src/main.rs | head -20", None),
        ("echo test | sort", None),
    ]);
}

#[test]
fn test_pipe_unsupported_first_command() {
    // Unsupported commands are still rewritten (passthrough + tracked)
    assert_pipe_rewrites(&[
        "ps aux | grep node",
        "docker ps | grep running",
        "npm list | grep express",
        "kubectl get pods | grep Running",
        "ssh deploy docker ps | grep healthy",
    ]);
}

// ============================================================================
// 5. Commands with 2>&1 (fd duplication — safe, NOT a redirect)
// ============================================================================

#[test]
fn test_fd_duplication_2_to_1() {
    assert_rewrites(&[
        ("git status 2>&1", Some("tpf git status 2>&1")),
        ("cargo build 2>&1", Some("tpf cargo build 2>&1")),
        ("cargo test 2>&1", Some("tpf cargo test 2>&1")),
        ("cargo clippy 2>&1", Some("tpf cargo clippy 2>&1")),
        ("git push 2>&1", Some("tpf git push 2>&1")),
        ("git pull 2>&1", Some("tpf git pull 2>&1")),
        ("git fetch --all 2>&1", Some("tpf git fetch --all 2>&1")),
        (
            "find . -name '*.rs' 2>&1",
            Some("tpf find . -name '*.rs' 2>&1"),
        ),
        (
            "ls -la /nonexistent 2>&1",
            Some("tpf ls -la /nonexistent 2>&1"),
        ),
        ("tree -L 3 2>&1", Some("tpf tree -L 3 2>&1")),
        // Unsupported commands with 2>&1
        ("python script.py 2>&1", Some("tpf python script.py 2>&1")),
        (
            "docker build -t myapp . 2>&1",
            Some("tpf docker build -t myapp . 2>&1"),
        ),
        ("npm install 2>&1", Some("tpf npm install 2>&1")),
    ]);
}

#[test]
fn test_fd_duplication_other_fds() {
    // 1>&2 (stdout to stderr) is also valid fd duplication
    assert_rewrites(&[
        ("git status 1>&2", Some("tpf git status 1>&2")),
        ("cargo build 0>&1", Some("tpf cargo build 0>&1")),
    ]);
}

// ============================================================================
// 6. Commands with 2>&1 AND pipes
// ============================================================================

#[test]
fn test_fd_dup_with_pipe() {
    assert_pipe_rewrites(&[
        "cargo build 2>&1 | grep error",
        "cargo test 2>&1 | grep FAILED",
        "cargo test 2>&1 | tail -20",
        "cargo clippy 2>&1 | grep warning",
        "git push 2>&1 | head -5",
        "find . -name '*.rs' 2>&1 | grep -v 'Permission denied'",
        // Multi-pipe with 2>&1
        "cargo build 2>&1 | grep error | wc -l",
        "cargo test 2>&1 | grep 'test result' | head -1",
        // Unsupported + 2>&1 + pipe (the user's actual command pattern)
        "ssh deploy docker ps 2>&1 | grep healthy",
        "python script.py 2>&1 | tail -5",
    ]);
}

// ============================================================================
// 7. File redirects — REJECT (return None)
// ============================================================================

#[test]
fn test_output_redirect() {
    assert_rewrites(&[
        ("git log > log.txt", None),
        ("git diff > changes.patch", None),
        ("cargo test > test_output.txt", None),
        ("ls -la > filelist.txt", None),
        ("find . -name '*.rs' > rust_files.txt", None),
        ("tree > structure.txt", None),
    ]);
}

#[test]
fn test_append_redirect() {
    assert_rewrites(&[
        ("git log >> log.txt", None),
        ("cargo test >> results.txt", None),
        ("ls -la >> inventory.txt", None),
    ]);
}

#[test]
fn test_input_redirect() {
    assert_rewrites(&[
        ("git apply < patch.diff", None),
        ("cargo run < input.txt", None),
    ]);
}

#[test]
fn test_redirect_to_devnull() {
    // 2>/dev/null is a file redirect (not fd dup) — reject
    assert_rewrites(&[
        ("cargo build 2>/dev/null", None),
        ("cargo build 2> /dev/null", None),
        ("cargo build 1>/dev/null", None),
        // >/dev/null with no fd prefix — still a redirect
        ("git status >/dev/null", None),
    ]);
}

#[test]
fn test_combined_redirects() {
    assert_rewrites(&[
        // > is caught before the safe 2>&1
        ("git log > log.txt 2>&1", None),
        ("cargo test > stdout.txt 2> stderr.txt", None),
        // >/dev/null 2>&1 — the first > is caught
        ("cargo build >/dev/null 2>&1", None),
        // &>/dev/null (bash-specific redirect) — & is caught
        ("cargo build &>/dev/null", None),
    ]);
}

// ============================================================================
// 8. Compound commands — split on && and ;, rewrite each segment
// ============================================================================

#[test]
fn test_double_ampersand() {
    assert_rewrites(&[
        (
            "cargo fmt && cargo clippy",
            Some("tpf cargo fmt && tpf cargo clippy"),
        ),
        (
            "cargo fmt --all && cargo clippy --all-targets && cargo test",
            Some("tpf cargo fmt --all && tpf cargo clippy --all-targets && tpf cargo test"),
        ),
        (
            "cargo build && cargo test",
            Some("tpf cargo build && tpf cargo test"),
        ),
        (
            "git add . && git commit -m 'fix'",
            Some("tpf git add . && tpf git commit -m 'fix'"),
        ),
        ("cd /tmp && ls", Some("cd /tmp && tpf ls")),
        // Both segments are ignored → None
        ("mkdir -p dir && cd dir", None),
        (
            "cargo check && cargo build --release",
            Some("tpf cargo check && tpf cargo build --release"),
        ),
        (
            "git pull && git log --oneline -5",
            Some("tpf git pull && tpf git log --oneline -5"),
        ),
        (
            "npm install && npm test",
            Some("tpf npm install && tpf npm test"),
        ),
        (
            "git fetch && git rebase origin/main",
            Some("tpf git fetch && tpf git rebase origin/main"),
        ),
    ]);
}

#[test]
fn test_double_pipe_or() {
    assert_rewrites(&[
        ("cargo build || echo 'build failed'", None),
        ("git pull || git fetch", None),
        ("test -f file.txt || touch file.txt", None),
    ]);
}

#[test]
fn test_semicolon() {
    assert_rewrites(&[
        ("cd src; ls", Some("cd src ; tpf ls")),
        (
            "cargo build; cargo test",
            Some("tpf cargo build ; tpf cargo test"),
        ),
        (
            "echo start; git status; echo done",
            Some("echo start ; tpf git status ; echo done"),
        ),
        (
            "git add .; git status",
            Some("tpf git add . ; tpf git status"),
        ),
    ]);
}

#[test]
fn test_mixed_compound() {
    assert_rewrites(&[
        // Still rejected: has ||
        ("cargo fmt && cargo clippy || echo fail", None),
        // Pure && chains: rewritten
        (
            "git add . && git commit -m 'msg' && git push",
            Some("tpf git add . && tpf git commit -m 'msg' && tpf git push"),
        ),
        (
            "cd project && cargo build && cargo test",
            Some("cd project && tpf cargo build && tpf cargo test"),
        ),
    ]);
}

// ============================================================================
// 9. Subshell / backtick commands — REJECT
// ============================================================================

#[test]
fn test_command_substitution() {
    assert_rewrites(&[
        ("git log $(git describe --tags --abbrev=0)..HEAD", None),
        ("cd $(git rev-parse --show-toplevel)", None),
        ("docker run -v $(pwd):/app myimage", None),
        ("git diff $(git merge-base main HEAD)", None),
        ("git checkout $(git branch | fzf)", None),
    ]);
}

#[test]
fn test_backtick_substitution() {
    assert_rewrites(&[
        ("git log `git describe --tags`..HEAD", None),
        ("cd `git rev-parse --show-toplevel`", None),
    ]);
}

// ============================================================================
// 10. Background & — REJECT
// ============================================================================

#[test]
fn test_background_ampersand() {
    assert_rewrites(&[
        ("cargo build &", None),
        ("git fetch &", None),
        ("npm install &", None),
    ]);
}

// ============================================================================
// 11. Quoted special characters — operators inside quotes are NOT operators
// ============================================================================

#[test]
fn test_single_quoted_operators() {
    assert_rewrites(&[
        // Pipe inside single quotes
        (
            "git log --format='%H | %s'",
            Some("tpf git log --format='%H | %s'"),
        ),
        (
            "git log --pretty='%h | %s'",
            Some("tpf git log --pretty='%h | %s'"),
        ),
        // && inside single quotes
        (
            "git log --format='%H && %s'",
            Some("tpf git log --format='%H && %s'"),
        ),
        // ; inside single quotes
        (
            "git log --format='%s; %an'",
            Some("tpf git log --format='%s; %an'"),
        ),
        // > inside single quotes
        (
            "git log --grep='fix > improve'",
            Some("tpf git log --grep='fix > improve'"),
        ),
        // || inside single quotes
        (
            "find . -name '*.rs || *.toml'",
            Some("tpf find . -name '*.rs || *.toml'"),
        ),
        // $() inside single quotes
        (
            "git log --format='$(date)'",
            Some("tpf git log --format='$(date)'"),
        ),
        // Backtick inside single quotes
        (
            "git log --grep='`important`'",
            Some("tpf git log --grep='`important`'"),
        ),
        // | inside single quotes used as regex separator
        (
            "tree -I 'node_modules|target'",
            Some("tpf tree -I 'node_modules|target'"),
        ),
        (
            "git log --grep='fix|bug|patch'",
            Some("tpf git log --grep='fix|bug|patch'"),
        ),
        (
            "git log --format='%h|%s|%an'",
            Some("tpf git log --format='%h|%s|%an'"),
        ),
    ]);
}

#[test]
fn test_double_quoted_operators() {
    assert_rewrites(&[
        // && inside double quotes
        (
            r#"git log --format="%H && %s""#,
            Some(r#"tpf git log --format="%H && %s""#),
        ),
        // | inside double quotes
        (
            r#"git log --pretty="%h | %s""#,
            Some(r#"tpf git log --pretty="%h | %s""#),
        ),
        // > inside double quotes
        (
            r#"git commit -m "fix: a > b comparison""#,
            Some(r#"tpf git commit -m "fix: a > b comparison""#),
        ),
        // ; inside double quotes
        (
            r#"find . -name "test;file""#,
            Some(r#"tpf find . -name "test;file""#),
        ),
        // || inside double quotes
        (
            r#"git log --grep="foo || bar""#,
            Some(r#"tpf git log --grep="foo || bar""#),
        ),
    ]);
}

#[test]
fn test_quoted_operators_with_real_pipe() {
    // Quoted operator + real pipe outside quotes
    assert_pipe_rewrites(&[
        "git log --format='%s' | grep 'fix'",
        "git log --format='%H;%s' | head",
        "git log --format='%H | %s' | head",
    ]);
}

#[test]
fn test_quoted_operators_with_real_compound() {
    // Quoted operator is safe, real && outside quotes → chain split + rewrite
    assert_rewrites(&[(
        "git log --format='%s' && echo done",
        Some("tpf git log --format='%s' && echo done"),
    )]);
}

// ============================================================================
// 12. Environment variable prefixes
// ============================================================================

#[test]
fn test_single_env_prefix() {
    assert_rewrites(&[
        (
            "RUST_LOG=debug cargo test",
            Some("RUST_LOG=debug tpf cargo test"),
        ),
        (
            "RUST_BACKTRACE=1 cargo test",
            Some("RUST_BACKTRACE=1 tpf cargo test"),
        ),
        (
            "RUST_BACKTRACE=full cargo run",
            Some("RUST_BACKTRACE=full tpf cargo run"),
        ),
        ("NO_COLOR=1 git status", Some("NO_COLOR=1 tpf git status")),
        ("GIT_PAGER=cat git log", Some("GIT_PAGER=cat tpf git log")),
        ("TERM=dumb git diff", Some("TERM=dumb tpf git diff")),
        (
            "CARGO_TERM_COLOR=never cargo build",
            Some("CARGO_TERM_COLOR=never tpf cargo build"),
        ),
    ]);
}

#[test]
fn test_multiple_env_prefixes() {
    assert_rewrites(&[
        (
            "RUST_LOG=debug RUST_BACKTRACE=1 cargo test",
            Some("RUST_LOG=debug RUST_BACKTRACE=1 tpf cargo test"),
        ),
        (
            "NO_COLOR=1 PAGER=cat git log --oneline",
            Some("NO_COLOR=1 PAGER=cat tpf git log --oneline"),
        ),
    ]);
}

#[test]
fn test_env_prefix_with_ignored_command() {
    assert_rewrites(&[
        ("FOO=bar echo hello", None),
        ("EDITOR=vim cat file.txt", None),
    ]);
}

#[test]
fn test_env_prefix_with_pipe() {
    // Env prefix is preserved before tpf by rewrite_single
    assert_rewrites(&[(
        "RUST_BACKTRACE=1 cargo test | grep FAILED",
        Some("TPF_PIPE='grep FAILED' RUST_BACKTRACE=1 tpf cargo test"),
    )]);
}

// ============================================================================
// 13. Sudo combinations
// ============================================================================

#[test]
fn test_sudo_basic() {
    assert_rewrites(&[
        ("sudo git status", Some("sudo tpf git status")),
        (
            "sudo find / -name '*.conf'",
            Some("sudo tpf find / -name '*.conf'"),
        ),
        ("sudo ls -la /root", Some("sudo tpf ls -la /root")),
        ("sudo tree /etc", Some("sudo tpf tree /etc")),
    ]);
}

#[test]
fn test_sudo_with_env() {
    assert_rewrites(&[
        (
            "sudo RUST_LOG=debug cargo test",
            Some("sudo RUST_LOG=debug tpf cargo test"),
        ),
        (
            "sudo NO_COLOR=1 git status",
            Some("sudo NO_COLOR=1 tpf git status"),
        ),
    ]);
}

#[test]
fn test_sudo_with_ignored() {
    assert_rewrites(&[
        ("sudo cat /etc/passwd", None),
        ("sudo rm -rf /tmp/junk", None),
        ("sudo mkdir -p /opt/myapp", None),
        ("sudo chmod 755 /opt/myapp", None),
    ]);
}

#[test]
fn test_sudo_with_unsupported() {
    assert_rewrites(&[
        ("sudo docker ps", Some("sudo tpf docker ps")),
        (
            "sudo npm install -g typescript",
            Some("sudo tpf npm install -g typescript"),
        ),
    ]);
}

#[test]
fn test_sudo_with_pipe() {
    // sudo resets env — falls back to exec
    let input = "sudo find / -name '*.log' | head -20";
    let quoted = input.replace('\'', "'\\''");
    assert_rewrites(&[(input, Some(&format!("tpf exec '{}'", quoted)))]);
}

// ============================================================================
// 14. Edge cases
// ============================================================================

#[test]
fn test_empty_and_whitespace() {
    assert_rewrites(&[("", None)]);
    // Whitespace-only — trimmed to empty
    assert_eq!(rewrite("   "), None);
}

#[test]
fn test_already_tpf_prefixed() {
    assert_rewrites(&[
        ("tpf git status", None),
        ("tpf cargo test", None),
        ("tpf ls -la", None),
    ]);
}

#[test]
fn test_bare_command_names() {
    assert_rewrites(&[
        // Bare git/cargo — still rewritten (no subcommand needed for rewrite)
        ("git", Some("tpf git")),
        ("cargo", Some("tpf cargo")),
        ("ls", Some("tpf ls")),
        ("tree", Some("tpf tree")),
        ("find", Some("tpf find")),
    ]);
}

#[test]
fn test_args_that_look_like_commands() {
    // "cat" and "echo" are args here, not the command itself
    assert_rewrites(&[
        (
            "git log --follow -- cat",
            Some("tpf git log --follow -- cat"),
        ),
        (
            "git diff HEAD -- echo.rs",
            Some("tpf git diff HEAD -- echo.rs"),
        ),
    ]);
}

// ============================================================================
// 15. The 2> vs 2>&1 disambiguation
// ============================================================================

#[test]
fn test_fd_dup_vs_file_redirect() {
    assert_rewrites(&[
        // fd duplication — safe
        ("cargo build 2>&1", Some("tpf cargo build 2>&1")),
        ("git status 1>&2", Some("tpf git status 1>&2")),
        // fd redirect to file — reject
        ("cargo build 2>/dev/null", None),
        ("cargo build 2>error.log", None),
        ("cargo build 1>/dev/null", None),
        // Plain redirect — reject
        ("git status >/dev/null", None),
    ]);
}

// ============================================================================
// 16. Real-world LLM assistant commands (complex, multi-part)
// ============================================================================

#[test]
fn test_real_world_llm_commands() {
    // Non-piped commands — direct rewrite
    assert_rewrites(&[
        // Claude Code commonly runs these
        ("git log --oneline -10", Some("tpf git log --oneline -10")),
        (
            "git diff --name-only HEAD~1",
            Some("tpf git diff --name-only HEAD~1"),
        ),
        ("cargo test --all", Some("tpf cargo test --all")),
        (
            "cargo clippy --all-targets -- -D warnings",
            Some("tpf cargo clippy --all-targets -- -D warnings"),
        ),
        (
            "find . -name '*.rs' -not -path './target/*'",
            Some("tpf find . -name '*.rs' -not -path './target/*'"),
        ),
        // SSH to remote + 2>&1 (no pipe — direct rewrite)
        (
            "ssh deploy docker ps --format '{{.Names}} {{.Status}}' 2>&1",
            Some("tpf ssh deploy docker ps --format '{{.Names}} {{.Status}}' 2>&1"),
        ),
    ]);

    // Piped commands — exec path
    assert_pipe_rewrites(&[
        "ssh deploy docker ps 2>&1 | grep healthy",
        // Docker commands through pipe
        "docker logs container-name 2>&1 | tail -50",
        "docker ps --format '{{.Names}}' | sort",
        // Kubectl piped
        "kubectl get pods -o wide | grep Running",
        "kubectl logs deployment/api 2>&1 | tail -100",
        // Python/npm piped
        "python -m pytest -v 2>&1 | tail -20",
        "npm test 2>&1 | grep -E 'PASS|FAIL'",
    ]);
}
