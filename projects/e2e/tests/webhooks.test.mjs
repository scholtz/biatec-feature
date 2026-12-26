// Receives webhooks as somebody would with the library of standardwebhooks.com.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { after, before, test } from 'node:test';
import { Webhook } from 'standardwebhooks';
import { Session, adminPassword, unique, until } from '../lib.mjs';

const project = unique('hooked');
const requests = [];
let answers = [];
let admin, id, server, verifier;

before(async () => {
  server = createServer(async (request, response) => {
    let body = '';
    for await (const part of request) body += part;
    requests.push({ headers: request.headers, body });
    response.writeHead(answers.shift() ?? 204).end();
  });
  await new Promise((resolve) => server.listen(0, '0.0.0.0', resolve));
  admin = await Session.login('admin', adminPassword);
  await admin.call('POST', '/projects', { key: project, name: 'Hooked' });
  const url = `http://host.docker.internal:${server.address().port}/hook`;
  const made = await admin.call('POST', '/webhooks', { name: project, url, projects: [project] });
  id = made.id;
  verifier = new Webhook(made.secret);
});
after(async () => {
  if (id) await admin.call('DELETE', `/webhooks/${id}`);
  server.close();
});

test('a change arrives once it is accepted, with a signature that the library knows', async () => {
  answers = [503];
  await admin.call('POST', `/projects/${project}/flags`, { key: 'greeting', type: 'boolean' });
  await until('the second attempt', () => requests.length === 2);
  const [first, second] = requests.map(({ headers, body }) => verifier.verify(body, headers));
  assert.deepEqual(first, second);
  assert.equal(requests[0].headers['webhook-id'], requests[1].headers['webhook-id']);
  const { type, data } = second;
  assert.deepEqual([type, data.project, data.target], ['flag.create', project, 'greeting']);
  const forged = requests[1].body.replace('greeting', 'farewell');
  assert.throws(() => verifier.verify(forged, requests[1].headers));

  const [delivery] = await until('the result', async () => {
    const list = await admin.call('GET', `/webhooks/${id}/deliveries`);
    return list[0].delivered && list;
  });
  assert.deepEqual([delivery.attempts, delivery.status, delivery.next_at], [2, 204, null]);
});
