import { beforeAll, expect, test, vi } from 'vitest';
import { browser } from './browser';

// Only the address is of interest here. The views themselves are tested in a browser, in projects/e2e.
vi.mock('../src/views/FlagsView.vue', () => ({ default: {} }));

let router: typeof import('../src/router').router;
const scrollTo = vi.fn();

beforeAll(async () => {
  browser();
  // What the history of the browser needs: an address that changes with it.
  const location = { protocol: 'https:', host: 'feature.example.com', pathname: '/', search: '', hash: '' };
  const history = {
    state: null as unknown,
    length: 1,
    replaceState(state: unknown, _title: string, url: string) {
      history.state = state;
      location.pathname = new URL(url).pathname;
    },
    pushState(state: unknown, title: string, url: string) {
      history.replaceState(state, title, url);
    },
  };
  const listens = { addEventListener: () => {}, removeEventListener: () => {} };
  vi.stubGlobal('location', location);
  vi.stubGlobal('history', history);
  vi.stubGlobal('window', { ...listens, location, history, scrollX: 0, scrollY: 300, scrollTo });
  vi.stubGlobal('document', { ...document, ...listens, documentElement: { style: {} }, querySelector: () => null });
  ({ router } = await import('../src/router'));
});

const params = (path: string) => router.resolve(path).params;
const known = (path: string) => router.resolve(path).matched.at(-1)?.path !== '/:rest(.*)*';

test('only the sign-in is open to somebody who has not signed in', () => {
  expect(router.resolve('/login').meta.public).toBe(true);
  const open = router.getRoutes().filter((route) => route.meta.public);
  expect(open.map((route) => route.path)).toEqual(['/login']);
});

test('the pages have their addresses, and what they name is given to them', () => {
  for (const path of ['/', '/environments', '/invitation', '/tokens', '/audit', '/billing', '/projects/shop/flags', '/projects/shop/audit']) {
    expect(known(path), path).toBe(true);
  }
  expect(params('/billing/invoices/2027-1')).toEqual({ id: '2027-1' });
  // A project of another organization has a dot in its key.
  expect(params('/projects/acme.shop/flags/new-checkout')).toEqual({ project: 'acme.shop', flag: 'new-checkout' });
  expect(params('/projects/shop/experiments/price')).toEqual({ project: 'shop', experiment: 'price' });
});

test('an address that is no page is answered, not left empty', () => {
  for (const path of ['/nothing', '/projects/shop/nothing', '/billing/invoices', '/login/x/y']) {
    expect(known(path), path).toBe(false);
    expect(router.resolve(path).matched.length, path).toBe(1);
  }
});

test('a project opens with its flags, at the top of the page', async () => {
  await router.push('/projects/shop');
  expect(router.currentRoute.value.fullPath).toBe('/projects/shop/flags');
  expect(location.pathname).toBe('/projects/shop/flags');
  await vi.waitFor(() => expect(scrollTo).toHaveBeenCalledWith(0, 0));
});
