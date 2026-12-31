import { beforeEach, expect, test, vi } from 'vitest';
import type { Permission, Principal } from '../src/api';
import { browser, server } from './browser';

let state: typeof import('../src/state');
beforeEach(async () => {
  vi.resetModules();
  vi.useRealTimers();
  browser();
  state = await import('../src/state');
});

const grant = (permissions: Permission[], project: string | null = null, environment: string | null = null) =>
  ({ role: 'viewer' as const, permissions, project, environment });
const me = (organization: string, ...grants: ReturnType<typeof grant>[]): Principal =>
  ({ id: 'user:1', name: 'x', organization, grants });

test('what a role allows is the sum of the permissions in the scope', () => {
  expect(state.can('viewer')).toBe(false);
  state.state.me = me('default', grant([], 'shop'), grant(['flags_write'], 'shop', 'development'));
  expect(state.can('viewer', 'shop')).toBe(true);
  expect(state.can('viewer', 'other')).toBe(false);
  expect(state.can('editor', 'shop', 'development')).toBe(true);
  expect(state.can('editor', 'shop', 'production')).toBe(false);
  expect(state.can('approver', 'shop', 'development')).toBe(false);
  state.state.me = me('default', grant(['flags_write']), grant(['changes_approve']));
  expect(state.can('approver', 'shop', 'production')).toBe(true);
  expect(state.can('admin')).toBe(false);
});

test('a permission in one environment counts only for what is somewhere', () => {
  state.state.me = me('default', grant(['members_manage'], 'shop', 'development'), grant(['audit_read'], 'web'));
  expect(state.permits('members_manage', 'shop')).toBe(false);
  expect(state.permits('members_manage', 'shop', true)).toBe(true);
  expect(state.permits('audit_read', 'web')).toBe(true);
  expect(state.permits('audit_read', 'shop')).toBe(false);
  expect(state.permits('audit_read')).toBe(false);
});

test('only environments that the person may read are listed', () => {
  state.state.environments = ['development', 'production'].map((key, position) =>
    ({ key, name: key, protected: false, needs_approval: false, position }));
  state.state.me = me('default', grant([], 'shop', 'development'));
  expect(state.environmentsOf('shop').map((e) => e.key)).toEqual(['development']);
});

test('the shared data is that of the organization, also from a server of the previous version', async () => {
  const sent = server(({ path }) => {
    if (path === '/api/v1/auth/me') return [200, { id: 'user:1', name: 'x', grants: [] }];
    if (path === '/api/v1/organizations') return [404, {}];
    if (path === '/api/v1/environments') return [200, [{ key: 'production', protected: true }]];
    return [200, []];
  });
  await state.loadShared();
  expect(state.state.me!.organization).toBe('default');
  expect(state.isOperator.value).toBe(true);
  expect(state.state.organizations).toEqual([]);
  expect(state.state.environments[0].needs_approval).toBe(true);
  expect(sent.slice(1).every((s) => s.headers['X-Biatec-Organization'] === 'default')).toBe(true);
});

test('a link to a project of another organization of the person leads there', async () => {
  let current = 'bob';
  const sent = server(({ method, path, body }) => {
    if (method === 'POST') current = (body as { organization: string }).organization;
    if (path === '/api/v1/auth/me') return [200, me(current)];
    if (path === '/api/v1/organizations') return [200, ['bob', 'acme'].map((key) => ({ key, name: key, approvals: false, current: key === current }))];
    return [200, []];
  });
  await state.loadShared();
  await state.followProject('bob.web');
  await state.followProject('stranger.web');
  expect(sent.filter((s) => s.method === 'POST')).toEqual([]);
  await state.followProject('acme.web');
  expect(state.organization.value!.key).toBe('acme');
  expect(state.showOrganization.value).toBe(true);
});

test('an invitation waits through the sign-in', async () => {
  state.keepInvitation('bfi_1');
  expect([state.pendingInvitation.value, sessionStorage.getItem('biatec-invitation')]).toEqual(['bfi_1', 'bfi_1']);
  vi.resetModules();
  expect((await import('../src/state')).pendingInvitation.value).toBe('bfi_1');
  state.keepInvitation('');
  expect(sessionStorage.getItem('biatec-invitation')).toBeNull();
});

test('messages disappear, errors later than the others', async () => {
  vi.useFakeTimers();
  expect(await state.attempt(async () => {}, 'done')).toBe(true);
  expect(await state.attempt(async () => Promise.reject(new Error('broken')))).toBe(false);
  expect(state.toasts.value.map((t) => [t.text, t.error])).toEqual([['done', false], ['broken', true]]);
  vi.advanceTimersByTime(4000);
  expect(state.toasts.value.map((t) => t.text)).toEqual(['broken']);
  vi.advanceTimersByTime(5000);
  expect(state.toasts.value).toEqual([]);
});

const change = { kind: 'delete_segment' as const, segment: 's' };

test('a change that is applied', async () => {
  server(() => [200, {}]);
  expect(await state.submit('shop', change, 'x')).toBe(true);
  expect(state.toasts.value[0].text).toBe('Saved and published');
});

test('a change that needs approval is offered as a proposal', async () => {
  server(() => [409, { error: { code: 'approval_required', message: 'ask' } }]);
  const result = state.submit('shop', change, 'Remove it');
  await vi.waitFor(() => expect(state.proposal.value).not.toBeNull());
  expect(state.proposal.value).toMatchObject({ project: 'shop', title: 'Remove it', changes: [change] });
  state.proposal.value!.done(true);
  expect(await result).toBe(false);
});

test('after a mistake the edits stay, after somebody else was faster they do not', async () => {
  server(() => [422, { error: { code: 'invalid', message: 'wrong' } }]);
  expect(await state.submit('shop', change, 'x')).toBeUndefined();
  server(() => [409, { error: { code: 'conflict', message: 'faster', outdated: true } }]);
  expect(await state.submit('shop', change, 'x')).toBe(false);
});
