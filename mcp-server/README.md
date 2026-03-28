# tpf MCP Server

MCP server that provides `tpf_read` and `tpf_detail` tools for Claude Code. It shells out to the Rust CLI, so MCP reads and retrieval use the same artifact-backed flow as the terminal commands.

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

Returns numbered lines (like `cat -n`) from `tpf read <file> --numbered --route mcp-read --mode auto`. The Rust CLI owns line slicing and tracking, so MCP stays a thin wrapper.

When repeated reads in the same MCP session are compressed to a diff or reference, the output includes a handle like `[detail: tpf detail art_...]`.

## Tool: `tpf_detail`

Retrieves the full stored content for a detail handle emitted by `tpf_read` or failure hints.

### When to use `tpf_read` vs `Read`

| Scenario | Tool | Why |
|----------|------|-----|
| Exploring code you won't edit | `tpf_read` | Saves tokens, structure preserved |
| Scanning docs, logs, configs | `tpf_read` | Savings depend on your recipes |
| File you will immediately edit | `Read` | Edit tool needs exact original content |

## CLAUDE.md prompt

See the [Agent Prompt](../README.md#agent-prompt) section in the main README for a complete prompt covering `tpf_read`, `tpf_detail`, and command-line filtering. Copy it into your project's `CLAUDE.md` or `AGENTS.md`.

## Recipes

The MCP server uses recipes from `~/.config/tpf/recipes/`. To customize compression:

```sh
# List active recipes
tpf recipes

# Validate all regex patterns
tpf recipes --validate
```

Create or edit recipes in `~/.config/tpf/recipes/*.toml`. Recipes with `match_command = "^read"` control MCP server behavior.

## Savings tracking

All reads are tracked in tpf's analytics:

```sh
tpf gain           # see overall savings
tpf gain --history # see recent reads with per-file savings
```

MCP reads appear as `read <file>` in the dashboard with dedicated read metadata.
