import { beforeEach, expect, test, vi } from 'vitest';
import type { Change } from '../src/api';
import { browser, server } from './browser';

let api: typeof import('../src/api');
beforeEach(async () => {
  vi.resetModules();
  browser();
  api = await import('../src/api');
});

test('every request names the client, the language and the organization of the page', async () => {
  const sent = server(() => [200, { ok: true }]);
  api.actIn('acme');
  expect(await api.get('/projects')).toEqual({ ok: true });
  expect(sent[0]).toMatchObject({ method: 'GET', path: '/api/v1/projects', body: undefined });
  expect(sent[0].headers).toMatchObject({ 'X-Biatec-Client': 'admin-ui', 'Accept-Language': 'en', 'X-Biatec-Organization': 'acme' });
});

test('what is about the person works also after they left the organization', async () => {
  const sent = server(() => [204, null]);
  api.actIn('acme');
  for (const path of ['/auth/logout', '/invitations/accept', '/organizations']) await api.request('POST', path, {});
  expect(sent.map((s) => s.headers['X-Biatec-Organization'])).toEqual([undefined, undefined, undefined]);
  // Listing them is about this page.
  await api.get('/organizations');
  expect(sent[3].headers['X-Biatec-Organization']).toBe('acme');
});

test('an error of the API keeps its code, message and whether it is outdated', async () => {
  server(() => [409, { error: { code: 'conflict', message: 'changed meanwhile', outdated: true } }]);
  const error = await api.get('/x').catch((e) => e);
  expect(error).toBeInstanceOf(api.ApiError);
  expect([error.status, error.code, error.message, error.outdated]).toEqual([409, 'conflict', 'changed meanwhile', true]);
});

test('an error page of a proxy and a server that is not reached', async () => {
  server(() => [502, '<html>Bad gateway</html>']);
  const proxy = await api.get('/x').catch((e) => e);
  expect([proxy.status, proxy.code, proxy.message]).toEqual([502, 'error', 'The server answered with status 502.']);
  vi.stubGlobal('fetch', () => Promise.reject(new TypeError('network')));
  const offline = await api.get('/x').catch((e) => e);
  expect([offline.status, offline.code]).toEqual([0, 'offline']);
});

test('an ended session is told, but not a wrong password', async () => {
  const ended = vi.fn();
  api.handleUnauthorized(ended);
  server(() => [401, {}]);
  await api.request('POST', '/auth/login', {}).catch(() => {});
  expect(ended).not.toHaveBeenCalled();
  await api.get('/auth/me').catch(() => {});
  expect(ended).toHaveBeenCalledOnce();
});

test('each kind of change goes to its route, with the version it is based on', async () => {
  const sent = server(() => [200, {}]);
  const config = { enabled: true, off_variant: null, rules: [], fallthrough: { variant: 'on' }, custom: null };
  const segment = { key: 's/1', name: 'S', description: '', rule: { match: 'all' as const, conditions: [] } };
  const changes: Change[] = [
    { kind: 'flag_config', flag: 'a b', environment: 'production', config, version: 3 },
    { kind: 'flag', flag: 'f', update: { owner: 'x' }, version: 4 },
    { kind: 'segment', segment, version: 0 },
    { kind: 'delete_segment', segment: 's' },
  ];
  for (const change of changes) await api.applyChange('acme.web', change);
  expect(sent.map((s) => `${s.method} ${s.path}`)).toEqual([
    'PUT /api/v1/projects/acme.web/flags/a%20b/environments/production?version=3',
    'PATCH /api/v1/projects/acme.web/flags/f?version=4',
    'PUT /api/v1/projects/acme.web/segments/s%2F1?version=0',
    'DELETE /api/v1/projects/acme.web/segments/s',
  ]);
  expect(sent[1].body).toEqual({ owner: 'x' });
});
