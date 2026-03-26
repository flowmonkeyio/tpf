# tpf MCP Server

MCP server that provides a `tpf_read` tool for Claude Code. Reads files through tpf's recipe pipeline to compress content before it enters the context window — saving 5-40% tokens per file read.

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

`TPF_PATH` is optional — the server auto-detects tpf via `which tpf` or `~/.cargo/bin/tpf`.

After adding, restart your IDE (VSCode, Cursor, etc.) to load the MCP server.

## Tool: `tpf_read`

Reads a file with tpf token compression. Accepts:

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |
| `offset` | number | no | Start line number (1-based) |
| `limit` | number | no | Number of lines to read |

Returns numbered lines (like `cat -n`) filtered through tpf recipes.

### File type routing

- **Code files** (`.js`, `.ts`, `.py`, `.rs`, `.go`, etc.) — `read-code` recipe: strips comments, JSDoc, blank lines. 15-40% savings.
- **Non-code files** (`.md`, `.json`, `.yaml`, `.log`, etc.) — `read-doc` recipe: strips markdown formatting, blockquotes, table borders, collapses whitespace. 5-9% savings.

### When to use `tpf_read` vs `Read`

| Scenario | Tool | Why |
|----------|------|-----|
| Exploring code you won't edit | `tpf_read` | Saves tokens, structure preserved |
| Scanning docs, logs, configs | `tpf_read` | Best savings on markdown/JSON |
| File you will immediately edit | `Read` | Edit tool needs exact original content |

## CLAUDE.md prompt

Add this to your project's `CLAUDE.md` or `AGENTS.md` so agents default to `tpf_read`:

```
**tpf_read MCP tool:** Available via MCP server. Compresses file content to save
context tokens. **Use `tpf_read` instead of the built-in `Read` tool for any file
you are NOT planning to edit.** This includes docs, logs, configs, architecture
files, and source code you're scanning for context. Only use the built-in `Read`
tool when you will immediately edit that file with the `Edit` tool — `Edit` requires
exact original content that `tpf_read` strips. When exploring a codebase or reviewing
multiple files, always prefer `tpf_read`.
```

## Recipes

The MCP server uses recipes from `~/.config/tpf/recipes/`. To customize compression:

```sh
# List active recipes
tpf recipes

# Validate all regex patterns
tpf recipes --validate
```

Create or edit recipes in `~/.config/tpf/recipes/*.toml`. The `read-code` and `read-doc` recipes in `code-reads.toml` control MCP server behavior.

## Savings tracking

All reads are tracked in tpf's analytics:

```sh
tpf gain           # see overall savings
tpf gain --history # see recent reads with per-file savings
```

MCP reads appear as `filter read-code` or `filter read-doc` in the dashboard.
