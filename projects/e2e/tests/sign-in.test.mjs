import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Session, adminPassword, api, until } from '../lib.mjs';

test('Active Directory: nested groups give roles', async () => {
  const alice = await Session.login('ALICE', 'Alice-Passw0rd!', 'ldap');
  const me = await alice.call('GET', '/auth/me');
  assert.equal(me.name, 'alice (ldap)');
  assert.deepEqual(me.grants, [{ role: 'admin', project: null, environment: null }]);
  // By user principal name.
  assert.ok(await Session.login('alice@biatec.test', 'Alice-Passw0rd!', 'ldap'));
});

test('Active Directory: no group, no access', async () => {
  const bob = await Session.login('bob', 'Bob-Passw0rd!', 'ldap');
  assert.deepEqual((await bob.call('GET', '/auth/me')).grants, []);
  assert.deepEqual(await bob.call('GET', '/projects'), []);

  const admin = await Session.login('admin', adminPassword);
  const { id } = await until('user', async () =>
    (await admin.call('GET', '/users')).find((u) => u.username === 'bob'));
  const binding = await admin.call('POST', '/role-bindings', { user_id: id, role: 'viewer', project: 'biatec-feature' });
  try {
    assert.equal((await bob.call('GET', '/projects')).length, 1, 'roles apply to existing sessions');
    await admin.call('PATCH', `/users/${id}`, { disabled: true });
    await assert.rejects(bob.call('GET', '/auth/me'), /401/);
    await assert.rejects(Session.login('bob', 'Bob-Passw0rd!', 'ldap'), /401/);
  } finally {
    // The account outlives this test, so that it can run again.
    await admin.call('PATCH', `/users/${id}`, { disabled: false });
    await admin.call('DELETE', `/role-bindings/${binding.id}`);
  }
});

test('Active Directory: wrong input is refused', async () => {
  for (const [username, password] of [
    ['alice', 'wrong'], ['alice', ''], ['*', 'Alice-Passw0rd!'], ['nobody', 'x'],
    ['alice)(objectClass=*', 'Alice-Passw0rd!'],
  ]) {
    await assert.rejects(Session.login(username, password, 'ldap'), /401/, username);
  }
});

test('Active Directory: guesses are limited', async () => {
  // A new name each time, because it stays locked for a while.
  const nobody = `guess-${Date.now()}`;
  for (let guess = 0; guess < 10; guess++) await assert.rejects(Session.login(nobody, 'wrong', 'ldap'), /401/);
  await assert.rejects(Session.login(nobody, 'wrong', 'ldap'), /429/);
  // All names of a person count together. After an earlier run, this one is still locked.
  const names = ['carol', 'carol@biatec.test'];
  for (let guess = 0; guess < 10; guess++) {
    await assert.rejects(Session.login(names[guess % 2], 'wrong', 'ldap'), /401|429/);
  }
  await assert.rejects(Session.login('carol', 'Carol-Passw0rd!', 'ldap'), /429/);
  // Nothing tells to whom the other name belongs.
  await assert.rejects(Session.login(names[1], 'Carol-Passw0rd!', 'ldap'), /401|429/);
});

/** Follows the flow like a browser. Only this machine needs name mapping. */
async function signIn(username, claims) {
  const local = (url) => url.replace('http://identity:8090', 'http://127.0.0.1:18090');
  const start = await fetch(`${api[0]}/api/v1/auth/oidc/start`, { redirect: 'manual' });
  const cookie = start.headers.get('set-cookie').split(';')[0];
  const login = await fetch(local(start.headers.get('location')), {
    method: 'POST',
    redirect: 'manual',
    body: new URLSearchParams({ username, claims: JSON.stringify(claims) }),
    headers: { Host: 'identity:8090' },
  });
  return { callback: login.headers.get('location'), cookie };
}

test('OpenID Connect: code flow, groups and forged answers', async () => {
  const claims = { preferred_username: 'carol', name: 'Carol', groups: ['Feature-Admins'] };
  const { callback, cookie } = await signIn('carol-subject', claims);
  const other = await fetch(callback, { redirect: 'manual' });
  assert.match(other.headers.get('location'), /error=oidc/, 'needs the browser that started');

  const done = await fetch(callback, { redirect: 'manual', headers: { Cookie: cookie } });
  assert.equal(done.status, 200);
  const session = Session.fromCookie(done.headers.get('set-cookie').split(';')[0]);
  const me = await session.call('GET', '/auth/me');
  assert.equal(me.name, 'carol (oidc)');
  assert.equal(me.grants[0].role, 'admin');

  const again = await fetch(callback, { redirect: 'manual', headers: { Cookie: cookie } });
  assert.match(again.headers.get('location'), /error=oidc/, 'a flow works once');
});
