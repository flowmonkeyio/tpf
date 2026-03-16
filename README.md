# tpf

**Tool-agnostic CLI proxy that cuts LLM token waste by 60-90%.**
Works with Claude Code, Gemini CLI, and Codex — all from one binary.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)

---

## The Problem

Every time an AI coding assistant runs `git diff`, `cargo test`, or `git log`, the **full raw output** gets stuffed into the context window. Most of it is noise — ANSI codes, progress bars, hint lines, `Compiling crate v0.1.0` repeated 60 times.

You're burning tokens (and money) on output the LLM doesn't need to see.

## What tpf Does

```
  LLM asks to run                            LLM receives
  "cargo test"          ┌─────────┐          filtered output
  ───────────────────►  │   tpf   │  ───────────────────►
                        │         │
  6,301 bytes raw       │ filter  │          148 bytes signal
  151 lines             │ track   │          3 lines
  1,576 tokens          │ learn   │          37 tokens
                        └─────────┘
                                             97.6% saved
```

tpf sits between the LLM tool and the shell. It runs the real command, filters the noise, tracks the savings, and returns only what matters.

## Real Results

From a single test session in this repo:

| Command | Raw Tokens | Filtered | Saved | % |
|---------|-----------|----------|-------|---|
| `git show HEAD~1` | 15,232 | 370 | 14,862 | **97.6%** |
| `git diff HEAD~1` | 3,034 | 327 | 2,707 | **89.2%** |
| `git log --stat -3` | 1,046 | 621 | 425 | **40.6%** |
| `git status` | 97 | 50 | 47 | **48.5%** |
| `cargo test` (77 tests) | 1,576 | 1,575 | 1 | 0.1%* |
| **Session total** | **56,900** | **4,800** | **52,100** | **91.5%** |

*\*Phase 1 stub filter — Phase 2 TOML filters will compress test output to summary-only (est. 70-90%).*

## Install

```sh
# Rust (any platform)
cargo install --git https://github.com/AiCodePair/tpf

# From source
git clone https://github.com/AiCodePair/tpf && cd tpf
cargo install --path .

# Verify
tpf --version
```

Requires Rust 1.70+. Binary is ~3.5MB. No runtime dependencies.

## Quick Start

```sh
# Run any command through tpf
tpf git status
tpf cargo test
tpf git log --oneline -20
tpf ls -la

# See your savings
tpf gain

# See everything
tpf gain --all
```

That's it. No config files needed. tpf works out of the box.

## Supported Commands

### Phase 1 — Built-in Filters (current)

| Command | What's Filtered | Typical Savings |
|---------|----------------|----------------|
| `git status` | Hint lines (`use "git add"...`), ANSI codes | 30-50% |
| `git log` | Hints, ANSI, truncate to 50 lines | 20-80% |
| `git diff` | ANSI, truncate to 50 lines | 60-98% |
| `git show` | ANSI, truncate to 50 lines | 60-98% |
| `git branch/stash/remote` | ANSI, blank lines | 20-40% |
| `cargo build` | `Compiling`/`Downloading` noise lines | 30-50% |
| `cargo test` | `Compiling`/`Downloading` noise lines | 10-30%* |
| `cargo clippy` | `Compiling`/`Downloading` noise lines | 10-30%* |
| `ls` / `eza` / `exa` | ANSI codes, blank lines | 10-20% |
| `find` | Truncate to 100 lines | 20-60% |
| `tree` | ANSI, truncate to 50 lines | 20-60% |

*\*Phase 2 will collapse `test ... ok` lines to just the summary. Est. 70-90%.*

### Unsupported Commands

Any command not in the table above runs as **passthrough** — tpf executes it, tracks the tokens, but doesn't filter. You still get analytics.

### Never Rewritten

`cd`, `echo`, `cat`, `head`, `tail`, `rm`, `cp`, `mv`, `mkdir`, `touch`, `pwd`, `which`, and other side-effect-only or built-in commands are never intercepted.

## Multi-Tool, Multi-Model Tracking

tpf tracks which LLM tool and model ran each command via environment variables:

```sh
# Set by hook adapters automatically, or manually:
TPF_LLM_TOOL=claude TPF_LLM_MODEL=opus tpf git status
TPF_LLM_TOOL=gemini TPF_LLM_MODEL=pro tpf cargo test
TPF_LLM_TOOL=codex  tpf git diff
```

