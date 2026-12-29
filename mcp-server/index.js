#!/usr/bin/env node
/**
 * TPF MCP Server — provides exact-slice reads plus compressed context,
 * skeletonized reads, and compressed search through TPF.
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
} from '@modelcontextprotocol/sdk/types.js';
import { randomUUID } from 'crypto';
import { readFileSync, statSync } from 'fs';
import { execFileSync, spawnSync } from 'child_process';

const TPF_PATH =
  process.env.TPF_PATH ||
  (() => {
    try {
      return execFileSync('which', ['tpf'], {
        encoding: 'utf-8',
        stdio: ['ignore', 'pipe', 'ignore'],
      }).trim();
    } catch {}
    const home = process.env.TPF_HOME || process.env.HOME || '';
    for (const candidate of [
      `${home}/agent-ops/bin/tpf`,
      `${home}/.cargo/bin/tpf`,
    ]) {
      try {
        if (statSync(candidate).isFile()) return candidate;
      } catch {}
    }
    return 'tpf';
  })();

const MCP_SESSION_ID =
  process.env.TPF_SESSION_ID || `mcp-${process.pid}-${randomUUID()}`;

function runCommand(command, args, options = {}) {
  try {
    return execFileSync(command, args, {
      timeout: options.timeout ?? 5000,
      encoding: 'utf-8',
      env: options.env ?? process.env,
      stdio: ['pipe', 'pipe', 'pipe'],
      input: options.input,
    });
  } catch (error) {
    const details = error?.stderr?.toString()?.trim() || error?.stdout?.toString()?.trim();
    throw new Error(details || error.message);
  }
}

function tpfEnv() {
  return { ...process.env, TPF_SESSION_ID: MCP_SESSION_ID };
}

function readThroughTpf(filePath, options = {}) {
  const args = [
    'read',
    filePath,
    '--mode',
    options.mode || 'auto',
    '--route',
    options.route || 'mcp-read',
    '--tool',
    process.env.TPF_LLM_TOOL || 'claude',
    '--numbered',
  ];
  if (typeof options.offset === 'number') {
    args.push('--offset', String(options.offset));
  }
  if (typeof options.limit === 'number') {
    args.push('--limit', String(options.limit));
  }

  // Keep stdout as the exact page. Only a successful EOF notice is metadata.
  const { error, status, stdout, stderr, signal } = spawnSync(TPF_PATH, args, {
    env: tpfEnv(), encoding: 'utf-8', timeout: 5000,
  });
  if (error) throw error;
  if (status !== 0) {
    throw new Error(stderr.trim() || stdout.trim() || `tpf read stopped (${signal ?? status})`);
  }
  const result = { content: [{ type: 'text', text: stdout }] };
  const eof = !stdout && /^tpf read: EOF \((\d+) lines?\): --offset (\d+) /m.exec(stderr);
  if (eof) {
    result.structuredContent = { eof: true, lineCount: Number(eof[1]), offset: Number(eof[2]) };
  }
  return result;
}

function detailThroughTpf(handle) {
  return runCommand(TPF_PATH, ['detail', handle], { env: tpfEnv() });
}

function cmdForFile(filePath) {
  const ext = (filePath.split('.').pop() || '').toLowerCase();
  const map = {
    js: 'read-code-js',
    jsx: 'read-code-js',
    mjs: 'read-code-js',
    cjs: 'read-code-js',
    ts: 'read-code-js',
    tsx: 'read-code-js',
    mts: 'read-code-js',
    cts: 'read-code-js',
    py: 'read-code-py',
    pyw: 'read-code-py',
    pyi: 'read-code-py',
    rs: 'read-code-rs',
    md: 'read-doc',
    mdx: 'read-doc',
    json: 'read-doc',
    jsonc: 'read-doc',
    yaml: 'read-doc',
    yml: 'read-doc',
    toml: 'read-doc',
    ini: 'read-doc',
    cfg: 'read-doc',
    txt: 'read-doc',
    csv: 'read-doc',
    log: 'read-doc',
    xml: 'read-doc',
    html: 'read-doc',
    htm: 'read-doc',
    env: 'read-doc',
  };
  return map[ext] || 'read-code';
}

function kindForCommand(cmd) {
  if (cmd.startsWith('read-doc')) return 'doc';
  if (cmd.startsWith('search')) return 'structured';
  return 'code';
}

function filterThroughTpf(content, cmd = 'read') {
  if (!content) return content;
  try {
    return runCommand(
      TPF_PATH,
      [
        'filter',
        '--source-cmd',
        cmd,
        '--route',
        'mcp-context',
        '--kind',
        kindForCommand(cmd),
        '--tool',
        process.env.TPF_LLM_TOOL || 'claude',
      ],
      { input: content, env: tpfEnv() }
    );
  } catch {
    return content;
  }
}

function getExt(filePath) {
  return (filePath.split('.').pop() || '').toLowerCase();
}

function selectLines(text, offset = 1, limit) {
  const lines = text.split('\n');
  const start = Math.max((offset || 1) - 1, 0);
  const end = typeof limit === 'number' ? start + limit : lines.length;
  return lines.slice(start, end);
}

function numberLines(lines, start = 1) {
  return lines
    .map((line, idx) => `${String(start + idx).padStart(6)} ${line}`)
    .join('\n');
}

function limitLines(text, maxResults = 100) {
  return text
    .split('\n')
    .filter((line) => line.length > 0)
    .slice(0, maxResults)
    .join('\n');
}

function globToRegex(glob) {
  const escaped = glob.replace(/[.+^${}()|[\]\\]/g, '\\$&');
  return new RegExp(
    `^${escaped.replace(/\*/g, '.*').replace(/\?/g, '.')}$`
  );
}

function lineMatchesGlob(line, glob) {
  if (!glob) return true;
  const path = line.split(':', 2)[0] || '';
  return globToRegex(glob).test(path);
}

// ---------------------------------------------------------------------------
// Skeletonization helpers
// ---------------------------------------------------------------------------

function isSignatureLine(line) {
  return /^(export\s+)?(default\s+)?(async\s+)?(function|class)\s/.test(line) ||
    /^(export\s+)?(const|let|var)\s+\w+\s*=\s*(async\s+)?\(/.test(line) ||
    /^\s*(async\s+)?\w+\s*\([^)]*\)\s*(\{|=>)/.test(line) ||
    /^\s*(get|set)\s+\w+/.test(line) ||
    /^\s*(public|private|protected|static|async)\s/.test(line);
}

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

function skeletonizeJS(code) {
  let result = code.replace(/\/\*[\s\S]*?\*\//g, '');
  result = result.replace(/^\s*\/\/.*$/gm, '');
  return collapseBlocks(result);
}

let esbuild = null;
try {
  esbuild = await import('esbuild');
} catch {}

function stripTypes(code, ext) {
  if (!['ts', 'tsx', 'mts', 'cts'].includes(ext) || !esbuild) return code;
  try {
    const loader = ext === 'tsx' ? 'tsx' : 'ts';
    return esbuild.transformSync(code, {
      loader,
      minifyWhitespace: false,
      minifyIdentifiers: false,
      minifySyntax: false,
    }).code;
  } catch {
    return code;
  }
}

function skeletonizePython(code) {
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

  try {
    return runCommand('python3', ['-c', pyScript], {
      input: code,
      timeout: 5000,
    });
  } catch {
    return code;
  }
}

function skeletonizeGeneric(code) {
  return collapseBlocks(code);
}

function skeletonize(code, ext) {
  const jsExts = ['js', 'jsx', 'mjs', 'cjs', 'ts', 'tsx', 'mts', 'cts'];
  const pyExts = ['py', 'pyw', 'pyi'];

  if (jsExts.includes(ext)) {
    return skeletonizeJS(stripTypes(code, ext));
  }
  if (pyExts.includes(ext)) {
    return skeletonizePython(code);
  }
  return skeletonizeGeneric(code);
}

// ---------------------------------------------------------------------------
// Search helper
// ---------------------------------------------------------------------------

function findRg() {
  const candidates = [
    '/opt/homebrew/bin/rg',
    '/usr/local/bin/rg',
    '/usr/bin/rg',
  ];
  for (const candidate of candidates) {
    try {
      if (statSync(candidate).isFile()) return candidate;
    } catch {}
  }
  try {
    return execFileSync('which', ['rg'], {
      encoding: 'utf-8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
  } catch {
    return null;
  }
}

const RG_PATH = findRg();

function runSearch(pattern, path, glob, maxResults = 100) {
  const searchPath = path || process.cwd();

  if (RG_PATH) {
    const args = ['-n', '--no-heading'];
    if (glob) args.push('--glob', glob);
    args.push(pattern, searchPath);

    try {
      return limitLines(
        runCommand(RG_PATH, args, { timeout: 10000 }),
        maxResults
      );
    } catch (error) {
      if (/No such file|error:/i.test(error.message)) throw error;
      return '';
    }
  }

  try {
    const output = runCommand('grep', ['-r', '-n', pattern, searchPath], {
      timeout: 10000,
    });
    const filtered = output
      .split('\n')
      .filter((line) => lineMatchesGlob(line, glob));
    return filtered.slice(0, maxResults).join('\n');
  } catch (error) {
    if (/No such file|error:/i.test(error.message)) throw error;
    return '';
  }
}

const server = new Server(
  { name: 'tpf-mcp', version: '1.1.0' },
  { capabilities: { tools: {} } }
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    {
      name: 'tpf_read',
      description:
        'Exact-slice read routed through tpf read. Use for read-only exploration when you want the same numbered lines, retrieval handles, and artifact-backed reread behavior as the CLI. Do not use when you plan to edit immediately; use the built-in Read tool for editable content.',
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
      name: 'tpf_detail',
      description:
        'Retrieve the full stored content for a handle returned by tpf read, tpf_context, or failure/detail hints.',
      inputSchema: {
        type: 'object',
        properties: {
          handle: {
            type: 'string',
            description: 'Artifact handle from a [detail: tpf detail ...] hint',
          },
        },
        required: ['handle'],
      },
    },
    {
      name: 'tpf_context',
      description:
        'Compressed file read for context only. Use when you want implementation details but do not plan to edit the file right away. Routes numbered file slices through language-aware tpf recipes.',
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
        'Ultra-compressed file read showing only signatures and top-level structure. Function and method bodies are collapsed. Use to understand module API shape without paying for implementation details.',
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
        'Compressed exploratory search. Runs rg when available, falls back to grep, and filters results through tpf before returning them.',
      inputSchema: {
        type: 'object',
        properties: {
          pattern: { type: 'string', description: 'Regex pattern to search for' },
          path: { type: 'string', description: 'Directory or file to search in (defaults to cwd)' },
          glob: { type: 'string', description: 'File glob filter, e.g. "*.ts" or "*.py"' },
          max_results: { type: 'number', description: 'Max result lines to return (default 100)' },
        },
        required: ['pattern'],
      },
    },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  if (name === 'tpf_read') {
    try {
      return readThroughTpf(args.file_path, {
        offset: args.offset,
        limit: args.limit,
        mode: 'auto',
        route: 'mcp-read',
      });
    } catch (e) {
      return {
        content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }],
        isError: true,
      };
    }
  }

  if (name === 'tpf_detail') {
    try {
      const result = detailThroughTpf(args.handle);
      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return {
        content: [{ type: 'text', text: `Error retrieving ${args.handle}: ${e.message}` }],
        isError: true,
      };
    }
  }

  if (name === 'tpf_context') {
    try {
      const raw = readFileSync(args.file_path, 'utf-8');
      const offset = args.offset || 1;
      const numbered = numberLines(selectLines(raw, offset, args.limit), offset);
      const result = filterThroughTpf(numbered, cmdForFile(args.file_path));
      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return {
        content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }],
        isError: true,
      };
    }
  }

  if (name === 'tpf_skeleton') {
    try {
      const raw = readFileSync(args.file_path, 'utf-8');
      const ext = getExt(args.file_path);
      let skeleton = skeletonize(raw, ext);
      skeleton = skeleton.replace(/\n{3,}/g, '\n\n');
      const result = filterThroughTpf(numberLines(skeleton.split('\n'), 1), 'skeleton');
      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return {
        content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }],
        isError: true,
      };
    }
  }

  if (name === 'tpf_search') {
    try {
      const raw = runSearch(args.pattern, args.path, args.glob, args.max_results || 100);
      if (!raw || raw.trim() === '') {
        return { content: [{ type: 'text', text: 'No matches found.' }] };
      }
      const result = filterThroughTpf(raw, 'search');
      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return {
        content: [{ type: 'text', text: `Search error: ${e.message}` }],
        isError: true,
      };
    }
  }

  return {
    content: [{ type: 'text', text: `Unknown tool: ${name}` }],
    isError: true,
  };
});

const transport = new StdioServerTransport();
await server.connect(transport);
