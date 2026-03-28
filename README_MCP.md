# tpf — Installation & Integration Guide

How to install tpf's CLI hook and MCP server for any project using Claude Code.

## Current paths (this machine)

| Component | Path |
|-----------|------|
| tpf binary | `/Users/adilevinshtein/.cargo/bin/tpf` |
| tpf source | `/Users/adilevinshtein/Documents/dev/tpf` |
| MCP server | `/Users/adilevinshtein/Documents/dev/tpf/mcp-server/index.js` |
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

## Part 1: CLI Hook (Bash command compression)

The CLI hook intercepts every Bash command Claude Code runs and routes it through tpf for filtering. Automatic — no agent awareness needed.

### Install

```sh
tpf init --tool claude
```

This creates:
- `~/.claude/hooks/tpf-rewrite.sh` — hook script that rewrites commands
- `~/.claude/settings.json` — `PreToolUse` hook entry for Bash commands
- `~/.config/tpf/recipes/` — starter recipes (git, test runners, rg)

### Verify

```sh
tpf gain    # should show tracked commands after a few Bash calls
```

### What it does

Every Bash command goes through `tpf rewrite`:
- `git status` → `TPF_LLM_TOOL=claude tpf git status` (filtered output)
- `echo hello` → unchanged (ignored commands pass through)
- `git log | head` → `TPF_LLM_TOOL=claude TPF_PIPE='head' tpf git log`

The hook is transparent — agents don't know tpf exists. Output just arrives cleaner and shorter.

### Savings: 10-50% on shell output (up to 99% on large diffs/logs)

## Part 2: MCP Server (file read + search compression)

The MCP server provides three tools that agents must explicitly choose to use. Requires a CLAUDE.md prompt to teach agents when to use them.

### Install

**Step 1:** Add `.mcp.json` to your project root:

```json
{
  "mcpServers": {
    "tpf": {
      "command": "node",
      "args": ["/Users/adilevinshtein/Documents/dev/tpf/mcp-server/index.js"],
      "env": {
        "TPF_PATH": "/Users/adilevinshtein/.cargo/bin/tpf"
      }
    }
  }
}
```

`TPF_PATH` is optional — the server auto-detects via `which tpf` or `~/.cargo/bin/tpf`. For other machines, find paths with:
```sh
echo "tpf binary: $(which tpf)"
echo "mcp server: $(find ~ -path '*/tpf/mcp-server/index.js' 2>/dev/null | head -1)"
```

**Step 2:** Restart your IDE (VSCode, Cursor, etc.) to load the MCP server.

**Step 3:** Add this prompt to your project's `CLAUDE.md`:

```markdown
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

**Pipes:** `TPF_PIPE='head -20' tpf git log --oneline`.

**Chains:** Prefix each: `source .env && tpf psql "$DB" -c "SELECT *"`.

**Don't prefix:** redirections (>, <), || , &, $(), backticks.
```

### Verify

After IDE restart, the tools should appear. Test with:
- Ask Claude to "use tpf_context to read <some file>"
- Check `tpf gain --history` — MCP reads appear as `filter read-code-js`, etc.

### Tools reference

| Tool | Parameters | Savings | Use case |
|------|-----------|---------|----------|
| `tpf_context` | `file_path`, `offset?`, `limit?` | 40-70% | Read code/docs with compression |
| `tpf_skeleton` | `file_path` | 70-90% | Signatures only, no bodies |
| `tpf_search` | `pattern`, `path?`, `glob?`, `max_results?` | 30-60% | Compressed ripgrep |

### Language-aware routing (tpf_context)

| Extensions | Recipe | What's stripped |
|------------|--------|----------------|
| `.js/.jsx/.ts/.tsx` | `code-js` | Comments, JSDoc, console.log, Tailwind, SVGs, TS interfaces |
| `.py` | `code-py` | `#` comments, docstrings, type hints, print/logger |
| `.rs` | `code-rs` | Doc comments, block comments, long panic messages |
| `.md/.json/.yaml/.toml` | `doc-compress` | Markdown formatting, table borders, whitespace |
| Other code | `code-generic` | `//` and `#` comments, block comments, indentation |

### Skeletonization (tpf_skeleton)

Uses real parsers when available:
- **JS/TS**: esbuild strips types, then brace-counting collapses function bodies
- **Python**: `ast` module identifies function bodies, replaces with `pass  # ...`
- **Other**: regex-based brace counting (C-family languages)

## Recipes

Recipes live in `~/.config/tpf/recipes/*.toml`. They control what gets compressed.

```sh
tpf recipes             # list active recipes
tpf recipes --validate  # check regex patterns
tpf analyze             # find high-waste commands (no AI)
tpf analyze --ai        # AI-suggest new recipes (requires claude CLI)
```

## Monitoring

```sh
tpf summary             # quick: all time + last 24h + last hour
tpf summary --watch     # live refresh every 10s
tpf top                 # top commands by token spend
tpf gain                # full dashboard
tpf gain --history      # recent commands with savings
tpf gain --tool claude  # filter to Claude Code only
```

## Troubleshooting

**MCP tools don't appear after IDE restart:**
- Check `.mcp.json` exists in project root (not subdirectory)
- Verify path to `index.js` is absolute
- Run `node /path/to/tpf/mcp-server/index.js` manually — should hang (waiting for stdin)
- Check IDE MCP logs for errors

**CLI hook not intercepting commands:**
- Run `tpf init --tool claude` to reinstall
- Check `~/.claude/settings.json` has a `PreToolUse` hook
- Check `~/.claude/hooks/tpf-rewrite.sh` exists and is executable

**0% savings on commands:**
- Run `tpf recipes` — check matching recipes exist
- Test manually: `echo "test content" | tpf filter --cmd read-code-js -v`
- Check for recipe conflicts: project-scoped recipes match first

**Agent ignores tpf tools:**
- CLAUDE.md must be in project root (not a subdirectory)
- Agent sessions started before CLAUDE.md update won't see the change
- New sessions pick it up automatically
