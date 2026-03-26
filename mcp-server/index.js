#!/usr/bin/env node
/**
 * TPF MCP Server — provides tpf_read tool that filters file content
 * through tpf before returning to Claude's context window.
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { readFileSync, statSync } from 'fs';
import { execSync } from 'child_process';

const TPF_PATH = process.env.TPF_PATH
  || (() => {
    try { return execSync('which tpf 2>/dev/null').toString().trim(); } catch {}
    const home = process.env.HOME || '';
    try { if (statSync(`${home}/.cargo/bin/tpf`).isFile()) return `${home}/.cargo/bin/tpf`; } catch {}
    return 'tpf';
  })();

function filterThroughTpf(content, cmd = 'read') {
  if (!content) return content;
  try {
    const result = execSync(`"${TPF_PATH}" filter --cmd ${cmd} --tool claude -v`, {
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

      // Code files: safe compression (trailing whitespace only)
      // Non-code files: aggressive compression (comments, indentation, blank lines)
      const CODE_EXTS = /\.(js|ts|jsx|tsx|mjs|cjs|py|rs|go|java|c|cpp|h|hpp|rb|php|swift|kt|cs|vue|svelte)$/;
      const cmd = CODE_EXTS.test(args.file_path) ? 'read-code' : 'read-doc';
      const result = filterThroughTpf(numbered, cmd);

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }], isError: true };
    }
  }

  return { content: [{ type: 'text', text: `Unknown tool: ${name}` }], isError: true };
});

const transport = new StdioServerTransport();
await server.connect(transport);
