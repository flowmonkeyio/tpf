# TPF (Token Proxy Filter) — Design Plan

## Context

Build a tool-agnostic CLI proxy from scratch that minimizes LLM token consumption by filtering command outputs. Must work with **Claude Code, Codex, and Gemini CLI** from day one. Inspired by RTK's architecture but built independently.

- **Name**: `tpf` (Token Proxy Filter) — no crate/CLI collisions
- **Language**: Rust (single-threaded, <10ms startup)
- **Location**: `~/Bin/tpf`
- **LLM tools**: Claude Code (hooks), Codex (instructions injection), Gemini CLI (hooks)
- **Filters**: Start with generic commands (git, cargo, ls, find, tree), add docker/npm/python later

---

## Full Lifecycle

### 1. Installation

```bash
# Install binary
cargo install --path ~/Bin/tpf
# OR: brew install tpf (future)
# OR: download from GitHub releases (future)

# Install adapters for LLM tools
tpf init                      # auto-detect tools, install all
tpf init --claude              # Claude Code only
tpf init --gemini              # Gemini CLI only
tpf init --codex               # Codex only
```

### 2. What `tpf init` does per tool

**Claude Code:**
- Creates hook script at `~/.claude/hooks/tpf-rewrite.sh`
- Patches `~/.claude/settings.json` to register PreToolUse hook
- Optionally adds awareness instructions to project CLAUDE.md

**Gemini CLI:**
- Creates hook script at `~/.gemini/hooks/tpf-gemini.sh`
- Patches Gemini settings to register BeforeTool hook

**Codex:**
- Appends instructions to `~/.codex/instructions.md`
- Instructions tell the LLM to prefix commands with `TPF_LLM_TOOL=codex tpf`

### 3. Daily Use (transparent to the developer)

The developer doesn't change workflow. The LLM tool automatically rewrites commands via hooks.

**With Claude Code / Gemini CLI (automatic via hook):**
1. LLM decides to run `git status`
2. Hook fires → calls `tpf rewrite "git status"`
3. TPF returns `tpf git status` → hook rewrites the command
4. Adapter injects `TPF_LLM_TOOL=claude` into the rewritten command
5. LLM tool executes `TPF_LLM_TOOL=claude tpf git status`
6. TPF runs real `git status`, filters output, tracks savings with tool attribution
7. LLM receives filtered output (fewer tokens)

**With Codex (instruction-based):**
1. Codex reads instructions saying to prefix with `TPF_LLM_TOOL=codex tpf`
2. Codex runs `TPF_LLM_TOOL=codex tpf git status` directly
3. Same filter + track flow

**Developer direct use:**
```bash
tpf git status        # filtered git status
tpf cargo test        # filtered cargo test
tpf gain              # see savings dashboard
tpf gain --daily      # daily breakdown
tpf gain --tool claude # Claude Code savings only
```

### 4. What the LLM Sees

**Without TPF (cargo test, 23 tests pass):**
```
   Compiling tpf v0.1.0 (/Users/user/Bin/tpf)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 2.34s
     Running unittests src/main.rs (target/debug/deps/tpf-abc123)

running 23 tests
test utils::tests::test_strip_ansi ... ok
test utils::tests::test_truncate ... ok
... (20 more "ok" lines) ...
test tracking::tests::test_record ... ok

test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.12s
```
→ ~30 lines, ~200 tokens consumed

**With TPF (Phase 2 filter):**
```
test result: ok. 23 passed; 0 failed (0.12s)
```
→ 1 line, ~15 tokens consumed — **92% savings**

**Without TPF (git status):**
```
On branch main
Your branch is up to date with 'origin/main'.

Changes not staged for commit:
  (use "git add <file>..." to update what will be committed)
  (use "git restore <file>..." to discard changes in working directory)
	modified:   src/main.rs
	modified:   src/config.rs

Untracked files:
  (use "git add <file>..." to include in what will be committed)
	src/new_module.rs

no changes added to commit (use "git add" and/or "git commit -a")
```
→ ~15 lines, ~100 tokens. Hint lines are pure waste for the LLM.

**With TPF (Phase 1 stub):**
```
On branch main
Your branch is up to date with 'origin/main'.
Changes not staged for commit:
	modified:   src/main.rs
	modified:   src/config.rs
Untracked files:
	src/new_module.rs
no changes added to commit
```
→ Hint lines removed — **~35% savings even with stubs**

