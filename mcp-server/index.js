#!/usr/bin/env node
/**
 * TPF MCP Server — provides tpf_context, tpf_skeleton, and tpf_search tools
 * that filter content through tpf before returning to Claude's context window.
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { readFileSync, statSync } from 'fs';
import { execSync } from 'child_process';

// ---------------------------------------------------------------------------
// TPF binary discovery
// ---------------------------------------------------------------------------

const TPF_PATH = process.env.TPF_PATH
  || (() => {
    try { return execSync('which tpf 2>/dev/null').toString().trim(); } catch {}
    const home = process.env.HOME || '';
    try { if (statSync(`${home}/.cargo/bin/tpf`).isFile()) return `${home}/.cargo/bin/tpf`; } catch {}
    return 'tpf';
  })();

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function cmdForFile(filePath) {
  const ext = (filePath.split('.').pop() || '').toLowerCase();
  const map = {
    js: 'read-code-js', jsx: 'read-code-js', mjs: 'read-code-js', cjs: 'read-code-js',
    ts: 'read-code-js', tsx: 'read-code-js', mts: 'read-code-js', cts: 'read-code-js',
    py: 'read-code-py', pyw: 'read-code-py', pyi: 'read-code-py',
    rs: 'read-code-rs',
    md: 'read-doc', mdx: 'read-doc',
    json: 'read-doc', jsonc: 'read-doc',
    yaml: 'read-doc', yml: 'read-doc',
    toml: 'read-doc', ini: 'read-doc', cfg: 'read-doc',
    txt: 'read-doc', csv: 'read-doc', log: 'read-doc',
    xml: 'read-doc', html: 'read-doc', htm: 'read-doc',
    env: 'read-doc',
  };
  return map[ext] || 'read-code';
}

function filterThroughTpf(content, cmd = 'read') {
  if (!content) return content;
  try {
    const result = execSync(`"${TPF_PATH}" filter --cmd ${cmd} --tool claude -v`, {
      input: content,
      timeout: 5000,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    return result;
  } catch {
    return content;
  }
}

function getExt(filePath) {
  return (filePath.split('.').pop() || '').toLowerCase();
}

// ---------------------------------------------------------------------------
// Skeletonization helpers
// ---------------------------------------------------------------------------

/**
 * Determine if a line looks like a function/method/class signature.
 */
