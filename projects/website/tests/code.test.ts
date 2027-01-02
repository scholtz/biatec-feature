import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { samples, tabbed, version } from '../src/code';
import en from '../src/locales/en.json';

test('the images in the commands are of the version of the chart', () => {
  const chart = readFileSync(new URL('../../helm/biatec-feature/Chart.yaml', import.meta.url), 'utf8');
  expect(chart).toMatch(new RegExp(`^appVersion: "${version.replaceAll('.', '\\.')}"\\r?$`, 'm'));
});

test('every code block of every language has its sample', () => {
  const catalogs = import.meta.glob<Record<string, unknown>>('../src/locales/*.json', { eager: true, import: 'default' });
  const used = (catalog: Record<string, unknown>) =>
    Object.values(catalog).flatMap((value) => (Array.isArray(value) ? value.filter((b: string) => b.startsWith('$')) : []));
  for (const [file, catalog] of Object.entries(catalogs)) {
    for (const block of used(catalog)) expect(samples[block.slice(1)] ?? tabbed[block.slice(1)], `${file} ${block}`).toBeDefined();
    expect(used(catalog), file).toEqual(used(en));
  }
});
