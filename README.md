# tpf

**Token Proxy Filter** — an AI-native CLI proxy that learns your project's command patterns and cuts LLM token waste by 60-99%.

Tool-agnostic. Per-project. Self-improving.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)

---

## The Problem

Every time an AI coding assistant runs `git diff`, `cargo test`, or `rg`, the **full raw output** gets stuffed into the context window. Most of it is noise — ANSI codes, progress bars, compile lines, verbose logs. You're burning tokens (and money) on output the LLM doesn't need.

The harder problem: every project is different. A monorepo's test output looks nothing like a microservice's. Static filters can't keep up.

## What tpf Does

```
                          +-------------------------------------+
  LLM runs                |                 tpf                 |   LLM receives
  rg "error|failed"       |                                     |   clean signal
  in 500K-line log        |  +-------+   +-------+   +-------+  |
  ----------------------> |  |filter |   | track |   | learn |  | ----------------->
                          |  |recipes|   |per-cmd|   |  AI   |  |
  5.2 MB raw              |  +-------+   +-------+   +-------+  |   30 KB signal
  1.3M tokens             |                                     |   7.5K tokens
                          +------------------+------------------+
                          |                  |                     99.4% saved
                          |  learns & improves
                          +------------------+
```

tpf sits between the LLM tool and the shell. It filters noise, tracks savings per command and project, and captures output for AI-assisted filter generation. The more you use it, the better it gets.

### Not a hardcoded solution

tpf ships with built-in filters for common commands (git, cargo, ls, find, tree), but the real power is **TOML recipes** — project-specific filters you create or let AI generate. Each project gets its own recipes, tuned to its output patterns.

```
tpf analyze --ai --project my-api    # AI examines your command history
                                      # and generates optimized filters
```

Works with **Claude Code**, **Gemini CLI**, and **Codex** — same binary, same filters, same analytics. Switch tools without losing your data.

## Real-World Results

From 5 days of production use across a TypeScript/Go monorepo — 12,782 commands tracked across Claude Code and Codex agents:

**Overall: 21M tokens saved out of 42.6M total (49.4%)**

### Top Commands by Savings

| Command | Runs | Input Tokens | Saved | Savings |
|---------|-----:|-------------:|------:|--------:|
| `rg` (log/code search) | 2,218 | 19.7M | 17.5M | **89.2%** |
| `git diff` | 208 | 1.3M | 1.2M | **91.7%** |
| `go test` | 195 | 2.8M | 2.0M | **72.0%** |
| `git status` | 75 | 115K | 68K | **59.3%** |
| `jest` | 35 | 73K | 40K | **54.0%** |
| `yarn nx` (monorepo tasks) | 16 | 25K | 13K | **53.5%** |
| `tsc` (typecheck) | 2 | 42K | 41K | **96.3%** |
| `git show` | 13 | 42K | 36K | **87.0%** |

### By LLM Tool

| Tool | Commands | Input Tokens | Saved | Savings |
|------|-------:|-------------:|------:|--------:|
| Codex | 12,514 | 42.3M | 21.0M | **49.6%** |
| Claude Code | 305 | 268K | 48K | **17.9%** |

### Production log debugging: 98.6% savings

The biggest win was production incident investigation. Agents used `rg` to search large JSONL log files (500K+ lines each) — pattern matching across error codes, operation names, and status fields.

| Scenario | Commands | Input Tokens | Saved | Savings |
|----------|--------:|-------------:|------:|--------:|
| Log search (`rg` on production logs) | 44 | 12.9M | 12.7M | **98.6%** |

A single `rg` across a large log file hits the 5MB output cap — 1.3M tokens dumped into context. tpf's recipe truncates to the matched lines only. Over a 2-day investigation, that's **12.7M tokens saved** from log searches alone.

### What the data shows

- **`rg` is the biggest win.** AI agents grep large log files and codebases constantly. Without filtering, a single `rg` across a 500K-line log dumps 5MB into context. tpf's recipe caps it to the relevant matches.
- **`git diff` saves 92%.** Agents run diffs across many files — most of the output is unchanged context lines the LLM doesn't need.
- **`go test` saves 72%.** Hundreds of `Compiling`/`Running` lines stripped to just pass/fail summaries.
- **Commands without recipes still get tracked.** `sed`, `nl`, `awk` show 0% savings — they're passthrough today. Each is a recipe opportunity the AI analyzer can target.