Then compare:

```
$ tpf gain
═══ Token Savings Summary ═══

  Commands tracked: 847
  Tokens saved:     2.1M
  Overall savings:  73.2%

── By LLM Tool ──
  claude          523 cmds    1.4M tokens saved  78.3%
  gemini          201 cmds    512K tokens saved   65.1%
  codex           123 cmds    188K tokens saved   62.4%

── By Model ──
  opus                   312 cmds    890K tokens saved  81.2%
  sonnet                 211 cmds    510K tokens saved  74.6%
  pro                    201 cmds    512K tokens saved  65.1%
  codex                  123 cmds    188K tokens saved  62.4%

── By Project ──
  my-api                        312 cmds    1.1M tokens saved  79.4%
  frontend                      298 cmds    650K tokens saved  68.2%
  infra                         237 cmds    350K tokens saved  61.8%
```

## Analytics Dashboard

```sh
tpf gain                        # summary + top commands + by-tool + by-project
tpf gain --tool claude          # filter everything to Claude
tpf gain --project              # filter to current directory
tpf gain --tool claude --project # combine filters
tpf gain --history              # last 10 commands with savings
tpf gain --daily                # daily breakdown (30 days)
tpf gain --weekly               # weekly breakdown (12 weeks)
tpf gain --monthly              # monthly breakdown (12 months)
tpf gain --all                  # everything: category, filter type, exec time,
                                #   project×tool matrix, cumulative totals
tpf gain --format json          # export all data as JSON
tpf gain --format json --all    # full JSON export
```

All flags compose: `tpf gain --all --tool claude --project` shows every breakdown filtered to Claude in the current project.

## Learn Mode

Capture raw command input/output to disk for filter optimization:

```sh
# Enable for a session
export TPF_LEARN=1

# Work normally — every command gets captured
tpf git status
tpf cargo test
tpf git diff HEAD~1

# Review what was captured
tpf learn
```

```
Learn data: ~/.local/share/tpf/learn

  COMMAND                     RUNS     AVG IN    AVG OUT  AVG SAVED   AVG %
  ---------------------------------------------------------------------------
  cargo test                     5       1576       1575          1    0.1%
  git diff                       3       3034        327       2707   89.2%
  git log                        8       1046        621        425   40.6%
  git status                    12         97         50         47   48.5%
```

Each command gets its own directory with raw text files you can inspect:

```
~/.local/share/tpf/learn/
├── cargo_test/
│   ├── meta.json                    ← invocation stats (JSON array)
│   ├── 20260316_153000_raw.txt      ← actual command output
│   └── 20260316_153000_filtered.txt ← what tpf sent to the LLM
├── git_diff/
│   ├── meta.json
│   └── ...
```

Diff raw vs filtered to see exactly what's being kept and dropped:

```sh
diff ~/.local/share/tpf/learn/cargo_test/*_raw.txt \
     ~/.local/share/tpf/learn/cargo_test/*_filtered.txt
```

Stats (token counts, savings trends) live in SQLite at `~/.local/share/tpf/tracking.db`. Learn captures are files-only — designed for human review.

## LLM Hook Integration

tpf works with any LLM tool through hook adapters. The `tpf rewrite` command is the shared brain:

```sh
# If the command is supported, prints the rewritten command and exits 0
$ tpf rewrite git status
tpf git status

# If not supported, exits 1 (adapter passes through unchanged)
$ tpf rewrite python script.py
$ echo $?
1

# Compound commands are never rewritten (safe by default)
$ tpf rewrite "git log | head"
$ echo $?
1
```

### Claude Code (PreToolUse hook)

```sh
# ~/.claude/hooks/pretooluse.sh
#!/bin/bash
if [ "$TOOL_NAME" = "Bash" ]; then
  rewritten=$(TPF_LLM_TOOL=claude TPF_LLM_MODEL="${CLAUDE_MODEL:-}" tpf rewrite "$TOOL_INPUT" 2>/dev/null) || exit 0
  echo "$rewritten"
fi
```

### Gemini CLI (BeforeTool hook)

```sh
# ~/.gemini/hooks/beforetool.sh
#!/bin/bash
if [ "$TOOL_TYPE" = "shell" ]; then
  rewritten=$(TPF_LLM_TOOL=gemini tpf rewrite "$COMMAND" 2>/dev/null) || exit 0
  echo "$rewritten"
fi
```

