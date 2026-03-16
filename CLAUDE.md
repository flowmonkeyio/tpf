# CLAUDE.md — TPF (Token Proxy Filter)

## What This Project Is

**tpf** is a tool-agnostic CLI proxy that minimizes LLM token consumption by filtering command outputs. 60-90% token savings on common dev commands.

Works with **Claude Code** (PreToolUse hooks), **Codex** (instructions injection), **Gemini CLI** (BeforeTool hooks). All rewrite logic lives in the Rust binary — adapters are ~25-line shell scripts that call `tpf rewrite`.

**This is a new project being built from scratch.** Not a fork. Inspired by RTK (github.com/rtk-ai/rtk), tokf (github.com/mpecan/tokf), and snip (github.com/edouard-claude/snip).

**TPF differentiator**: Tool-agnostic from day 1, TOML-first filters (no recompilation), per-LLM-tool analytics in SQLite.

---

## Current Task: Build Phase 1 — Foundation + Statistics

Execute these in order. Do NOT ask questions — all decisions are made below. Commit after each logical chunk.

### Step 1: Project scaffold
- `cargo init` (if not already done)
- Set up `Cargo.toml` with exact dependencies listed below
- Create directory structure: `src/`, `hooks/claude/`, `hooks/gemini/`, `hooks/codex/`, `hooks/shim/`, `tests/fixtures/`

### Step 2: `src/utils.rs` — Shared helpers
- `pub fn strip_ansi(text: &str) -> String` — regex to remove ANSI escape codes
- `pub fn truncate(s: &str, max_len: usize) -> String` — truncate with `...`
- `pub fn execute_command(cmd: &str, args: &[&str]) -> Result<(String, String, i32)>` — run command via `std::process::Command`, capture stdout/stderr separately, return (stdout, stderr, exit_code)
- `pub fn estimate_tokens(text: &str) -> usize` — `text.split_whitespace().count()`
- Use `lazy_static!` for the ANSI regex

### Step 3: `src/config.rs` — Configuration
- `pub struct Config` with fields: tracking (TrackingConfig), tee (TeeConfig), hooks (HooksConfig)
- `TrackingConfig`: enabled (bool, default true), history_days (u32, default 90), database_path (Option<PathBuf>, default None)
- `TeeConfig`: mode (String: "failures"/"always"/"never", default "failures"), max_files (usize, default 20), max_file_size (usize, default 1048576), min_size (usize, default 500)
- `HooksConfig`: exclude_commands (Vec<String>, default empty)
- `Config::load()` reads from `~/.config/tpf/config.toml`, returns defaults if missing
- All fields have serde defaults
- Database path resolution (used by tracking.rs): `TPF_DB_PATH` env var > `config.tracking.database_path` > `~/.local/share/tpf/tracking.db`