## Install

```sh
# From source
git clone https://github.com/flowmonkeyio/tpf && cd tpf
cargo install --path .

# Or directly from git
cargo install --git https://github.com/flowmonkeyio/tpf

# Verify
tpf --version
```

Requires Rust 1.70+. Binary is ~3.5MB. No runtime dependencies.

## Quick Start

```sh
# Set up hooks + starter recipes
tpf init

# Run any command through tpf
tpf git status
tpf cargo test
tpf git log --oneline -20

# Quick savings check
tpf summary

# Top token-hungry commands
tpf top

# Full analytics dashboard
tpf gain

# Print agent instructions (any LLM can run this to learn tpf)
tpf guide
```

`tpf init` creates hook adapters for your LLM tools and writes starter recipes to `~/.config/tpf/recipes/` covering git, test runners, and rg out of the box.

That's it. No config files needed. tpf works out of the box.

## How It Works

tpf has two entry points that funnel through the same filtering engine:

**Hook adapters** (Claude/Gemini) — intercept commands before execution, rewrite them to go through tpf:
```
LLM tool → hook script → tpf rewrite "cmd" → tpf <cmd>
```

**Direct execution** — run any command through tpf manually:
```
tpf <cmd> → execute → filter → track → output
```

### Filter Cascade

Three levels, first match wins:

1. **Recipe** (TOML filters) — user-defined, project-scoped or global
2. **Stub filter** — built-in for common commands (git, cargo, ls, find, tree)
3. **Passthrough** — output returned unchanged, still tracked

### Pipeline Support

For piped commands, tpf uses `TPF_PIPE` to keep exact argv on the first command while piping output through the rest:

```sh
# Hook rewrites: git log | head -20
# Into:
TPF_PIPE='head -20' tpf git log

# Your args pass through exactly — no extra shell quoting layer
TPF_PIPE='grep -E "PASS|FAIL"' tpf cargo test
```

The first command gets exact argv via `Command::new()` (no `sh -c`). The pipe part runs separately. This avoids the quoting pain that would come from wrapping everything in `sh -c '...'`.

When piped, recipe filtering is skipped — the agent already shaped the output with the pipe.

### Stdin Filtering

Filter arbitrary text through the recipe pipeline without running a command. Useful for LLM integrators routing prompt text or log dumps through tpf:

```sh
echo "$prompt_text" | tpf filter --cmd jest --tool phalanx -v
# stdout: filtered text
# stderr: tpf filter: 2356 tokens in, 2148 tokens out, 208 saved (8.8%)
```

The `--cmd` flag controls recipe matching (e.g. `--cmd jest` matches recipes with `match_command = "^jest"`). Same filter cascade as command output — no hardcoded compression, just recipes.

## MCP Server (Claude Code)

tpf includes an MCP server with three tools that reduce file read and search tokens:

| Tool | Purpose | Savings | When to use |
|------|---------|---------|-------------|
| `tpf_context` | Compressed file read (strips comments, docstrings, types, whitespace) | 40-70% | Exploring code you won't edit |
| `tpf_skeleton` | Ultra-compressed read (signatures only, bodies replaced) | 70-90% | Understanding module API surface |
| `tpf_search` | Compressed grep results | 30-60% | Exploratory searches across codebase |

All three are **read-only** — never use them for files you plan to edit (use the built-in `Read` tool for that).

```sh
cd mcp-server && npm install
```

Add to your project's `.mcp.json`:

```json
{
  "mcpServers": {
    "tpf": {
      "command": "node",
      "args": ["/path/to/tpf/mcp-server/index.js"]
    }
  }
}
```

### Language-aware compression

The MCP server routes files by extension to language-specific recipes:

| Extensions | Recipe | What's stripped |
|------------|--------|----------------|
| `.js/.ts/.tsx/.jsx` | `code-js` | Comments, JSDoc, console.log, Tailwind classes, SVGs, TS interfaces, base64 |
| `.py` | `code-py` | `#` comments, docstrings, type hints, print/logger/assert |
| `.rs` | `code-rs` | Doc comments, block comments, long panic/assert messages |
| `.md/.json/.yaml/.toml` | `doc-compress` | Markdown formatting, table separators, whitespace |
| Other code | `code-generic` | `//` and `#` comments, block comments, indentation |