function isSignatureLine(line) {
  return /^(export\s+)?(default\s+)?(async\s+)?(function|class)\s/.test(line) ||
    /^(export\s+)?(const|let|var)\s+\w+\s*=\s*(async\s+)?\(/.test(line) ||
    /^\s*(async\s+)?\w+\s*\([^)]*\)\s*(\{|=>)/.test(line) ||
    /^\s*(get|set)\s+\w+/.test(line) ||
    /^\s*(public|private|protected|static|async)\s/.test(line);
}

/**
 * Collapse function/method/class bodies to { /* ... * / } using brace counting.
 * Works for C-family languages (JS, TS, Rust, Go, Java, C, etc.).
 */
function collapseBlocks(code) {
  const lines = code.split('\n');
  const result = [];
  let depth = 0;
  let inBlock = false;

  for (const line of lines) {
    const trimmed = line.trim();

    if (!inBlock) {
      result.push(line);
      if (trimmed.endsWith('{') && isSignatureLine(trimmed)) {
        inBlock = true;
        depth = 1;
        result[result.length - 1] = line.replace(/\{[^}]*$/, '{ /* ... */ }');
      }
    } else {
      for (const ch of trimmed) {
        if (ch === '{') depth++;
        else if (ch === '}') depth--;
      }
      if (depth <= 0) {
        inBlock = false;
        depth = 0;
      }
    }
  }
  return result.join('\n');
}

/**
 * JS/TS skeletonization: strip comments, then collapse function bodies.
 */
function skeletonizeJS(code) {
  // Strip block comments
  let result = code.replace(/\/\*[\s\S]*?\*\//g, '');
  // Strip single-line comments
  result = result.replace(/^\s*\/\/.*$/gm, '');
  // Collapse function/method/class bodies
  return collapseBlocks(result);
}

/**
 * Try to import esbuild once at module level. If unavailable, stays null.
 */
let esbuild = null;
try {
  esbuild = await import('esbuild');
} catch {
  // esbuild not installed — TS type-stripping will be skipped
}

/**
 * Strip TypeScript types using esbuild (best-effort, falls back to raw code).
 */
function stripTypes(code, ext) {
  if (!['ts', 'tsx', 'mts', 'cts'].includes(ext)) return code;
  if (!esbuild) return code;
  try {
    const loader = (ext === 'tsx') ? 'tsx' : 'ts';
    const transformed = esbuild.transformSync(code, {
      loader,
      minifyWhitespace: false,
      minifyIdentifiers: false,
      minifySyntax: false,
    });
    return transformed.code;
  } catch {
    return code;
  }
}

/**
 * Python skeletonization via ast module (best-effort, falls back to raw code).
 */
function skeletonizePython(code) {
  try {
    const pyScript = `
import ast, sys

code = sys.stdin.read()
try:
    tree = ast.parse(code)
except:
    print(code)
    sys.exit(0)

lines = code.split('\\n')
skips = set()
for node in ast.walk(tree):
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
        if node.body:
            body_start = node.body[0].lineno
            body_end = node.body[-1].end_lineno or node.body[-1].lineno
            for i in range(body_start, body_end + 1):
                skips.add(i)

out = []
prev_was_sig = False
for i, line in enumerate(lines):
    lineno = i + 1
    if lineno in skips:
        if prev_was_sig:
            indent = len(line) - len(line.lstrip())
            out.append(' ' * indent + 'pass  # ...')
            prev_was_sig = False
        continue
    out.append(line)
    stripped = line.strip()
    prev_was_sig = stripped.endswith(':') and (
        stripped.startswith('def ') or
        stripped.startswith('async def ') or
        stripped.startswith('class ') or
        '@' in stripped
    )

print('\\n'.join(out))
`;
    const result = execSync(`python3 -c ${JSON.stringify(pyScript)}`, {
      input: code,
      timeout: 5000,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    return result;
  } catch {
    return code;
  }
}

/**
 * Generic skeletonization for C-family languages (Rust, Go, Java, etc.).
 */
function skeletonizeGeneric(code) {
  return collapseBlocks(code);
}

/**
 * Route to the appropriate skeletonizer by file extension.
 */
function skeletonize(code, ext) {
  const jsExts = ['js', 'jsx', 'mjs', 'cjs', 'ts', 'tsx', 'mts', 'cts'];
  const pyExts = ['py', 'pyw', 'pyi'];

  if (jsExts.includes(ext)) {
    // For TS files, attempt to strip types first
    const stripped = stripTypes(code, ext);
    return skeletonizeJS(stripped);
  }
  if (pyExts.includes(ext)) {
    return skeletonizePython(code);
  }
  // Rust, Go, Java, C, C++, etc. — generic brace-collapsing
  return skeletonizeGeneric(code);
}

// ---------------------------------------------------------------------------
// Search helper
// ---------------------------------------------------------------------------

function findRg() {
  // Check common locations for a real rg binary (shell functions aren't available in execSync)
  const candidates = [
    '/opt/homebrew/bin/rg',
    '/usr/local/bin/rg',
    '/usr/bin/rg',
  ];
  for (const c of candidates) {
    try { if (statSync(c).isFile()) return c; } catch {}
  }
  // Try PATH lookup via execSync (won't find shell functions, but catches other installs)
  try { return execSync('/usr/bin/which rg 2>/dev/null').toString().trim(); } catch {}
  return null;
}

const RG_PATH = findRg();

function runSearch(pattern, path, glob, maxResults) {
  const limit = maxResults || 100;
  const searchPath = path || process.cwd();

  if (RG_PATH) {
    let cmd = `${RG_PATH} -n --no-heading`;
    if (glob) cmd += ` --glob '${glob}'`;
    cmd += ` '${pattern}' '${searchPath}' | head -${limit}`;

    try {
      return execSync(cmd, { encoding: 'utf-8', timeout: 10000, stdio: ['pipe', 'pipe', 'pipe'] });
    } catch (e) {
      if (e.stdout) return e.stdout;
      return '';
    }
  }

  // Fallback: grep -rn
  let cmd = `grep -rn`;
  if (glob) cmd += ` --include='${glob}'`;
  cmd += ` '${pattern}' '${searchPath}' | head -${limit}`;

  try {
    return execSync(cmd, { encoding: 'utf-8', timeout: 10000, stdio: ['pipe', 'pipe', 'pipe'] });
  } catch (e) {
    if (e.stdout) return e.stdout;
    return '';
  }
}

// ---------------------------------------------------------------------------
// MCP Server
// ---------------------------------------------------------------------------

const server = new Server(
  { name: 'tpf-mcp', version: '1.1.0' },
  { capabilities: { tools: {} } }
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    {
      name: 'tpf_context',
      description:
        'Compressed file read for CONTEXT ONLY — strips comments, docstrings, types, and whitespace to save 40-70% tokens. NEVER use for files you plan to edit — comments and formatting are permanently removed from output. Use the built-in Read tool when you need to Edit a file. Best for: exploring unfamiliar code, reading large files for understanding, scanning docs/configs/logs.',
      inputSchema: {
        type: 'object',
        properties: {
          file_path: { type: 'string', description: 'Absolute path to the file' },
          offset: { type: 'number', description: 'Start line number (1-based, optional)' },
          limit: { type: 'number', description: 'Number of lines to read (optional)' },
        },
        required: ['file_path'],
      },
    },
    {
      name: 'tpf_skeleton',
      description:
        'Ultra-compressed file read showing ONLY function/class/method signatures — all implementation bodies are replaced with placeholders. Saves 70-90% tokens. Use when you need to understand a module API surface (what functions exist, their parameters, return types) without reading implementation details. NEVER use for files you plan to edit. For implementation details, use tpf_context. For editing, use the built-in Read tool.',
      inputSchema: {
        type: 'object',
        properties: {
          file_path: { type: 'string', description: 'Absolute path to the file' },
        },
        required: ['file_path'],
      },
    },
    {
      name: 'tpf_search',
      description:
        'Search files with compressed results — runs grep/find and filters output through tpf to save tokens. Use instead of Grep/Bash for exploratory searches where you need to scan many results. Returns compressed matches. For precise searches where you need exact line content, use the built-in Grep tool.',
      inputSchema: {
        type: 'object',
        properties: {
          pattern: { type: 'string', description: 'Regex pattern to search for' },
          path: { type: 'string', description: 'Directory or file to search in (defaults to cwd)' },
          glob: { type: 'string', description: 'File pattern filter (e.g. "*.ts", "*.py")' },
          max_results: { type: 'number', description: 'Max lines to return (default 100)' },
        },
        required: ['pattern'],
      },
    },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  // ---------- tpf_context (compressed file read) ----------
  if (name === 'tpf_context') {
    try {
      const raw = readFileSync(args.file_path, 'utf-8');
      const lines = raw.split('\n');
      const offset = (args.offset || 1) - 1;
      const limit = args.limit || lines.length;
      const slice = lines.slice(offset, offset + limit);

      const numbered = slice.map((line, i) => `${String(offset + i + 1).padStart(6)} ${line}`).join('\n');

      const cmd = cmdForFile(args.file_path);
      const result = filterThroughTpf(numbered, cmd);

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }], isError: true };
    }
  }

  // ---------- tpf_skeleton (signatures only) ----------
  if (name === 'tpf_skeleton') {
    try {
      const raw = readFileSync(args.file_path, 'utf-8');
      const ext = getExt(args.file_path);

      // Skeletonize based on language
      let skeleton = skeletonize(raw, ext);

      // Remove blank lines that result from stripping
      skeleton = skeleton.replace(/\n{3,}/g, '\n\n');

      // Add line numbers
      const lines = skeleton.split('\n');
      const numbered = lines.map((line, i) => `${String(i + 1).padStart(6)} ${line}`).join('\n');

      // Pipe through tpf filter
      const result = filterThroughTpf(numbered, 'skeleton');

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }], isError: true };
    }
  }

  // ---------- tpf_search (compressed grep) ----------
  if (name === 'tpf_search') {
    try {
      const raw = runSearch(args.pattern, args.path, args.glob, args.max_results);

      if (!raw || raw.trim() === '') {
        return { content: [{ type: 'text', text: 'No matches found.' }] };
      }

      const result = filterThroughTpf(raw, 'search');

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Search error: ${e.message}` }], isError: true };
    }
  }

  return { content: [{ type: 'text', text: `Unknown tool: ${name}` }], isError: true };
});

const transport = new StdioServerTransport();
await server.connect(transport);
