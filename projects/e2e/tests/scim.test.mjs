// An identity provider that manages accounts, and an independent check of the interface.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { Session, adminPassword, api, compose, openIdFlow, unique } from '../lib.mjs';

let admin, token, tokenId;
before(async () => {
  admin = await Session.login('admin', adminPassword);
  const created = await admin.call('POST', '/tokens', { name: unique('scim'), role: 'admin' });
  token = created.token;
  tokenId = created.id;
});
after(() => admin.call('DELETE', `/tokens/${tokenId}`));

async function scim(method, path, body) {
  const response = await fetch(`${api[1]}/api/v1/scim/v2${path}`, {
    method,
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/scim+json' },
    body: body && JSON.stringify(body),
  });
  const text = await response.text();
  return { status: response.status, body: text && JSON.parse(text) };
}

test('somebody signs in with a provisioned account, until they leave', async () => {
  const subject = unique('dana');
  const { status, body: dana } = await scim('POST', '/Users', { userName: `${subject}@example.com`, externalId: subject });
  assert.equal(status, 201);
  const arrive = async () => {
    const { callback, cookie } = await openIdFlow(subject, { preferred_username: 'someone else' });
    const done = await fetch(callback, { redirect: 'manual', headers: { Cookie: cookie } });
    return Session.fromCookie(done.headers.get('set-cookie')?.split(';')[0]);
  };
  const session = await arrive();
  assert.equal((await session.call('GET', '/auth/me')).name, `${subject}@example.com (oidc)`);

  const Operations = [{ op: 'Replace', path: 'active', value: 'False' }];
  assert.equal((await scim('PATCH', `/Users/${dana.id}`, { Operations })).body.active, false);
  await assert.rejects(session.call('GET', '/auth/me'), /401/);
  await assert.rejects((await arrive()).call('GET', '/auth/me'), /401/);
  assert.equal((await scim('DELETE', `/Users/${dana.id}`)).status, 204);
  assert.equal((await scim('GET', `/Users/${dana.id}`)).status, 404);
});

test('a group gives roles at once, and a sign-in does not bring them back', async () => {
  const subject = unique('gina');
  const name = unique('Staff');
  const { body: gina } = await scim('POST', '/Users', { userName: subject, externalId: subject });
  await admin.call('POST', '/role-bindings', { group_name: name.toLowerCase(), role: 'admin' });
  const { status, body: group } = await scim('POST', '/Groups', { displayName: name, members: [{ value: gina.id }] });
  assert.equal(status, 201);
  const arrive = async () => {
    const { callback, cookie } = await openIdFlow(subject, { groups: [name] });
    const done = await fetch(callback, { redirect: 'manual', headers: { Cookie: cookie } });
    return Session.fromCookie(done.headers.get('set-cookie')?.split(';')[0]);
  };
  const session = await arrive();
  await session.call('GET', '/tokens');
  const Operations = [{ op: 'Remove', path: `members[value eq "${gina.id}"]` }];
  assert.equal((await scim('PATCH', `/Groups/${group.id}`, { Operations })).status, 200);
  await assert.rejects(session.call('GET', '/tokens'), /403/);
  await assert.rejects((await arrive()).call('GET', '/tokens'), /403/);
  assert.equal((await scim('DELETE', `/Groups/${group.id}`)).status, 204);
  assert.equal((await scim('DELETE', `/Users/${gina.id}`)).status, 204);
});

test('scim2-tester finds what the standard asks for', { timeout: 180_000 }, () => {
  const headers = { SCIM_CLI_HEADERS: `Authorization: Bearer ${token}` };
  const output = compose(['--profile', 'scim', 'run', '--rm', '--no-deps', '-T', '-e', 'SCIM_CLI_HEADERS', 'scim-tester'], headers);
  const results = output.split('\n').filter((line) => line.startsWith('{')).map((line) => JSON.parse(line));
  const count = (status) => results.filter((result) => result.status?.toLowerCase() === status).length;
  const others = results.filter((result) => !['success', 'skipped'].includes(result.status?.toLowerCase()));
  // Without a value, it would be a guess whether the person may sign in.
  assert.deepEqual(others.map(({ title, attribute }) => [title, attribute]), [['check_remove_attribute', 'active']],
    JSON.stringify(others, null, 1));
  assert.ok(count('success') >= 60, `${count('success')} checks`);
});
