#!/usr/bin/env node
/**
 * TPF MCP Server — provides tpf_read tool that filters file content
 * through tpf before returning to Claude's context window.
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { randomUUID } from 'crypto';
import { statSync } from 'fs';
import { execFileSync } from 'child_process';

const TPF_PATH = process.env.TPF_PATH
  || (() => {
    try {
      return execFileSync('which', ['tpf'], {
        encoding: 'utf-8',
        stdio: ['ignore', 'pipe', 'ignore'],
      }).trim();
    } catch {}
    const home = process.env.HOME || '';
    try { if (statSync(`${home}/.cargo/bin/tpf`).isFile()) return `${home}/.cargo/bin/tpf`; } catch {}
    return 'tpf';
  })();
const MCP_SESSION_ID = process.env.TPF_SESSION_ID || `mcp-${process.pid}-${randomUUID()}`;

function readThroughTpf(filePath, options = {}) {
  try {
    const args = [
      'read',
      filePath,
      '--mode', options.mode || 'auto',
      '--route', options.route || 'mcp-read',
      '--tool', 'claude',
      '--numbered',
    ];
    if (typeof options.offset === 'number') {
      args.push('--offset', String(options.offset));
    }
    if (typeof options.limit === 'number') {
      args.push('--limit', String(options.limit));
    }

    return execFileSync(TPF_PATH, args, {
      timeout: 5000,
      encoding: 'utf-8',
      env: { ...process.env, TPF_SESSION_ID: MCP_SESSION_ID },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
  } catch (error) {
    const details = error?.stderr?.toString()?.trim();
    throw new Error(details || error.message);
  }
}

function detailThroughTpf(handle) {
  try {
    return execFileSync(TPF_PATH, ['detail', handle], {
      timeout: 5000,
      encoding: 'utf-8',
      env: { ...process.env, TPF_SESSION_ID: MCP_SESSION_ID },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
  } catch (error) {
    const details = error?.stderr?.toString()?.trim();
    throw new Error(details || error.message);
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
    {
      name: 'tpf_detail',
      description: 'Retrieve the full stored content for a handle returned by tpf read or failure/detail hints.',
      inputSchema: {
        type: 'object',
        properties: {
          handle: { type: 'string', description: 'Artifact handle from a [detail: tpf detail ...] hint' },
        },
        required: ['handle'],
      },
    },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  if (name === 'tpf_read') {
    try {
      const result = readThroughTpf(args.file_path, {
        offset: args.offset,
        limit: args.limit,
        mode: 'auto',
        route: 'mcp-read',
      });

      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error reading ${args.file_path}: ${e.message}` }], isError: true };
    }
  }

  if (name === 'tpf_detail') {
    try {
      const result = detailThroughTpf(args.handle);
      return { content: [{ type: 'text', text: result }] };
    } catch (e) {
      return { content: [{ type: 'text', text: `Error retrieving ${args.handle}: ${e.message}` }], isError: true };
    }
  }

  return { content: [{ type: 'text', text: `Unknown tool: ${name}` }], isError: true };
});

const transport = new StdioServerTransport();
await server.connect(transport);
