# tpf MCP Server

MCP server providing three tools for Claude Code: compressed file reads (`tpf_context`), skeletonized reads (`tpf_skeleton`), and compressed search (`tpf_search`).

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

## Tools

### `tpf_context` — Compressed file read

Reads a file with aggressive token compression. Strips comments, docstrings, type annotations, and whitespace. Language-aware: routes `.js/.ts` through JS recipes, `.py` through Python recipes, etc.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |
| `offset` | number | no | Start line number (1-based) |
| `limit` | number | no | Number of lines to read |

Typical savings: 40-70%.

### `tpf_skeleton` — Skeletonized file read

Ultra-compressed read showing only function/class/method signatures. All implementation bodies are replaced with `{ /* ... */ }` (JS/TS) or `pass  # ...` (Python).

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `file_path` | string | yes | Absolute path to the file |

Uses **esbuild** for JS/TS and **Python's ast module** for Python. Falls back to regex-based brace counting for other languages.

Typical savings: 70-90%.

### `tpf_search` — Compressed search

Runs `rg` (ripgrep) and compresses the results through tpf recipes.

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `pattern` | string | yes | Regex pattern to search for |
| `path` | string | no | Directory or file to search in (defaults to cwd) |
| `glob` | string | no | File pattern filter (e.g. `"*.ts"`, `"*.py"`) |
| `max_results` | number | no | Max lines to return (default: 100) |

Typical savings: 30-60%.

## When to use each tool

| Scenario | Tool | Why |
|----------|------|-----|
| Exploring code you won't edit | `tpf_context` | Saves tokens, structure preserved |
| Understanding what a module exports | `tpf_skeleton` | Signatures only, max compression |
| Scanning docs, logs, configs | `tpf_context` | Markdown/JSON/YAML compression |
| Exploratory grep across codebase | `tpf_search` | Compressed results |
| File you will immediately edit | `Read` (built-in) | Edit tool needs exact original content |
| Precise search for exact content | `Grep` (built-in) | Need exact line content |

## Language-aware routing

The MCP server detects file extensions and routes to language-specific recipes:

| Extensions | Recipe | What's compressed |
|------------|--------|-------------------|
| `.js/.jsx/.ts/.tsx/.mjs/.cjs` | `code-js` | Comments, JSDoc, console.log, Tailwind, SVGs, TS interfaces, base64 |
| `.py/.pyw/.pyi` | `code-py` | `#` comments, docstrings, type hints, print/logger/assert |
| `.rs` | `code-rs` | Doc comments, block comments, long panic/assert |
| `.md/.json/.yaml/.toml/.txt` | `doc-compress` | Markdown formatting, table separators, whitespace |
| Other code | `code-generic` | `//` and `#` comments, block comments, indentation |

## Recipes

Recipes are loaded from `~/.config/tpf/recipes/`. To customize compression:

```sh
tpf recipes             # list active recipes
tpf recipes --validate  # validate all regex patterns
```

## Savings tracking

All reads and searches are tracked in tpf's analytics:

```sh
tpf summary        # quick savings overview
tpf top            # top commands by token spend
tpf gain           # full analytics dashboard
tpf gain --history # recent reads with per-file savings
```

MCP reads appear as `filter read-code-js`, `filter read-code-py`, etc. in the dashboard.
