//! Agent-facing usage guide - printed by `tpf guide`.

pub const AGENT_GUIDE: &str = r#"# TPF (Token Proxy Filter) - Agent Instructions

TPF intercepts command output and strips noise before it reaches your context window.
Your arguments pass through exactly by default - no quoting changes, no extra shell layer.
Child `stdin` (including pipes and heredocs such as `tpf python3 - << 'EOF'`) passes straight through to the child process.
If a project explicitly enables execution-shaping profiles in `config.toml`, selected direct commands may run through machine-friendly variants instead.

## Prefix commands with tpf

```
tpf git status
tpf cargo test
tpf rg "pattern" src/
tpf psql "$DATABASE_URL" -c "SELECT count(*) FROM users"
```

## Never prefix these

cd, echo, cat, head, tail, mkdir, rm, mv, cp, chmod, pwd, export, source,
set, unset, alias, read, printf, test, true, false, which, touch.

## Piped commands - use TPF_PIPE

Set `TPF_PIPE` with the pipe part. First command keeps exact argv.

```
TPF_PIPE='head -20' tpf git log --oneline
TPF_PIPE='grep FAILED' tpf cargo test
TPF_PIPE='grep -E "PASS|FAIL" | tail -5' tpf psql "$DB" -f query.sql
```

## Chained commands (&&, ;)

Prefix each separately. Skip ignored commands.

```
source .env && tpf psql "$DB" -c "SELECT *"
cd /tmp && tpf git status
tpf cargo fmt && tpf cargo test
```

## Do NOT prefix

Redirections (>, <), logical OR (||), background (&), subshells ($(), backticks).

## Raw bypass and JSON passthrough

Valid JSON objects, JSON arrays, and multi-line NDJSON payloads are automatically detected and passed through untouched (`passthrough:json` / `piped:json`) so sampling never corrupts structured stdout.

To explicitly disable filtering and line sampling for a single invocation, pass `--raw` before the command (or set `TPF_RAW=1`):

```
tpf --raw python3 script.py
tpf filter --raw --source-cmd "cargo test"
tpf read src/main.rs --offset 1 --limit 80 --raw
```

## Sandboxed shells and custom paths

When running inside a sandboxed shell where `$HOME` is isolated, set `TPF_HOME` (or `TPF_CONFIG_DIR` and `TPF_DATA_DIR`) instead of overriding `$HOME` so child `git` and `python` processes keep their normal environment:

```
TPF_HOME="/Users/you" tpf git status
TPF_CONFIG_DIR="/path/to/config" TPF_DATA_DIR="/path/to/data" tpf git diff
```

## Interactive approvals that require a real TTY

Normal `tpf ...` runs now automatically retry in passthrough TTY mode when a tool
emits a Guardrail-style TTY-required approval hint.

If you already know the command will prompt on the terminal directly
(for example, the first Guardrail approval run that creates a manifest),
you can still force the mode explicitly:

```
tpf --passthrough-tty node src/cli.js workflow run ...
```

That mode inherits stdin/stdout/stderr and disables filtering and execution-shaping.
Use it only for the initial interactive approval step. Once the manifest exists,
go back to normal `tpf ...` runs so output can be filtered again.
Do not combine it with `TPF_PIPE`.

## Filter text from stdin

Pipe arbitrary text through the recipe pipeline:

```
echo "$text" | tpf filter --source-cmd "cargo test" --route prompt-compress --kind test --tool claude -v
```

`--cmd` still works as a legacy alias, but `--source-cmd` is preferred because it
lets tpf match recipes against the real upstream command.

## Read-only file exploration

Prefer `tpf read` over `sed -n`, `nl`, or `cat -n` when you want to inspect a file without editing it:

```
tpf read src/main.rs --offset 120 --limit 40 --numbered
```

Use the built-in `Read` tool only when you will immediately edit the file and need exact raw content.
If a read returns `[detail: tpf detail art_...]`, use `tpf detail <handle>` to recover the full stored slice.

## Fallback: tpf exec

For commands needing full shell interpretation (sudo + pipe):

```
tpf exec 'sudo git log | head'
```

## Understanding filtered output

TPF may truncate or sample output. Whenever non-passthrough truncation, sampling, or recipe filtering omits content, TPF persists the raw output and emits a `[detail: tpf detail art_...]` handle so you can inspect omitted lines via `tpf detail <handle>`. Failed commands also save full raw output to disk.

## Recipes

Recipes are TOML filters in `~/.config/tpf/recipes/`. They match commands by regex
and apply a pipeline in this order: strip_ansi, remove_lines, keep_lines, replace,
structured transforms (stats/json), remove_blank_lines, max_lines, on_empty.

```
tpf recipes              # list active recipes
tpf recipes --validate   # check regex patterns
tpf analyze              # find commands wasting tokens
tpf analyze --ai         # generate recipes with Claude
tpf analyze --ai --save  # generate and save directly
tpf analyze --dry-run "cargo test"  # test recipes against samples
```

## Learn mode

Silently captures raw/filtered output for recipe development:

```
tpf learn on     # enable
tpf learn off    # disable
```

## Analytics

```
tpf gain                 # savings dashboard
tpf gain --tool claude   # filter by tool
tpf gain --project       # filter to current directory
tpf gain --all           # full breakdown
```
"#;