### Skeletonization

`tpf_skeleton` goes further than minification — it uses **esbuild** (JS/TS) and **Python's ast module** (Python) to strip function bodies entirely, leaving only signatures:

```
// Input (auth.ts)                    // Output (tpf_skeleton)
export async function login(          export async function login(
  user: string,                         user: string,
  pass: string                          pass: string
): Promise<Session> {                 ): Promise<Session> { /* ... */ }
  const hash = await bcrypt...
  const session = db.create...        export function logout(
  return session;                       token: string
}                                     ) { /* ... */ }
```

Add the [agent prompt](#agent-prompt) to your `CLAUDE.md` to teach agents when to use each tool. See [mcp-server/README.md](mcp-server/README.md) for setup details.

## Supported Commands

### Built-in Filters

| Command | What's Filtered | Typical Savings |
|---------|----------------|----------------|
| `git status` | Hint lines, ANSI codes | 30-50% |
| `git log/diff/show` | ANSI, truncate to 50 lines | 60-98% |
| `git branch/stash/remote` | ANSI, blank lines | 20-40% |
| `cargo build/test/clippy` | `Compiling`/`Downloading` noise | 10-50% |
| `ls` / `eza` / `exa` | ANSI codes, blank lines | 10-20% |
| `find` | Truncate to 100 lines | 20-60% |
| `tree` | ANSI, truncate to 50 lines | 20-60% |

### TOML Recipes

For deeper filtering, create recipes in `~/.config/tpf/recipes/`:

```toml
schema_version = 1

[[recipes]]
name = "cargo-test-summary"
match_command = "^cargo test"

[recipes.filter]
strip_ansi = true
remove_lines = ["^\\s+Compiling", "^\\s+Downloading", "^\\s+Running"]
keep_lines = ["^test result", "^error", "^failures", "FAILED"]
remove_blank_lines = true
max_lines = 80
lines_from = "tail"
on_empty = "(all tests passed, no output after filtering)"
truncation_hint = "{total_lines} lines of test output, showing last {shown_lines}"
```

Recipe pipeline (always in this order):
1. `strip_ansi` — remove ANSI escape codes
2. `remove_lines` — drop lines matching any regex
3. `keep_lines` — keep only lines matching at least one regex
4. `replace` — regex substitution within each line
5. `multiline_replace` — regex substitution on full text (spans newlines, auto `(?s)`)
6. `remove_blank_lines` — collapse consecutive blank lines
7. `max_lines` — truncate (head/tail/both via `lines_from`)
8. `on_empty` — fallback message if result is empty

Project-scoped recipes use `match_project`:
```toml
[[recipes]]
name = "jest-summary"
match_command = "^jest|node_modules/.bin/jest"
match_project = "my-frontend"
```

### Passthrough

Any command not matched by a recipe or built-in filter runs as passthrough — tpf executes it, tracks the tokens, but doesn't modify output. You still get analytics.

### Never Rewritten

`cd`, `echo`, `cat`, `head`, `tail`, `rm`, `cp`, `mv`, `mkdir`, `touch`, `pwd`, `which`, and other side-effect-only or built-in commands are never intercepted.

## AI-Assisted Recipe Generation

tpf can analyze your command history and generate recipes using Claude.

> **Requires [Claude Code](https://docs.anthropic.com/claude-code) installed locally.** The `tpf analyze --ai` command invokes the `claude` CLI to generate recipes. Without it, you can still write recipes manually or use `tpf analyze` (no `--ai`) to identify high-waste commands.

```sh
# Enable learn mode to capture samples
tpf learn on

# Work normally — samples are captured silently
tpf cargo test
tpf git log --oneline -20

# Analyze opportunities (which commands waste the most tokens)
tpf analyze

# Generate recipes with AI (batch mode — prints recipe to stdout)
tpf analyze --ai --save

# Interactive mode — opens a Claude chat session to iterate on recipes
tpf analyze --ai

# Target a specific command or project
tpf analyze --ai --cmd "cargo test" --project my-api

# Test recipes against captured samples (no AI needed)
tpf analyze --dry-run "cargo test"
tpf analyze --dry-run "cargo test" --project my-api
```

In interactive mode (`--ai` without `--save`), Claude launches as a chat session with your command data pre-loaded. You can iterate on the recipe, and Claude saves it via `tpf recipe-install` when you're satisfied.

## Analytics

### Quick views

```sh
tpf summary                     # compact: all time + last 24h + last hour
tpf summary --watch             # live refresh every 10s
tpf summary --watch --interval 5  # refresh every 5s
tpf top                         # top 10 commands by token spend
tpf top --limit 20              # top 20
```

### Full dashboard

```sh
tpf gain                        # summary + top patterns + by-tool + by-project
tpf gain --tool claude          # filter to Claude
tpf gain --project              # filter to current directory
tpf gain --history              # last 10 commands with savings
tpf gain --daily                # daily breakdown (30 days)
tpf gain --weekly               # weekly breakdown (12 weeks)
tpf gain --monthly              # monthly breakdown (12 months)
tpf gain --all                  # everything: category, filter type, exec time,
                                #   project x tool matrix, cumulative totals
tpf gain --format json          # export all data as JSON
```

The dashboard groups by **pipeline pattern** — `git log`, `git log | head`, `cargo test | grep FAIL` are separate entries. A two-level table shows the pattern with aggregate stats, then individual command variants underneath.

All flags compose: `tpf gain --all --tool claude --project` shows every breakdown filtered to Claude in the current project.

## Multi-Tool, Multi-Model Tracking

tpf tracks which LLM tool and model ran each command:

```sh
# Set automatically by hook adapters (tpf init)
# Or manually:
TPF_LLM_TOOL=claude TPF_LLM_MODEL=opus tpf git status
```

The dashboard breaks down savings by tool and model so you can compare token efficiency across your LLM tools.

## LLM Hook Integration

### Automated Setup

```sh
tpf init                    # detect and set up all installed tools
tpf init --tool claude      # set up Claude Code only
tpf init --tool codex       # set up Codex only
tpf uninstall               # remove all hooks
tpf uninstall --tool claude # remove Claude hooks only
```

`tpf init` detects installed tools (`~/.claude/`, `~/.gemini/`, `~/.codex/`), writes hook scripts, configures settings files, and creates starter recipes in `~/.config/tpf/recipes/`. `tpf uninstall` cleanly removes only the TPF hooks — your other hooks, settings, and recipes are preserved.

### Agent Instructions

Any LLM agent can learn how to use tpf by running one command:

```sh
tpf guide
```

This prints complete usage instructions covering prefixing, piping, chaining, stdin filtering, recipes, learn mode, and analytics. Add `tpf guide` to your project's CLAUDE.md or AGENTS.md, or let the agent call it directly.

### How Hooks Work

The `tpf rewrite` command is the shared brain for all adapters:

```sh
$ tpf rewrite "git status"
tpf git status                              # simple command

$ tpf rewrite "git log | head"
TPF_PIPE='head' tpf git log                 # piped: TPF_PIPE for exact argv

$ tpf rewrite "source .env && psql db"
source .env && tpf psql db                  # chain: rewrite each segment

$ tpf rewrite "git log > out.txt"
# exit 1 — dangerous operators rejected
```

Hook scripts call `tpf rewrite`, get back the rewritten command (or exit 1 for passthrough), and inject it into the LLM tool's execution.

### Fallback: tpf exec

For commands where `TPF_PIPE` doesn't apply (e.g., sudo + pipe), or when you need full shell interpretation:

```sh
tpf exec 'sudo git log | head'
```

`tpf exec` runs the entire string through `sh -c` and captures the final output. Recipe filtering is skipped for piped/exec commands since the pipeline already shapes the output.

## Configuration

Optional. tpf works with zero config. Create `~/.config/tpf/config.toml` to customize:

```toml
[tracking]
enabled = true            # track token savings (default: true)
history_days = 90         # how long to keep stats (default: 90)
# database_path = "..."  # custom DB path (default: ~/.local/share/tpf/tracking.db)

[tee]
mode = "failures"         # save raw output on failure: "failures" | "always" | "never"
max_files = 20            # max tee files to keep
min_size = 500            # skip tee for outputs under this size (bytes)

[hooks]
exclude_commands = []     # commands to never rewrite, e.g. ["npm", "yarn"]

[learn]
enabled = false           # persistent learn mode (default: false, use tpf learn on/off)
```

Override the database path per-session:
```sh
TPF_DB_PATH=/tmp/test.db tpf git status
```

## Agent Prompt

Copy this block into your project's `CLAUDE.md`, `AGENTS.md`, or equivalent. Remove the MCP section if you haven't set up the MCP server.

````markdown
## tpf — Token Proxy Filter

tpf is installed as a CLI proxy and MCP server that compresses command output and file reads before they enter your context window. 40-90% token savings.

### Reading files (MCP tools)

Three tools, pick based on intent:

| Tool | Use when | Saves |
|------|----------|-------|
| `tpf_context` | Exploring code you WON'T edit — strips comments, docstrings, types | 40-70% |
| `tpf_skeleton` | Understanding API surface — shows only signatures, no bodies | 70-90% |
| `Read` (built-in) | You WILL edit the file — Edit needs exact original content | 0% |

**Decision rule:** Will you Edit this file? → `Read`. Need implementation details? → `tpf_context`. Just need to know what functions/classes exist? → `tpf_skeleton`.

`tpf_search` is available for exploratory grep searches with compressed results.

### Running commands (CLI)

Prefix with `tpf`: `tpf git status`, `tpf cargo test`, `tpf ls -la`.
Never prefix: cd, echo, cat, head, tail, mkdir, rm, mv, cp, chmod, pwd, export, source, touch, which, true, false.

**Pipes:** `TPF_PIPE='head -20' tpf git log --oneline`. Recipe filtering is skipped — the pipe already shapes output.

**Chains:** Prefix each: `source .env && tpf psql "$DB" -c "SELECT *"`.

**Don't prefix:** redirections (>, <), || , &, $(), backticks.

### Quick analytics

`tpf summary` — compact savings overview (all time + last 24h + last hour).
`tpf top` — top 10 commands by token spend.
`tpf gain` — full analytics dashboard.

### Truncated output

tpf may truncate. Failed commands save full output to a tee file — path shown in the error hint.
````

## Architecture

```
src/
  main.rs       CLI routing, execute_filtered, execute_shell_pipeline, process_output
  config.rs     ~/.config/tpf/config.toml (serde + TOML defaults)
  registry.rs   RegexSet command classification + stub filters + rewrite logic
  rewrite.rs    tpf rewrite entry point (hook adapter protocol)
  tracking.rs   SQLite: record, query, aggregate, pipeline patterns
  recipes.rs    TOML recipe engine: load, match, 8-step filter pipeline (incl. multiline_replace)
  gain.rs       Analytics dashboard (terminal tables + JSON export)
  analyze.rs    Opportunity detection + AI recipe generation via Claude
  learn.rs      Raw I/O capture to files for analysis
  setup.rs      Hook installation: Claude/Gemini/Codex adapters
  status.rs     Quick status dashboard (default command)
  tee.rs        Raw output recovery on failure
  utils.rs      strip_ansi, estimate_tokens, execute_command, shell_quote,
                extract_pipeline_pattern, resolve_project_root
```

## Performance

| Metric | Target | Actual |
|--------|--------|--------|
| Startup time | <10ms | ~3ms |
| Memory | <5MB | ~2MB |
| Binary size | <5MB | 3.5MB |
| Token savings (built-in) | 20-50% | 40-98% |
| Token savings (recipes) | 60-90% | 70-99% |

## Token Estimation

tpf uses **1 token ~ 4 characters** (industry standard, ~90-95% accurate for English and code). Full BPE tokenizers were evaluated and rejected: they add 3-5MB to the binary and 15-50ms to startup.

Since tpf measures *relative* savings (input vs output with the same estimator), savings percentages are accurate regardless of absolute token count precision.

## Contributing

```sh
git clone https://github.com/flowmonkeyio/tpf && cd tpf
cargo test --all           # 247 tests
cargo clippy --all-targets # lint
cargo fmt --all            # format
```

## License

MIT