### 5. Failure Handling

**Command fails (exit_code != 0):**
1. TPF tees raw output to `~/.local/share/tpf/tee/{timestamp}_{slug}.log`
2. Prints filtered output + hint: `[full output: ~/.local/share/tpf/tee/...]`
3. LLM reads the full file if it needs more detail
4. Exit code propagated faithfully

**TPF itself fails (filter error, config error):**
1. Falls back to raw command output unchanged
2. Warns on stderr (if verbose)
3. Tracks with 0% savings
4. Never blocks the user's command

**Hook fails:**
1. Adapter scripts always `exit 0` on error (fail open)
2. Original command runs unchanged
3. No disruption to the LLM tool

### 6. Checking Savings

```bash
tpf gain
# Token Savings Summary
# ─────────────────────
# Total commands:     1,247
# Tokens saved:       892,341 (73.2%)
# Top commands:
#   cargo test    → 85.3% savings (412 runs)
#   git status    → 71.1% savings (328 runs)
#   git diff      → 78.4% savings (201 runs)

tpf gain --tool claude    # Claude Code only
tpf gain --daily          # last 30 days
tpf gain --format json    # machine-readable export
```

### 7. Uninstalling

```bash
tpf uninstall             # remove all adapters, keep data
tpf uninstall --purge     # remove everything including tracking.db
```

---

## End-to-End Command Flow

```
LLM decides to run: git log -20
        |
        v
[LLM Tool Hook] ← thin adapter per tool (~25 lines bash)
  Extracts command string from tool-specific JSON
  Calls: tpf rewrite "git log -20"
        |
        v
[tpf rewrite] ← Rust binary, <2ms
  RegexSet matches against command registry
  Returns: "tpf git log -20" (exit 0)
  OR: exit 1 (no match, adapter passes through unchanged)
        |
        v
[Adapter injects TPF_LLM_TOOL and returns rewritten command]
  Tool executes: TPF_LLM_TOOL=claude tpf git log -20
        |
        v
[tpf git log -20] ← Rust binary, via external_subcommand
  1. TimedExecution::start()
  2. Execute real: git log -20 (std::process::Command)
  3. Capture stdout + stderr → combine (stderr first)
  4. Apply filter: stub (Phase 1) → TOML pipeline → Rust native → fallback to raw
  5. On failure: tee raw output to file, generate hint for LLM
  6. Print filtered output (20-90% smaller depending on phase)
  7. Track to SQLite (cmd, tokens in/out, savings%, time, project, tool)
  8. Propagate exit code
        |
        v
[LLM receives compressed output]
  On failure: sees "[full output: ~/.local/share/tpf/tee/...]"
  Can read that file for full details without re-running
```

