import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

test('tpf_read preserves an empty page at EOF and still reports file errors', async () => {
  const root = mkdtempSync(join(tmpdir(), 'tpf-eof-'));
  const file = join(root, 'sample.md');
  const client = new Client({ name: 'read-test', version: '1' });
  try {
    writeFileSync(file, 'one\ntwo\n');
    await client.connect(new StdioClientTransport({
      command: process.execPath,
      args: [fileURLToPath(new URL('./index.js', import.meta.url))],
      cwd: root,
      env: {
        ...process.env, HOME: root, TPF_PIPE: '', TPF_RAW: '1',
        TPF_PATH: process.env.TPF_PATH || fileURLToPath(new URL('../target/debug/tpf', import.meta.url)),
        TPF_DB_PATH: join(root, 'read.db'), TPF_ARTIFACT_DIR: join(root, 'artifacts'),
      },
    }));
    const read = (offset, file_path = file) =>
      client.callTool({ name: 'tpf_read', arguments: { file_path, offset, limit: 2 } });
    const page = await read(3);
    assert.ok(!page.isError);
    assert.equal(page.content[0].text, '');
    assert.deepEqual(page.structuredContent, { eof: true, lineCount: 2, offset: 3 });
    assert.match((await read(2)).content[0].text, /2 two/);
    assert.equal((await read(3, join(root, 'missing'))).isError, true);
  } finally {
    await client.close();
    rmSync(root, { recursive: true, force: true });
  }
});
