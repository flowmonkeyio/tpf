# tpf — Installation & Integration Guide

How to install tpf's CLI hook and MCP server for a Claude Code project.

## Example Paths

| Component | Path |
|-----------|------|
| tpf binary | `/absolute/path/to/tpf` |
| tpf source | `/absolute/path/to/tpf-source` |
| MCP server | `/absolute/path/to/tpf-source/mcp-server/index.js` |
| Recipes | `~/.config/tpf/recipes/` |
| Tracking DB | `~/.local/share/tpf/tracking.db` |
| Hook script | `~/.claude/hooks/tpf-rewrite.sh` |

## Prerequisites

```sh
# 1. Install tpf (Rust CLI)
git clone https://github.com/flowmonkeyio/tpf && cd tpf
cargo install --path .

# 2. Install MCP server dependencies
cd mcp-server && npm install
```

## Part 1: CLI Hook

The CLI hook intercepts Bash commands Claude Code runs and routes them through tpf automatically.

### Install

```sh
tpf init --tool claude
```

This creates:
- `~/.claude/hooks/tpf-rewrite.sh`
- `~/.claude/settings.json` with a `PreToolUse` hook
- starter recipes in `~/.config/tpf/recipes/`

### Verify

```sh
tpf gain
```

### What It Does

Every Bash command goes through `tpf rewrite`:
- `git status` -> `TPF_LLM_TOOL=claude tpf git status`
- `echo hello` -> unchanged
- `git log | head` -> `TPF_LLM_TOOL=claude TPF_PIPE='head' tpf git log`

Savings are usually 10-50% on shell output and can reach much higher on large diffs, logs, and test runs.

## Part 2: MCP Server

The MCP server gives agents both exact-slice and aggressively compressed read/search tools.

### Install

Add `.mcp.json` to your project root:

```json
{
  "mcpServers": {
    "tpf": {
      "command": "node",
      "args": ["/absolute/path/to/tpf-source/mcp-server/index.js"],
      "env": {
        "TPF_PATH": "/absolute/path/to/tpf"
      }
    }
  }
}
```

`TPF_PATH` is optional. The server auto-detects `tpf` via `which tpf` or `~/.cargo/bin/tpf`.

To find the right paths on your machine:

```sh
echo "tpf binary: $(which tpf)"
echo "mcp server: $(find ~ -path '*/tpf/mcp-server/index.js' 2>/dev/null | head -1)"
```

Restart your IDE after adding the config.

### Prompt To Add To `CLAUDE.md`

````markdown
## tpf — Token Proxy Filter

tpf is installed as a CLI proxy and MCP server that compresses command output and file reads before they enter your context window. 40-90% token savings.

**Reading files:** Use `tpf read /path --offset N --limit M --numbered` for exact-slice CLI exploration. In MCP, use `tpf_read` for the same exact-slice behavior, `tpf_context` for compressed implementation details, and `tpf_skeleton` when you only need signatures. Use the built-in `Read` tool only when you will immediately `Edit` that file.
If tpf returns a `[detail: tpf detail art_...]` hint, use `tpf detail <handle>` or `tpf_detail` (MCP) to recover the full stored slice.

Five MCP tools, pick based on intent:

| Tool | Use when | Saves |
|------|----------|-------|
| `tpf_read` | Exact-slice read-only exploration | recipe-dependent |
| `tpf_detail` | Recover full stored content for a prior handle | n/a |
| `tpf_context` | Exploring code you WON'T edit — strips comments, docstrings, types | 40-70% |
| `tpf_skeleton` | Understanding API surface — shows only signatures, no bodies | 70-90% |
| `Read` (built-in) | You WILL edit the file — Edit needs exact original content | 0% |

**Decision rule:** Will you Edit this file? -> `Read`. Need an exact slice without editing? -> `tpf_read`. Need implementation details? -> `tpf_context`. Just need to know what functions/classes exist? -> `tpf_skeleton`.

`tpf_search` is available for exploratory grep searches with compressed results.

### Running commands (CLI)

Prefix with `tpf`: `tpf git status`, `tpf cargo test`, `tpf ls -la`.
Never prefix: cd, echo, cat, head, tail, mkdir, rm, mv, cp, chmod, pwd, export, source, touch, which, true, false.

**Pipes:** `TPF_PIPE='head -20' tpf git log --oneline`.

**Chains:** Prefix each: `source .env && tpf psql "$DB" -c "SELECT *"`.

**Don't prefix:** redirections (>, <), ||, &, $(), backticks.
````

### Verify

After restart:
- ask Claude to use `tpf_read` or `tpf_context` on a file
- ask Claude to use `tpf_search`
- check `tpf gain --history`

### Tool Reference

| Tool | Parameters | Savings | Use case |
|------|------------|---------|----------|
| `tpf_read` | `file_path`, `offset?`, `limit?` | recipe-dependent | Exact-slice read with reread/detail support |
| `tpf_detail` | `handle` | n/a | Recover stored content |
| `tpf_context` | `file_path`, `offset?`, `limit?` | 40-70% | Read code/docs with compression |
| `tpf_skeleton` | `file_path` | 70-90% | Signatures only |
| `tpf_search` | `pattern`, `path?`, `glob?`, `max_results?` | 30-60% | Compressed search |

### Routing Notes

- `tpf_read` uses the Rust CLI read path directly.
- `tpf_context` routes file slices through synthetic commands like `read-code-js` and `read-doc`.
- `tpf_skeleton` collapses bodies before filtering.
- `tpf_search` uses `rg` when available and falls back to `grep`.

## Recipes

Recipes live in `~/.config/tpf/recipes/*.toml`.

```sh
tpf recipes
tpf recipes --validate
tpf analyze
tpf analyze --ai
```

## Monitoring

```sh
tpf summary
tpf summary --watch
tpf gain --top
tpf gain
tpf gain --history
tpf gain --tool claude
```

## Troubleshooting

**MCP tools don't appear after IDE restart:**
- Check `.mcp.json` is in the project root.
- Verify the `index.js` path is absolute.
- Run `node /path/to/tpf/mcp-server/index.js` manually; it should wait on stdin.
- Check IDE MCP logs for startup errors.

**CLI hook not intercepting commands:**
- Re-run `tpf init --tool claude`.
- Check `~/.claude/settings.json` for a `PreToolUse` hook.
- Check `~/.claude/hooks/tpf-rewrite.sh` exists and is executable.

**0% savings on commands:**
- Run `tpf recipes`.
- Test manually with `echo "test content" | tpf filter --source-cmd read-code-js -v`.
- Check for recipe conflicts; project-scoped recipes match first.

**Agent ignores tpf tools:**
- `CLAUDE.md` must be in the project root.
- Existing sessions may need to be restarted to pick up the prompt change.
