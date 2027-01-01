import { expect, test, vi } from 'vitest';
import en from '../src/locales/en.json';
import { guides } from '../src/pages';

// Its pictures of the public folder cannot be loaded here, and this test does not need the page.
vi.mock('../src/pages/HomePage.vue', () => ({ default: {} }));

test('every guide has a prompt for an AI agent', () => {
  for (const [path, { prompt }] of Object.entries(guides)) {
    expect((en as Record<string, unknown>)[prompt], path).toEqual(expect.any(String));
  }
  // Also the guide of the hosted service, which is listed only once the service is open.
  expect(en['docs.hosted.prompt']).toEqual(expect.any(String));
});

test('every language keeps the addresses of a prompt', () => {
  const catalogs = import.meta.glob<Record<string, string>>('../src/locales/*.json', { eager: true, import: 'default' });
  expect(Object.keys(catalogs)).toHaveLength(17);
  for (const [file, catalog] of Object.entries(catalogs)) {
    expect(catalog['docs.prompt.common'], file).toContain('{url}');
    expect(catalog['docs.prompt.common'], file).toContain('{assistants}');
  }
});
