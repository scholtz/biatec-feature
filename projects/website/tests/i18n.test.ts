import { expect, test } from 'vitest';
import { address, codes, createSite, direction, locate } from '../src/i18n';

test('English has no prefix in the address, the other languages have their code', () => {
  expect(address('en', '/docs')).toBe('/docs');
  expect(address('sk', '/docs')).toBe('/sk/docs');
  expect(address('sk', '/')).toBe('/sk');
});

test('an address leads back to its language and page, also as a server writes it', () => {
  for (const language of codes) {
    for (const path of ['/', '/docs', '/docs/scim']) expect(locate(address(language, path))).toEqual({ language, path });
  }
  expect(locate('/sk/docs.html')).toEqual({ language: 'sk', path: '/docs' });
  expect(locate('/sk/index.html')).toEqual({ language: 'sk', path: '/' });
  expect(locate('/docs/')).toEqual({ language: 'en', path: '/docs' });
  // Neither English nor an unknown code is a prefix.
  expect(locate('/en/docs')).toEqual({ language: 'en', path: '/en/docs' });
  expect(locate('/xx/docs')).toEqual({ language: 'en', path: '/xx/docs' });
});

test('Arabic is read from the right', () => {
  expect(codes.filter((code) => direction(code) === 'rtl')).toEqual(['ar']);
});

test('the texts, links and numbers of a language', () => {
  const site = createSite('de', { 'home.title': 'Titel' });
  expect(site.t('home.title')).toBe('Titel');
  expect(site.link('/compare')).toBe('/de/compare');
  expect(site.number(1234.5)).toBe('1.234,5');
});
