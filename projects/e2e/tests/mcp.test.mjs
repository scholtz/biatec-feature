import assert from 'node:assert/strict';
import { before, test } from 'node:test';
import * as current from '@modelcontextprotocol/client';
import { Client as EarlierClient } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport as EarlierTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import { Session, adminPassword, api, unique } from '../lib.mjs';

const project = unique('assistant');
let token;

before(async () => {
  const admin = await Session.login('admin', adminPassword);
  await admin.project(project, [{ key: 'greeting', type: 'boolean' }]);
  const body = { name: 'assistant', role: 'editor', project };
  token = (await admin.call('POST', '/tokens', body)).token;
});

/** Every message goes to the other replica, as behind a load balancer. */
function alternating() {
  let turn = 0;
  const versions = new Set();
  const send = (url, init) => {
    const { pathname } = new URL(url);
    versions.add(new Headers(init?.headers).get('mcp-protocol-version'));
    return fetch(`${api[turn++ % api.length]}${pathname}`, init);
  };
  return { send, versions };
}

const clients = {
  'the current client': [current.Client, current.StreamableHTTPClientTransport, '2026-07-28',
    { versionNegotiation: { mode: 'auto' } }],
  'an earlier client': [EarlierClient, EarlierTransport, '2025-11-25', {}],
};
for (const [name, [Client, Transport, version, options]] of Object.entries(clients)) {
  test(`MCP: ${name} finds, changes and tries out a flag`, async () => {
    const client = new Client({ name: 'e2e', version: '1' }, options);
    const { send, versions } = alternating();
    const headers = { Authorization: `Bearer ${token}` };
    const url = new URL(`${api[0]}/api/v1/mcp`);
    await client.connect(new Transport(url, { fetch: send, requestInit: { headers } }));
    try {
      assert.equal(client.getServerVersion().name, 'biatec-feature');
      const { tools } = await client.listTools();
      const read = tools.find((tool) => tool.name === 'get_flag');
      assert.equal(read.annotations.readOnlyHint, true);
      assert.deepEqual(read.inputSchema.required, ['project', 'flag']);

      const call = async (tool, args) => {
        const result = await client.callTool({ name: tool, arguments: { project, ...args } });
        const { text } = result.content[0];
        return { failed: result.isError ?? false, answer: text.startsWith('{') ? JSON.parse(text) : text };
      };
      const flag = { flag: 'greeting', environment: 'development' };
      for (const variant of ['on', 'off']) {
        const { answer } = await call('get_flag', { flag: 'greeting' });
        const { version: based } = answer.environments.development;
        const config = { enabled: true, fallthrough: { variant } };
        assert.deepEqual(await call('configure_flag', { ...flag, version: based, config }),
          { failed: false, answer: 'Done' });
        const tried = await call('evaluate_flag', { trial: flag });
        assert.equal(tried.answer.variant, variant);
      }
      const refused = await call('configure_flag', {
        flag: 'greeting', environment: 'production', version: 0, config: { enabled: true, fallthrough: { variant: 'on' } },
      });
      assert.equal(refused.failed, true);
      assert.equal(refused.answer.error.code, 'approval_required');
      assert.ok(versions.has(version), [...versions].join());
    } finally {
      await client.close();
    }
  });
}