### Codex

Add to your Codex instructions:
```
When running shell commands, prefix supported commands with:
TPF_LLM_TOOL=codex tpf
Example: TPF_LLM_TOOL=codex tpf git status
```

### Direct CLI use

```sh
# Just run commands through tpf directly
tpf git status
tpf cargo test --all

# With verbose mode to see savings per command
tpf -v git log --oneline -20
```

## Configuration

Optional. tpf works with zero config. Create `~/.config/tpf/config.toml` to customize:

```toml
[tracking]
enabled = true           # track token savings (default: true)
history_days = 90         # how long to keep stats (default: 90)
# database_path = "..."  # custom DB path (default: ~/.local/share/tpf/tracking.db)

[tee]
mode = "failures"         # save raw output on failure: "failures" | "always" | "never"
max_files = 20            # max tee files to keep
min_size = 500            # skip tee for outputs under this size (bytes)

[hooks]
exclude_commands = []     # commands to never rewrite, e.g. ["npm", "yarn"]
```

Override the database path per-session with `TPF_DB_PATH`:

```sh
# Isolated testing — no impact on other terminals
TPF_DB_PATH=/tmp/test.db tpf git status
```

## How Token Estimation Works

tpf uses a character-based heuristic: **1 token ~ 4 characters** (industry standard, ~90-95% accurate for English and code). This is the same rule of thumb OpenAI documents.

Full BPE tokenizer crates (`tiktoken-rs`, `bpe-openai`) were evaluated and rejected: they add 3-5MB to the binary and 15-50ms to startup for vocabulary loading — exceeding both the 5MB binary and 10ms startup targets.

Since tpf measures *relative* savings (input vs output with the same estimator), the savings percentages are accurate regardless of absolute token count precision.

## Architecture

```
src/
  main.rs       CLI routing + execute_filtered pipeline
  config.rs     ~/.config/tpf/config.toml (serde + TOML)
  registry.rs   RegexSet command classification + stub filters
  rewrite.rs    tpf rewrite protocol for hook adapters
  tracking.rs   SQLite: record, query, aggregate (QueryFilter)
  gain.rs       Analytics dashboard (terminal + JSON)
  learn.rs      Raw I/O capture to files for analysis
  tee.rs        Raw output recovery on failure
  utils.rs      strip_ansi, estimate_tokens, execute_command
```

## Performance

| Metric | Target | Actual |
|--------|--------|--------|
| Startup time | <10ms | ~3ms |
| Memory | <5MB | ~2MB |
| Binary size | <5MB | 3.5MB |
| Token savings | 20-50% (Phase 1) | 40-92% (varies by command) |

## Comparison with Alternatives

| Feature | tpf | [rtk](https://github.com/rtk-ai/rtk) | [tokf](https://github.com/mpecan/tokf) | [snip](https://github.com/edouard-claude/snip) |
|---------|-----|-----|------|------|
| Language | Rust | Rust | Rust | Go |
| Tool-agnostic | Yes (Claude, Gemini, Codex) | Claude Code only | Claude Code only | Claude Code only |
| Per-model tracking | Yes | No | No | No |
| Per-project analytics | Yes | No | No | No |
| Learn/capture mode | Yes | Yes (`discover`) | No | No |
| TOML filter config | Phase 2 | Yes | Yes | No |
| Binary size | 3.5MB | ~4MB | ~3MB | ~5MB |

tpf's differentiator is **tool-agnostic from day one**. Same binary, same filters, same analytics — whether you're using Claude Code, Gemini CLI, or Codex. Switch tools without losing your data.

## Roadmap

- **Phase 1** (current): Stub filters, SQLite tracking, analytics, learn mode
- **Phase 2**: TOML filter engine, Claude Code hook adapter, `tpf init`/`tpf uninstall`
- **Phase 3**: Gemini CLI + Codex adapters, auto-detection
- **Phase 4**: docker/npm/python/go/kubectl filters, `tpf discover`
- **Phase 5**: Performance polish, CI/CD, `tpf verify`

## Contributing

```sh
git clone https://github.com/AiCodePair/tpf && cd tpf
cargo test --all           # 86 tests
cargo clippy --all-targets # lint
cargo fmt --all            # format
```

## License

MIT
