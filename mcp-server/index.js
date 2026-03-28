#!/usr/bin/env node
/**
 * TPF MCP Server — provides tpf_read tool that filters file content
 * through tpf before returning to Claude's context window.
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { readFileSync, statSync } from 'fs';
import { execFileSync, execSync } from 'child_process';

const TPF_PATH = process.env.TPF_PATH
  || (() => {
    try { return execSync('which tpf 2>/dev/null').toString().trim(); } catch {}
    const home = process.env.HOME || '';
    try { if (statSync(`${home}/.cargo/bin/tpf`).isFile()) return `${home}/.cargo/bin/tpf`; } catch {}
    return 'tpf';
  })();

function inferContentKind(filePath) {
  const lower = String(filePath || '').toLowerCase();
  if (/\.(rs|go|py|js|jsx|ts|tsx|java|c|cc|cpp|h|hpp|rb|php|swift|kt|m|mm|scala|sh|zsh|bash|sql|toml|yaml|yml|tf|vue)$/.test(lower)) {
    return 'code';
  }
  if (/\.(md|txt|rst|adoc)$/.test(lower)) {
    return 'doc';
  }
  if (/\.(json|json5)$/.test(lower)) {
    return 'json';
  }
  if (/\.(jsonl|log)$/.test(lower)) {
    return 'log';
  }
  return 'read';
}

function filterThroughTpf(content, options = {}) {
  if (!content) return content;
  try {
    const result = execFileSync(TPF_PATH, [
      'filter',
      '--source-cmd', options.sourceCmd || 'read',
      '--route', options.route || 'mcp-read',
      '--kind', options.kind || 'read',
      '--exit-code', String(options.exitCode ?? 0),
      '--tool', 'claude',
      '-v',
    ], {
      input: content,
      timeout: 5000,
      encoding: 'utf-8',
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    // tpf -v writes stats to stderr — visible in MCP server logs
    return result;
  } catch {
    return content;
  }
}

const server = new Server(
  { name: 'tpf-mcp', version: '1.0.0' },
  { capabilities: { tools: {} } }
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    {
      name: 'tpf_read',
      description: 'Read a file with tpf token compression. READ-ONLY exploration tool — do NOT use for files you plan to edit (Edit tool needs exact original content). Use the built-in Read tool instead when editing is expected. Best for: large markdown docs, logs, configs, JSON files you want to scan.',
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
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  if (name === 'tpf_read') {
    try {
      const raw = readFileSync(args.file_path, 'utf-8');
      const lines = raw.split('\n');
      const offset = (args.offset || 1) - 1;
      const limit = args.limit || lines.length;
      const slice = lines.slice(offset, offset + limit);

      // Add line numbers (like cat -n)
      const numbered = slice.map((line, i) => `${String(offset + i + 1).padStart(6)} ${line}`).join('\n');

      const result = filterThroughTpf(numbered, {
        sourceCmd: `read ${args.file_path}`,
        route: 'mcp-read',
        kind: inferContentKind(args.file_path),
        exitCode: 0,
      });

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }], isError: true };
    }
  }

  return { content: [{ type: 'text', text: `Unknown tool: ${name}` }], isError: true };
});

const transport = new StdioServerTransport();
await server.connect(transport);
