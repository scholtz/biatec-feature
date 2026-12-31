import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { Invoice, Overview } from '../src/billing';
import type { Permission } from '../src/api';
import { browser, server } from './browser';

let billing: typeof import('../src/billing');
let state: typeof import('../src/state');
beforeEach(async () => {
  vi.resetModules();
  vi.useFakeTimers({ now: new Date('2027-03-15T23:00:00Z'), toFake: ['Date'] });
  browser();
  billing = await import('../src/billing');
  state = await import('../src/state');
});
afterEach(() => vi.useRealTimers());

const invoice = (number: number, more: Partial<Invoice> = {}) =>
  ({ number, corrects: 0, paid_on: '', due_on: '2027-03-15', ...more }) as Invoice;

test('the state of an invoice', () => {
  const credit = invoice(2, { corrects: 1 });
  expect(billing.status(credit, [])).toBe('creditNote');
  expect(billing.status(invoice(1), [invoice(1), credit])).toBe('corrected');
  expect(billing.status(invoice(3, { paid_on: '2027-03-01', due_on: '2027-01-01' }), [])).toBe('paid');
  // Due today is not late yet.
  expect(billing.status(invoice(3), [])).toBe('open');
  expect(billing.status(invoice(3, { due_on: '2027-03-14' }), [])).toBe('overdue');
});

const offered = (more: Record<string, unknown> = {}) =>
  ({ offered: true, stopped: false, free_used_percent: 0, account: null, invoices: [], prices: { free: 10_000 }, month: { requests: 0 }, ...more }) as unknown as Overview;

test('the one warning that matters most', () => {
  const of = (overview: Overview) => {
    billing.overview.value = overview;
    return billing.warning.value;
  };
  expect(of({ offered: false })).toBeNull();
  expect(of(offered({ free_used_percent: 79 }))).toBeNull();
  expect(of(offered({ free_used_percent: 80 }))).toBe('nearly');
  expect(of(offered({ free_used_percent: 100 }))).toBe('used');
  expect(of(offered({ stopped: true, free_used_percent: 100 }))).toBe('stopped');
  // With billing details the stop ends by itself.
  expect(of(offered({ stopped: true, account: {} }))).toBeNull();
  expect(of(offered({ invoices: [invoice(1, { due_on: '2027-01-01' })], free_used_percent: 90 }))).toBe('overdue');
  // Nothing is free: there is no percent.
  const nothing = { prices: { free: 0 }, free_used_percent: null };
  expect(of(offered({ ...nothing, month: { requests: 1 } }))).toBe('used');
  expect(of(offered(nothing))).toBeNull();
});

const signIn = (organization: string, permissions: Permission[]) => {
  state.state.me = { id: 'user:1', name: 'x', organization, grants: [{ role: 'admin', permissions, project: null, environment: null }] };
};

test('administrators of an organization see their bills, the operator all invoices', async () => {
  const sent = server(({ path }) => [200, path === '/api/v1/all-invoices' ? [invoice(1)] : offered()]);
  signIn('acme', ['organization_manage']);
  await billing.loadBilling();
  expect(billing.overview.value.offered).toBe(true);
  expect(billing.all.value).toEqual([]);

  signIn('acme', []);
  await billing.loadBilling();
  expect(billing.overview.value.offered).toBe(false);
  expect(sent).toHaveLength(1);

  signIn('default', ['flags_write', 'changes_approve', 'project_manage', 'members_manage', 'tokens_manage', 'webhooks_manage', 'audit_read', 'organization_manage']);
  await billing.loadBilling();
  expect(billing.all.value).toHaveLength(1);
  expect(sent.map((s) => s.path)).toEqual(['/api/v1/billing', '/api/v1/all-invoices']);
});

test('a server without billing offers none, any other problem is said', async () => {
  signIn('acme', ['organization_manage']);
  server(() => [404, {}]);
  await billing.loadBilling();
  expect(billing.overview.value).toEqual({ offered: false });
  server(() => [200, offered()]);
  await billing.loadBilling();
  server(() => [500, {}]);
  await expect(billing.loadBilling()).rejects.toThrow();
  expect(billing.overview.value.offered).toBe(true);
});

test('a slower answer does not bring back an earlier state', async () => {
  signIn('acme', ['organization_manage']);
  let release!: () => void;
  const held = new Promise<void>((done) => (release = done));
  let asked = 0;
  server(async () => {
    if (++asked > 1) return [200, offered({ stopped: true })];
    await held;
    return [200, offered()];
  });
  const first = billing.loadBilling();
  await billing.loadBilling();
  release();
  await first;
  expect(billing.overview.value).toMatchObject({ stopped: true });
});