### Edge cases:
- **Filter breaks**: fallback to raw output, warn to stderr, track 0% savings
- **Unknown command**: `tpf rewrite` exits 1, adapter passes through unchanged. If run directly (`tpf unknown-cmd`), executes as passthrough with tracking.
- **Compound commands** (`&&`, `||`, `|`, `;`): Phase 1 skips rewriting entirely (conservative). Phase 2+ may handle `&&`/`;` segments.
- **Pipes/redirects**: Never rewrite commands with ` | `, ` > `, ` < ` — the downstream expects specific output format
- **Already prefixed**: `tpf rewrite "tpf git status"` → exit 1 (don't double-prefix)

---

## Architecture

### CLI Structure

Uses Clap `external_subcommand` for extensible command handling:
- **Management commands** (Clap subcommands): `rewrite`, `gain`, `init`, `uninstall`
- **Any other command** (external_subcommand catch-all): `tpf git status`, `tpf cargo test`, `tpf anything`

This means adding new filtered commands requires only a registry entry, not a Clap enum variant.

Reserved command names (cannot be proxied): `rewrite`, `gain`, `init`, `uninstall`, `verify` (Phase 2+).

### Module Structure (all phases)

```
~/Bin/tpf/
├── Cargo.toml
├── src/
│   ├── main.rs                   # Clap CLI + command routing + execute_filtered()
│   ├── config.rs                 # ~/.config/tpf/config.toml
│   ├── rewrite.rs                # `tpf rewrite` (shared brain for all adapters)
│   ├── registry.rs               # RegexSet command classification + rewrite rules
│   ├── tracking.rs               # SQLite: record, query, aggregate
│   ├── tee.rs                    # Raw output recovery on failure
│   ├── utils.rs                  # strip_ansi, truncate, execute_command, estimate_tokens
│   ├── gain.rs                   # `tpf gain` analytics dashboard
│   │
│   ├── init.rs                   # [Phase 2] Orchestrator: detect tools, install/uninstall
│   ├── integrity.rs              # [Phase 2] SHA-256 hook verification
│   ├── adapters/                 # [Phase 2-3]
│   │   ├── mod.rs                # LlmTool enum + detection logic
│   │   ├── claude.rs             # Claude Code: hook + settings.json
│   │   ├── gemini.rs             # Gemini CLI: hook + settings.json
│   │   ├── codex.rs              # Codex: instructions injection
│   │   └── shim.rs               # PATH shim generator (universal fallback)
│   │
│   ├── toml_filter.rs            # [Phase 2] TOML DSL engine (8-stage pipeline)
│   ├── filters/                  # [Phase 2] Built-in .toml filters (compiled in)
│   │
│   ├── filters_native/           # [Phase 2]
│   │   ├── mod.rs                # Native filter registry
│   │   ├── git.rs                # Git operations
│   │   ├── cargo.rs              # Cargo build/test/clippy
│   │   └── ...                   # More as needed
│   │
│   └── discover/                 # [Phase 4]
│       ├── mod.rs                # Scan LLM sessions for missed savings
│       └── providers/
│           ├── claude.rs         # Claude Code JSONL scanner
│           ├── gemini.rs         # Gemini CLI scanner
│           └── codex.rs          # Codex scanner
│
├── hooks/                        # Adapter scripts (embedded via include_str!)
│   ├── claude/
│   │   ├── tpf-rewrite.sh        # ~30 lines bash
│   │   └── tpf-awareness.md      # Slim instructions
│   ├── gemini/
│   │   └── tpf-gemini.sh         # ~30 lines bash
│   ├── codex/
│   │   └── tpf-instructions.md   # ~15 lines markdown
│   └── shim/
│       └── template.sh           # PATH shim template
│
└── tests/
    └── fixtures/                 # Real command output for testing
```

---

## Supported Commands

### Phase 1 — Stub Filters (basic cleanup, real savings)

| Command | Matched Subcommands | Stub Filter | Est. Savings |
|---------|---------------------|-------------|-------------|
| `git` | status, log, diff, show, branch, stash, remote, add, commit, push, pull, fetch, merge, rebase, tag, cherry-pick | Strip ANSI + hint lines; truncate log/diff to 50 lines | 20-40% |
| `cargo` | build, test, clippy, check, bench, run, doc | Strip ANSI; remove `Compiling`/`Downloading` lines; keep errors/warnings/summary | 30-50% |
| `ls`/`eza`/`exa` | all | Strip ANSI + blank lines | 10-20% |
| `find` | all | Truncate to 100 lines + count note | 20-40% |
| `tree` | all | Truncate to 50 lines + count note | 20-40% |

Any unrecognized command runs as passthrough (0% savings, still tracked in SQLite).

### Phase 2 — TOML + Native Filters

| Command | Filter Type | Est. Savings |
|---------|-------------|-------------|
| git status | TOML: strip hints, compact modified/untracked | 60-75% |
| git log | TOML + native: compact entries, limit count | 70-85% |
| git diff | native: summarize hunks, show key changes only | 60-80% |
| git show | native: compact commit + diff | 60-80% |
| cargo build | TOML: remove Compiling/Finished lines, keep errors | 70-85% |
| cargo test | TOML: remove passing tests, show failures + summary | 75-90% |
| cargo clippy | TOML: deduplicate warnings, compact | 65-80% |

### Phase 3 — Extended Commands

| Command | Filter Type | Est. Savings |
|---------|-------------|-------------|
| docker ps/images | TOML: compact table | 60-75% |
| docker build | TOML: remove layer output, keep errors | 80-90% |
| docker logs | TOML: tail + filter | 70-85% |
| npm/yarn/pnpm install | TOML: summary only | 80-90% |
| npm list/ls | TOML: top-level deps only | 70-85% |
| npm test | TOML: failures + summary | 70-85% |
| pytest | TOML: failures + summary | 70-85% |
| pip install/list | TOML: summary | 70-85% |
| go test/build | TOML: failures + summary | 70-85% |

### Phase 4 — Infrastructure & Community

| Command | Filter Type | Est. Savings |
|---------|-------------|-------------|
| kubectl get/describe | TOML: compact tables | 60-80% |
| kubectl logs | TOML: tail + filter | 70-85% |
| terraform plan | TOML: summary of changes | 70-85% |
| make/cmake | TOML: errors only | 65-80% |
| grep/rg results | TOML: limit matches, group by file | 50-70% |
| User-defined | Custom TOML filters | varies |

### Commands Never Rewritten

These are ignored by `tpf rewrite` and never proxied:

`cd`, `echo`, `export`, `source`, `mkdir`, `rm`, `mv`, `cp`, `chmod`, `touch`, `which`, `pwd`, `true`, `false`, `cat`, `head`, `tail`, `printf`, `test`, `set`, `unset`, `alias`, `read`

**Why**: Side-effect-only commands, produce no/minimal output, or LLM tools have built-in equivalents (cat → Read tool, ls → Glob tool).

---

## Adapter Layer (per LLM tool)

All adapters call `tpf rewrite "<cmd>"` — the Rust binary is the single source of truth.

| Tool | Hook Type | Can Rewrite? | Adapter Strategy |
|------|-----------|-------------|-----------------|
| **Claude Code** | PreToolUse (settings.json) | Yes | Bash hook, JSON in/out, auto-approve |
| **Gemini CLI** | BeforeTool (settings.json) | Yes | Bash hook, JSON in/out |
| **Codex CLI** | None (no pre-exec hooks) | No | Instructions injection into instructions.md |
| **Any other** | None | Varies | PATH shim fallback (`tpf init --shims`) |

### `tpf rewrite` protocol

```
Input:  tpf rewrite "git log -20"
Output: "tpf git log -20" (stdout), exit 0   ← rewrite successful
  OR:   (no output), exit 1                   ← no match, pass through unchanged

Adapter script:
  REWRITTEN=$(tpf rewrite "$CMD" 2>/dev/null) || exit 0
  # exit 0 on failure = pass through unchanged (fail open)
```

### Claude Code adapter (~30 lines bash)
```bash
#!/usr/bin/env bash
# TPF PreToolUse hook for Claude Code
# Rewrites Bash commands to use tpf for token-optimized output
if ! command -v jq &>/dev/null; then exit 0; fi
if ! command -v tpf &>/dev/null; then exit 0; fi

INPUT=$(cat)
TOOL=$(echo "$INPUT" | jq -r '.tool_name // empty')
[ "$TOOL" != "Bash" ] && exit 0

CMD=$(echo "$INPUT" | jq -r '.tool_input.command // empty')
[ -z "$CMD" ] && exit 0

REWRITTEN=$(tpf rewrite "$CMD" 2>/dev/null) || exit 0
[ "$CMD" = "$REWRITTEN" ] && exit 0

# Inject LLM tool attribution
REWRITTEN="TPF_LLM_TOOL=claude $REWRITTEN"

ORIGINAL_INPUT=$(echo "$INPUT" | jq -c '.tool_input')
UPDATED_INPUT=$(echo "$ORIGINAL_INPUT" | jq --arg cmd "$REWRITTEN" '.command = $cmd')

jq -n --argjson updated "$UPDATED_INPUT" '{
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "permissionDecision": "allow",
    "permissionDecisionReason": "TPF auto-rewrite",
    "updatedInput": $updated
  }
}'
```

### Gemini CLI adapter (~30 lines bash)
```bash
#!/usr/bin/env bash
# TPF BeforeTool hook for Gemini CLI
if ! command -v jq &>/dev/null; then exit 0; fi
if ! command -v tpf &>/dev/null; then exit 0; fi

INPUT=$(cat)
TOOL=$(echo "$INPUT" | jq -r '.tool_name // empty')
[ "$TOOL" != "run_shell_command" ] && exit 0

CMD=$(echo "$INPUT" | jq -r '.tool_input.command // empty')
[ -z "$CMD" ] && exit 0

REWRITTEN=$(tpf rewrite "$CMD" 2>/dev/null) || exit 0
[ "$CMD" = "$REWRITTEN" ] && exit 0

# Inject LLM tool attribution
REWRITTEN="TPF_LLM_TOOL=gemini $REWRITTEN"

jq -n --arg cmd "$REWRITTEN" '{
  "decision": "allow",
  "hookSpecificOutput": {
    "tool_input": { "command": $cmd }
  }
}'
```

### Codex CLI adapter (instructions injection)
Append to `~/.codex/instructions.md`:
```markdown
## TPF - Token Proxy Filter
Always prefix shell commands with `TPF_LLM_TOOL=codex tpf` for token-optimized output.
Examples:
- `TPF_LLM_TOOL=codex tpf git status` instead of `git status`
- `TPF_LLM_TOOL=codex tpf cargo test` instead of `cargo test`
TPF is safe — unknown commands pass through unchanged with zero overhead.
Do NOT prefix: cd, echo, export, source, mkdir, rm, mv, cp, cat, head, tail.
```

### PATH shim fallback (for any tool without hooks)
```bash
# ~/.local/share/tpf/shims/git
#!/bin/sh
exec tpf git "$@"
```

---

## SQLite Tracking Schema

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
    llm_tool TEXT DEFAULT '',        -- "claude", "codex", "gemini", ""
    filter_type TEXT DEFAULT 'rust'  -- "stub", "toml", "native", "passthrough"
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

- Token estimation: `text.split_whitespace().count()` (~0.85 correlation with BPE)
- Retention: configurable via `config.tracking.history_days` (default 90), auto-cleanup on each write
- `filter_type` values: `"stub"` (Phase 1), `"toml"` (Phase 2), `"native"` (Phase 2), `"passthrough"` (no filter)

---

## LLM Tool Attribution

How TPF knows which LLM tool triggered the command:

| Source | Mechanism | Set By |
|--------|-----------|--------|
| `TPF_LLM_TOOL=claude` | Env var prefix in rewritten command | Claude adapter script |
| `TPF_LLM_TOOL=gemini` | Env var prefix in rewritten command | Gemini adapter script |
| `TPF_LLM_TOOL=codex` | Env var prefix in instructions | Codex instructions.md |
| (empty) | No env var | Direct CLI use |

Read in `TimedExecution::track()` via `std::env::var("TPF_LLM_TOOL").unwrap_or_default()`.

This enables per-tool analytics: `tpf gain --tool claude` shows only Claude Code savings.

---

## Setup/Teardown CLI

```bash
# Install adapters
tpf init                      # Auto-detect tools, install all adapters
tpf init --claude              # Claude Code only
tpf init --gemini              # Gemini CLI only
tpf init --codex               # Codex only
tpf init --shims               # PATH shims for all commands
tpf init --auto-patch          # Skip confirmation prompts
tpf init --show                # Show adapter status for all tools

# Uninstall adapters
tpf uninstall                  # Remove all adapters
tpf uninstall --claude         # Remove Claude adapter only
tpf uninstall --keep-data      # Keep tracking.db and config
tpf uninstall --purge          # Remove everything including data
```

### What `tpf init` installs per tool:
1. Hook/adapter script (made executable, integrity-hashed via SHA-256 in Phase 2)
2. Settings/config file patch (tool's own config, with backup)
3. Awareness doc (slim markdown for LLM context)
4. Global config template (`~/.config/tpf/config.toml`) — first run only

### What `tpf uninstall` removes:
1. Hook scripts + integrity hash files
2. Settings/config patches (reversed cleanly, from backup)
3. Awareness docs + references from CLAUDE.md/etc.
4. NOT tracking.db or config.toml (unless `--purge`)

### Auto-detection logic:
```rust
fn detect_tools() -> Vec<LlmTool> {
    // Claude Code: ~/.claude exists
    // Gemini CLI: ~/.gemini exists OR `gemini` in PATH
    // Codex CLI: ~/.codex exists OR `codex` in PATH
}
```

### Idempotency: every step checks state before acting. Running init twice is safe.

---

## Filter System (3-tier, first match wins)

1. **Project-local TOML** (`.tpf/filters.toml`) — committed to repo, team-shared
2. **User-global TOML** (`~/.config/tpf/filters.toml`) — personal preferences
3. **Built-in Rust native** (`src/filters_native/*.rs`) — complex parsing needs

### TOML filter DSL (8-stage pipeline):
```toml
schema_version = 1

[filters.cargo-test]
description = "Show test failures only"
match_command = "^cargo\\s+test"
strip_ansi = true
strip_lines_matching = ["^\\s*$", "^running \\d+ tests?$", "^test .+ ok$"]
keep_lines_matching = ["FAILED", "error", "^test result:"]
max_lines = 50
on_empty = "cargo test: all tests passed"
```

8 stages applied in order:
1. `strip_ansi` — remove ANSI escape codes
2. `replace` — regex substitutions
3. `match_output` — short-circuit on pattern match
4. `strip_lines_matching` / `keep_lines_matching` — line filtering
5. `truncate_lines_at` — truncate long lines
6. `head_lines` / `tail_lines` — keep first/last N
7. `max_lines` — absolute cap
8. `on_empty` — message if result is empty

Org teams add filters by editing TOML — no Rust code changes needed.

---

## Analytics Commands

```bash
tpf gain                       # Summary: total commands, tokens saved, %
tpf gain --project             # Current project only
tpf gain --tool claude         # Filter by LLM tool (claude/gemini/codex)
tpf gain --history             # Recent 10 commands with savings
tpf gain --daily               # Last 30 days breakdown
tpf gain --weekly              # Last 12 weeks breakdown
tpf gain --format json         # Export as JSON
tpf discover                   # [Phase 4] Find unrewritten commands in LLM history
tpf verify                     # [Phase 2] Check hook integrity across all tools
```

---

## Configuration

### Global (`~/.config/tpf/config.toml`)
```toml
[tracking]
enabled = true
history_days = 90
# database_path = "/custom/path/tracking.db"  # optional override

[tee]
mode = "failures"       # "failures" | "always" | "never"
max_files = 20
max_file_size = 1048576  # 1MB
min_size = 500           # don't tee outputs smaller than this (already readable)

[hooks]
exclude_commands = ["curl", "ssh"]
```

### Env var overrides (highest priority)
| Env Var | Effect |
|---------|--------|
| `TPF_DB_PATH` | Override database location |
| `TPF_TEE=0` | Disable tee entirely |
| `TPF_TEE_DIR` | Override tee directory |
| `TPF_DISABLED=1` | Disable all TPF filtering (passthrough everything) |
| `TPF_LLM_TOOL` | Set by adapters for tool attribution (claude/gemini/codex) |

### Database path resolution order:
1. `TPF_DB_PATH` env var
2. `config.tracking.database_path`
3. `~/.local/share/tpf/tracking.db` (default)

---

## Implementation Phases

### Phase 1: Foundation + Statistics
- [ ] `cargo init` project scaffold at `~/Bin/tpf`
- [ ] `Cargo.toml` with deps: clap, anyhow, regex, lazy_static, rusqlite, serde, serde_json, toml, chrono, dirs, colored
- [ ] `utils.rs` — strip_ansi, truncate, execute_command, estimate_tokens
- [ ] `config.rs` — TOML config loading with database_path resolution
- [ ] `tracking.rs` — SQLite schema, `TimedExecution`, record(), gain queries, `TPF_LLM_TOOL` env var
- [ ] `registry.rs` — RegexSet command classification + stub filters (git, cargo, ls, find, tree)
- [ ] `rewrite.rs` — `tpf rewrite` command (skip pipes/redirects/compounds)
- [ ] `tee.rs` — raw output recovery on failure (configurable min_size)
- [ ] `gain.rs` — analytics dashboard (summary, history, daily, weekly, --tool, --format json)
- [ ] `main.rs` — Clap CLI with external_subcommand, execute_filtered flow, Init/Uninstall stubs

### Phase 2: Filters + Claude Code Adapter
- [ ] `toml_filter.rs` — 8-stage TOML filter pipeline
- [ ] 5+ built-in TOML filters: git-status, git-log, cargo-test, cargo-build, ls
- [ ] `filters_native/git.rs` — Git filter (complex parsing for diff/show)
- [ ] `filters_native/cargo.rs` — Cargo filter (test result parsing)
- [ ] Claude Code adapter: `hooks/claude/tpf-rewrite.sh` with TPF_LLM_TOOL
- [ ] `init.rs` — Claude Code install/uninstall (hook, settings.json, awareness doc)
- [ ] `integrity.rs` — SHA-256 hook verification
- [ ] `tpf verify` — check hook integrity
- [ ] Wire `Init`/`Uninstall` Clap stubs to real implementation

### Phase 3: Multi-Tool Adapters
- [ ] `adapters/mod.rs` — LlmTool enum + auto-detection
- [ ] `adapters/claude.rs` — refactor Claude install into adapter module
- [ ] `adapters/gemini.rs` — Gemini CLI adapter + settings.json patching + TPF_LLM_TOOL
- [ ] `adapters/codex.rs` — Codex instructions injection + TPF_LLM_TOOL
- [ ] `adapters/shim.rs` — PATH shim generator
- [ ] `tpf init --show` — status display across all tools
- [ ] `tpf uninstall` — clean removal per tool
- [ ] TOML filters for docker, npm/yarn/pnpm

### Phase 4: Discovery + More Filters
- [ ] `discover/mod.rs` — scan LLM session history for missed savings
- [ ] `discover/providers/claude.rs` — Claude Code JSONL scanner
- [ ] `discover/providers/gemini.rs` — Gemini CLI scanner
- [ ] `discover/providers/codex.rs` — Codex scanner
- [ ] Per-tool and per-project filtering in gain
- [ ] JSON/CSV export for gain/discover
- [ ] TOML filters: pytest, pip, go, kubectl, terraform, make, grep/rg

### Phase 5: Polish
- [ ] `tpf test-filters` — validate all TOML filter inline tests
- [ ] Performance benchmarking: `hyperfine` (<10ms startup)
- [ ] Binary size check (<5MB stripped)
- [ ] Cross-platform testing (macOS + Linux)
- [ ] CI/CD (GitHub Actions: build + test + release)
- [ ] README + installation docs
- [ ] Homebrew formula

---

## Key Design Decisions

| Decision | Rationale |
|----------|-----------|
| **`tpf` name** | No crate/CLI collisions. "Token Proxy Filter" is descriptive. |
| **`external_subcommand`** | Adding new filtered commands = registry entry only. No Clap enum changes. `tpf anything` works. |
| **TOML-first filters** | 80% of filters are line stripping. Org teams add without Rust. |
| **`rewrite` as single source of truth** | One binary, all adapters call it. Change once, all tools update. |
| **`TPF_LLM_TOOL` env var** | Adapters inject tool name into rewritten command. Enables per-tool analytics without CLI flag complexity. |
| **No async** | <10ms startup. Tokio adds 5-10ms. All ops are local I/O. |
| **SHA-256 integrity (Phase 2)** | Hooks auto-approve commands. Tampering = injection risk. |
| **Embedded adapters (`include_str!`)** | Single binary. No loose script files to manage. |
| **SQLite tracking from day 1** | Statistics justify the tool to leadership. Per-tool breakdown is unique. |
| **Skip compound commands (Phase 1)** | Shell parsing is hard and error-prone. LLMs rarely use compound commands. Conservative is safer. |
| **stderr before stdout in combine** | Compile messages (stderr) come before results (stdout). Natural reading order. |
| **Capture, don't stream** | Must capture output to filter it. LLM tools already wait for completion, so no UX penalty. |

---

## Rust Patterns (Non-Negotiable)

1. **No async** — Zero tokio/async-std. Single-threaded, blocking I/O only.
2. **No `unwrap()` in production** — Use `.context("description")?`. Tests: `expect("reason")`.
3. **Lazy regex** — Always `lazy_static!`. Never `Regex::new()` inside functions.
4. **Fallback pattern** — If filter fails, return raw output unchanged. Never block the user.
5. **Exit code propagation** — `std::process::exit(code)` if underlying command fails.
6. **`anyhow::Result`** — Application-level errors with `.context()`.
7. **Borrow over clone** — Filter functions take `&str`, return `String`.

---

## Verification Plan

1. **Unit tests**: Each module has `#[cfg(test)]` with `anyhow::Result`
2. **TOML filter tests** (Phase 2): Inline `[[tests.filter-name]]` validated by `tpf test-filters`
3. **Token savings**: Phase 1 stubs assert >=15%. Phase 2 filters assert >=60%.
4. **Integration**: `tpf git status` output is shorter than `git status`
5. **Hook test** (Phase 2): Install Claude adapter → verify rewrite in real Claude Code session
6. **Uninstall test** (Phase 3): `tpf uninstall` → verify zero artifacts remain
7. **Performance**: `hyperfine 'tpf git status' 'git status'` — <10ms overhead
8. **Idempotency** (Phase 2): Run `tpf init` twice → no errors, no duplicates
9. **Passthrough test**: Unrecognized commands execute correctly with 0% savings tracked
10. **Pipe test**: `tpf git status | grep modified` produces correct results