### Step 4: `src/tracking.rs` — SQLite tracking
- Database location resolved via `Config::resolve_db_path()` (see Step 3 priority chain)
- Schema:
```sql
CREATE TABLE IF NOT EXISTS commands (
    id INTEGER PRIMARY KEY,
    timestamp TEXT NOT NULL,
    original_cmd TEXT NOT NULL,
    tpf_cmd TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    saved_tokens INTEGER NOT NULL,
    savings_pct REAL NOT NULL,
    exec_time_ms INTEGER DEFAULT 0,
    project_path TEXT DEFAULT '',
    llm_tool TEXT DEFAULT '',
    filter_type TEXT DEFAULT 'rust'
);
CREATE INDEX IF NOT EXISTS idx_timestamp ON commands(timestamp);
CREATE INDEX IF NOT EXISTS idx_project ON commands(project_path);
CREATE INDEX IF NOT EXISTS idx_llm_tool ON commands(llm_tool);

CREATE TABLE IF NOT EXISTS parse_failures (
    id INTEGER PRIMARY KEY,
    timestamp TEXT NOT NULL,
    raw_command TEXT NOT NULL,
    error_message TEXT NOT NULL,
    fallback_succeeded INTEGER DEFAULT 0
);
```
- `pub struct Tracker` wrapping `rusqlite::Connection`
- `Tracker::new(db_path: Option<&Path>) -> Result<Self>` — open/create DB at given path or default, run migrations
- `Tracker::record(original_cmd, tpf_cmd, input_tokens, output_tokens, exec_time_ms, llm_tool, filter_type) -> Result<()>`
- Auto-cleanup records older than `history_days` on each write
- `Tracker::get_summary(tool: Option<&str>) -> Result<GainSummary>` — aggregate stats, optionally filtered by LLM tool
- `Tracker::get_recent(limit: usize) -> Result<Vec<CommandRecord>>` — last N commands
- `Tracker::get_by_command() -> Result<Vec<...>>` — top commands by savings
- `Tracker::get_by_day() -> Result<Vec<(String, usize)>>` — daily savings
- `Tracker::get_by_week() -> Result<Vec<(String, usize)>>` — weekly savings
- `pub struct TimedExecution` with `start()` and `track(original_cmd, tpf_cmd, input, output, llm_tool)`
  - `track()` calls `estimate_tokens()` on input/output, reads `TPF_LLM_TOOL` env var for tool attribution, then calls `Tracker::record()`
  - `llm_tool` source: explicit param > `TPF_LLM_TOOL` env var > empty string
  - Silently ignores tracking errors (never block command execution)

### Step 5: `src/registry.rs` — Command classification + rewrite rules
- `lazy_static!` with `RegexSet` for fast matching
- Phase 1 patterns and stub filters:

| Pattern | Category | Phase 1 Stub Filter |
|---------|----------|---------------------|
| `^git\s+(status\|log\|diff\|show\|branch\|stash\|remote\|add\|commit\|push\|pull\|fetch\|merge\|rebase\|tag\|cherry-pick)` | git | Strip ANSI + hint lines (`use "git ..."`); truncate log/diff to 50 lines |
| `^cargo\s+(build\|test\|clippy\|check\|bench\|run\|doc)` | cargo | Strip ANSI; remove `Compiling`/`Downloading`/`Downloaded` lines; keep warnings/errors/summary |
| `^(ls\|eza\|exa)(\s\|$)` | ls | Strip ANSI + blank lines |
| `^find\s` | find | Truncate to 100 lines |
| `^tree(\s\|$)` | tree | Truncate to 50 lines |

- Docker, npm, python, go, kubectl patterns are **Phase 2** — not in registry yet. They run as passthrough (0% savings, still tracked).

