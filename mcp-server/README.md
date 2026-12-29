# tpf MCP Server

MCP server for Claude Code that exposes both exact-slice reads and aggressively compressed exploration tools.

## Install

```sh
cd mcp-server
npm install
```

## Setup

Add to your project's `.mcp.json`:

```json
{
  "mcpServers": {
    "tpf": {
      "command": "node",
      "args": ["/absolute/path/to/tpf/mcp-server/index.js"],
      "env": {
        "TPF_PATH": "/absolute/path/to/tpf"
      }
    }
  }
}
```

`TPF_PATH` is optional. The server auto-detects `tpf` via `which tpf` or `~/.cargo/bin/tpf`.

After adding it, restart your IDE so the MCP server is reloaded.

## Tools

### `tpf_read` — Exact-slice read

Shells out to `tpf read`, so MCP and CLI reads share the same numbering, line slicing, tracking, artifact storage, and reread compression behavior.

Past the last line, the text page is empty and the call succeeds. With an updated server and CLI, `structuredContent` also reports `eof: true`, `lineCount`, and the requested `offset`. Older servers continue to receive an empty page. File access failures still set `isError`.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |
| `offset` | number | no | Start line number (1-based) |
| `limit` | number | no | Number of lines to read |

Use this when you want a precise read-only slice and do not plan to edit immediately.

### `tpf_detail` — Retrieve stored content

Retrieves the full stored content for a handle emitted by `tpf_read`, `tpf_context`, failure hints, or reread compression hints.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `handle` | string | yes | Artifact handle from a `[detail: tpf detail ...]` hint |

### `tpf_context` — Compressed file read

Reads a file slice and routes it through language-aware TPF recipes for aggressive context compression.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |
| `offset` | number | no | Start line number (1-based) |
| `limit` | number | no | Number of lines to read |

Typical savings: 40-70%.

### `tpf_skeleton` — Signatures only

Ultra-compressed read showing only function/class/method signatures and top-level structure. Bodies are replaced with placeholders.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |

Typical savings: 70-90%.

### `tpf_search` — Compressed search

Runs `rg` when available, falls back to `grep`, and filters the results through TPF before returning them.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `pattern` | string | yes | Regex pattern to search for |
| `path` | string | no | Directory or file to search in |
| `glob` | string | no | File glob filter, e.g. `"*.ts"` |
| `max_results` | number | no | Max result lines to return |

Typical savings: 30-60%.

## Which Tool To Use

| Scenario | Tool | Why |
|----------|------|-----|
| Read-only exact slice, maybe compare rereads later | `tpf_read` | Same behavior as `tpf read` |
| Need full stored content for a handle | `tpf_detail` | Recovers the original artifact |
| Explore implementation details without editing | `tpf_context` | Good compression with useful code shape preserved |
| Understand module API surface only | `tpf_skeleton` | Maximum compression |
| Exploratory grep across codebase | `tpf_search` | Compressed search results |
| File you will edit immediately | `Read` (built-in) | Edit tool needs exact original content |
| Precise exact-content search | `Grep` (built-in) | Use when exact lines matter more than compression |

## Language-Aware Routing

`tpf_context` detects file extensions and routes to language-specific recipes:

| Extensions | Synthetic command | Typical target recipe |
|------------|-------------------|-----------------------|
| `.js/.jsx/.ts/.tsx/.mjs/.cjs` | `read-code-js` | JS/TS comment and syntax compression |
| `.py/.pyw/.pyi` | `read-code-py` | Python docstring/comment compression |
| `.rs` | `read-code-rs` | Rust doc/comment compression |
| `.md/.json/.yaml/.toml/.txt` | `read-doc` | Doc/config compression |
| Other code | `read-code` | Generic code compression |

## Recipes

Recipes are loaded from `~/.config/tpf/recipes/`. To inspect or validate them:

```sh
tpf recipes
tpf recipes --validate
```

Recipes matching `^read`, `^read-code`, `^read-doc`, `^skeleton`, or `^search` influence MCP compression behavior.

## Savings Tracking

All MCP reads and searches are tracked in the normal TPF analytics:

```sh
tpf summary
tpf gain --top
tpf gain
tpf gain --history
```

`tpf_read` events show up as `read <file>` with dedicated read metadata. `tpf_context`, `tpf_skeleton`, and `tpf_search` show up under their synthetic source commands such as `read-code-js`, `skeleton`, or `search`.

## Agent Prompt

See the [Agent Prompt](../README.md#agent-prompt) section in the main README for a prompt block that covers command filtering plus the MCP tools.