- `pub fn classify_command(cmd: &str) -> Classification` — returns `Supported { category }` / `Unsupported` / `Ignored`
- `pub fn apply_filter(category: &str, cmd: &str, output: &str) -> String` — dispatches to the appropriate stub filter. On any error, returns output unchanged.
- `pub fn rewrite_command(cmd: &str, excluded: &[String]) -> Option<String>`
  - Skip if empty or already prefixed with `tpf`
  - **Skip compound commands**: if cmd contains unquoted `&&`, `||`, ` | `, `;`, ` > `, ` >> `, ` < `, `$(`, or backticks — return None (Phase 1: conservative, don't rewrite)
  - Strip env prefixes (`sudo`, `VAR=val`)
  - Skip if first word is in excluded list
  - Skip if first word is an ignored command
  - Match against registry — if Supported, return `Some(format!("tpf {}", core_cmd))`
  - Otherwise return None

- Ignored commands (never rewrite, never proxy): `cd`, `echo`, `export`, `source`, `mkdir`, `rm`, `mv`, `cp`, `chmod`, `touch`, `which`, `pwd`, `true`, `false`, `cat`, `head`, `tail`, `printf`, `test`, `set`, `unset`, `alias`, `read`
  - Note: `cat`/`head`/`tail` are ignored because LLM tools have built-in file readers

### Step 6: `src/rewrite.rs` — The `tpf rewrite` command
- `pub fn run(cmd: &str) -> Result<()>`
- Load config to get `hooks.exclude_commands`
- Call `registry::rewrite_command(cmd, &excluded)`
- If Some(rewritten): `print!("{}", rewritten)` and return Ok
- If None: `std::process::exit(1)` — **this is the adapter protocol**: exit 1 means "no rewrite, pass through unchanged". The adapter script uses `|| exit 0` to handle this gracefully.

### Step 7: `src/tee.rs` — Raw output recovery
- `pub fn tee_and_hint(raw: &str, command_slug: &str, exit_code: i32, config: &TeeConfig) -> Option<String>`
- Only tee on failure (exit_code != 0) when mode is "failures" (default)
- Skip if output length < `config.min_size` (default 500 bytes) — small failures are already readable
- Write to `~/.local/share/tpf/tee/{timestamp}_{slug}.log`
- Rotate: keep only last `config.max_files` files (default 20)
- Return `"[full output: ~/.local/share/tpf/tee/...]"` hint string
- Respect `TPF_TEE=0` env var to disable entirely
- Silent errors — tee failure never affects command output

### Step 8: `src/gain.rs` — Analytics dashboard
- `pub fn run(project: bool, history: bool, daily: bool, weekly: bool, tool: Option<String>, format: Option<String>) -> Result<()>`
- Default: print summary (total commands, tokens saved, savings %, top 5 commands by savings)
- `--tool claude`: filter all stats by LLM tool
- `--history`: print recent 10 commands with savings
- `--daily`: print last 30 days breakdown
- `--weekly`: print last 12 weeks breakdown
- `--project`: filter to current working directory
- `--format json`: export all data as JSON
- Color-coded output with `colored` crate (green >=70%, yellow >=40%, red <40%)

### Step 9: `src/main.rs` — CLI routing
- Clap derive with external_subcommand for extensible command handling:
```rust
use std::ffi::OsString;

#[derive(Parser)]
#[command(
    name = "tpf",
    version,
    about = "Token Proxy Filter — minimize LLM token consumption",
    after_help = "Run any command through TPF:\n  tpf git status\n  tpf cargo test\n  tpf ls -la\n\nSupported: git, cargo, ls, eza, exa, find, tree (more in Phase 2)"
)]
struct Cli {
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Rewrite a command for LLM hook adapters (used by hooks, not users)
    Rewrite {
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Show token savings analytics dashboard
    Gain {
        #[arg(long, help = "Current project only")]
        project: bool,
        #[arg(long, help = "Show recent command history")]
        history: bool,
        #[arg(long, help = "Daily breakdown (last 30 days)")]
        daily: bool,
        #[arg(long, help = "Weekly breakdown (last 12 weeks)")]
        weekly: bool,
        #[arg(long, help = "Filter by LLM tool (claude/gemini/codex)")]
        tool: Option<String>,
        #[arg(long, help = "Output format (json)")]
        format: Option<String>,
    },
    /// Install TPF adapters for LLM tools [Phase 2 — prints status only]
    Init,
    /// Remove TPF adapters [Phase 2 — prints status only]
    Uninstall,
    /// Run any command with TPF filtering and tracking
    #[command(external_subcommand)]
    External(Vec<OsString>),
}
```

- Global flags: `-v` (verbose), `--version`
- `Init`/`Uninstall`: Phase 1 stubs — print "Coming in Phase 2. See DESIGN.md for planned features." and exit 0
- `Rewrite`: join args with space, call `rewrite::run(&cmd)`
- `External`: the core execution path — see flow below

### External command execution flow (`fn execute_filtered`):
```
1. Convert Vec<OsString> to Vec<String> (to_string_lossy)
2. Split: cmd_name = args[0], cmd_args = args[1..]
3. Build full_cmd = args.join(" ")
4. Load Config
5. Classify command via registry::classify_command(&full_cmd)
6. Start TimedExecution
7. Execute real command: utils::execute_command(&cmd_name, &cmd_args)
8. Combine output: raw = format!("{}{}", stderr, stdout)  ← stderr first (compile msgs before results)
9. If Supported: filtered = registry::apply_filter(category, &full_cmd, &raw)
   If Unsupported: filtered = raw.clone()  (passthrough, still tracked)
10. If exit_code != 0: hint = tee::tee_and_hint(&raw, &slug, exit_code, &config.tee)
11. Print filtered to stdout. Print hint to stderr if present.
12. timer.track(&full_cmd, &format!("tpf {}", full_cmd), &raw, &filtered, llm_tool)
    where llm_tool = env::var("TPF_LLM_TOOL").unwrap_or_default()
13. If exit_code != 0: std::process::exit(exit_code)
```

### LLM tool attribution via `TPF_LLM_TOOL` env var:
- Claude adapter sets: `TPF_LLM_TOOL=claude` in the rewritten command
- Gemini adapter sets: `TPF_LLM_TOOL=gemini` in the rewritten command
- Codex instructions tell the LLM to prefix with `TPF_LLM_TOOL=codex tpf`
- Direct CLI use: env var absent → recorded as empty string
- Read in `TimedExecution::track()` via `std::env::var("TPF_LLM_TOOL").unwrap_or_default()`

---

## Architecture

### End-to-End Flow (every command)

```
1. Clap parses: External(["git", "status"]) or Rewrite { args }
2. TimedExecution::start()
3. Execute real command via std::process::Command (stdout + stderr captured)
4. Combine: raw = stderr + stdout
5. Apply filter (stub for Phase 1, TOML/native later) or passthrough
6. If exit_code != 0: tee raw output, get hint
7. Print filtered output to stdout (+ hint to stderr if failure)
8. timer.track(original_cmd, tpf_cmd, &raw, &filtered, llm_tool)
9. If exit_code != 0: std::process::exit(exit_code)
```

### Module Structure (Phase 1)

```
src/
  main.rs          # Clap CLI + command routing + execute_filtered()
  config.rs        # ~/.config/tpf/config.toml
  rewrite.rs       # `tpf rewrite` (shared brain for all adapters)
  registry.rs      # RegexSet command classification + stub filters
  tracking.rs      # SQLite: record, query, aggregate
  tee.rs           # Raw output recovery on failure
  gain.rs          # Analytics dashboard
  utils.rs         # strip_ansi, truncate, execute_command, estimate_tokens
```

### Hook Adapter Directories (Phase 2, but create now)
```
hooks/
  claude/tpf-rewrite.sh      # Claude Code PreToolUse hook
  gemini/tpf-gemini.sh       # Gemini CLI BeforeTool hook
  codex/tpf-instructions.md  # Codex instructions injection
  shim/template.sh           # PATH shim template
```

---

## Supported Commands

### Phase 1 — Stub Filters (functional, basic cleanup)
| Command | Subcommands | Stub Does | Est. Savings |
|---------|-------------|-----------|-------------|
| git | status, log, diff, show, branch, stash, remote, add, commit, push, pull, fetch, merge, rebase, tag, cherry-pick | Strip ANSI/hints; truncate log/diff | 20-40% |
| cargo | build, test, clippy, check, bench, run, doc | Strip ANSI; remove Compiling lines | 30-50% |
| ls/eza/exa | all | Strip ANSI + blank lines | 10-20% |
| find | all | Truncate to 100 lines | 20-40% |
| tree | all | Truncate to 50 lines | 20-40% |

### Phase 2+ — TOML/Native Filters (high savings)
| Command | Filter Type | Est. Savings |
|---------|-------------|-------------|
| git status/log/diff/show | TOML + native | 60-85% |
| cargo build/test/clippy | TOML + native | 70-90% |
| docker ps/images/build/logs | TOML | 60-85% |
| npm install/list/test/outdated | TOML | 70-90% |
| pytest/pip list | TOML | 70-85% |
| go test/build | TOML | 70-85% |
| kubectl get/describe/logs | TOML | 60-85% |
| make/cmake | TOML | 65-80% |
| terraform plan/apply | TOML | 70-85% |
| grep/rg results | TOML | 50-70% |

### Commands Never Rewritten
`cd`, `echo`, `export`, `source`, `mkdir`, `rm`, `mv`, `cp`, `chmod`, `touch`, `which`, `pwd`, `true`, `false`, `cat`, `head`, `tail`, `printf`, `test`, `set`, `unset`, `alias`, `read` — these are either side-effect-only, produce no output, or LLM tools have built-in equivalents.

---

## Exact Dependencies (Cargo.toml)

```toml
[package]
name = "tpf"
version = "0.1.0"
edition = "2021"
description = "Token Proxy Filter - Tool-agnostic CLI proxy to minimize LLM token consumption"
license = "MIT"

[dependencies]
clap = { version = "4", features = ["derive"] }
anyhow = "1.0"
regex = "1"
lazy_static = "1.4"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
rusqlite = { version = "0.31", features = ["bundled"] }
chrono = "0.4"
dirs = "5"
colored = "2"

[profile.release]
opt-level = 3
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

Note: `sha2` deferred to Phase 2 (integrity.rs). Not needed in Phase 1.

---

## Rust Patterns (Non-Negotiable)

1. **No async** — Zero tokio/async-std. Single-threaded, blocking I/O only.
2. **No `unwrap()` in production** — Use `.context("description")?`. Tests: use `expect("reason")`.
3. **Lazy regex** — Always `lazy_static!`. Never `Regex::new()` inside functions.
4. **Fallback pattern** — If filter fails, return raw output unchanged. Never block the user.
5. **Exit code propagation** — `std::process::exit(code)` if underlying command fails.
6. **`anyhow::Result`** — Application-level errors with `.context()`.
7. **Borrow over clone** — Filter functions take `&str`, return `String`.

## Error Handling

```rust
use anyhow::{Context, Result};

// ALWAYS context on errors
let content = fs::read_to_string(path)
    .with_context(|| format!("Failed to read: {}", path.display()))?;

// ALWAYS fallback on filter failure
let filtered = filter_output(&raw)
    .unwrap_or_else(|e| {
        eprintln!("tpf: filter warning: {}", e);
        raw.clone()
    });
```

## Performance Constraints

| Metric | Target |
|--------|--------|
| Startup time | <10ms |
| Memory | <5MB resident |
| Token savings | 20-50% (Phase 1 stubs), 60-90% (Phase 2 filters) |
| Binary size | <5MB stripped |

## Testing

- Unit tests embedded in each module (`#[cfg(test)] mod tests`)
- Token savings assertions: Phase 1 stubs `assert!(savings >= 15.0)`, Phase 2 `assert!(savings >= 60.0)`
- Real command output fixtures in `tests/fixtures/`
- Build verification before every commit: `cargo fmt --all && cargo clippy --all-targets && cargo test --all`

## Common Pitfalls

- **Don't add async** — kills startup time (+5-10ms)
- **Don't recompile regex at runtime** — use `lazy_static!`
- **Don't panic on filter failure** — always fallback to raw output
- **Don't break pipe compatibility** — `tpf git status | grep modified` must work
- **Don't skip exit code propagation** — CI/CD depends on correct exit codes
- **Don't rewrite piped/redirected commands** — `git log | head` must not become `tpf git log | head` (filter would interfere with pipe expectations)

## What Comes After Phase 1

- **Phase 2**: TOML filter engine + Claude Code hook adapter + `tpf init`/`tpf uninstall` + integrity.rs
- **Phase 3**: Gemini CLI + Codex adapters + auto-detection + `tpf init --show`
- **Phase 4**: `tpf discover` (scan LLM sessions) + docker/npm/python/go/kubectl filters
- **Phase 5**: Performance polish, CI/CD, docs, `tpf verify`, `tpf test-filters`

Full details in `DESIGN.md`.
