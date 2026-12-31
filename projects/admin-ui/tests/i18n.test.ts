import { beforeEach, expect, test, vi } from 'vitest';
import { renderToString } from 'vue/server-renderer';
import { createSSRApp, h } from 'vue';
import { browser } from './browser';

// Each test starts with English and nothing stored.
let i18n: typeof import('../src/i18n');
beforeEach(async () => {
  vi.resetModules();
  browser();
  i18n = await import('../src/i18n');
});

test('texts with numbers and plurals', () => {
  expect(i18n.t('projects.flags', { count: 1 })).toBe('1 flag');
  expect(i18n.t('projects.flags', { count: 1500 })).toBe('1,500 flags');
  expect(i18n.t('error.status', { status: '502' })).toBe('The server answered with status 502.');
  expect(i18n.t('error.status')).toBe('The server answered with status .');
});

test('a value of a newer server without a text is shown as it is', () => {
  expect(i18n.t('operator.new_one' as never)).toBe('new_one');
  expect(i18n.actionLabel('flag.create')).toBe('Flag created');
  expect(i18n.actionLabel('flag.paint')).toBe('flag.paint');
});

test('a language brings its direction, plurals and numbers, and is remembered', async () => {
  await i18n.chooseLanguage('sk');
  expect([i18n.language.value, document.documentElement.lang, document.documentElement.dir]).toEqual(['sk', 'sk', 'ltr']);
  expect(i18n.t('common.published')).toBe('Uložené a zverejnené');
  // Slovak has a form of its own for two to four.
  expect(i18n.t('projects.flags', { count: 2 })).not.toBe(i18n.t('projects.flags', { count: 5 }).replace('5', '2'));
  expect(localStorage.getItem('biatec-language')).toBe('sk');
  await i18n.chooseLanguage('ar');
  expect(document.documentElement.dir).toBe('rtl');
});

test('a choice that was overtaken by another one does nothing', async () => {
  const slow = i18n.setLanguage('de');
  const fast = i18n.setLanguage('en');
  expect([await slow, await fast]).toEqual([false, true]);
  expect(i18n.language.value).toBe('en');
});

test('the start takes the stored language, then that of the browser, then English', async () => {
  localStorage.setItem('biatec-language', 'cs');
  await i18n.startLanguage();
  expect(i18n.language.value).toBe('cs');

  vi.resetModules();
  browser(['xx', 'pt-BR', 'de']);
  i18n = await import('../src/i18n');
  await i18n.startLanguage();
  expect(i18n.language.value).toBe('pt');

  vi.resetModules();
  browser(['xx']);
  i18n = await import('../src/i18n');
  await i18n.startLanguage();
  expect(i18n.language.value).toBe('en');
});

test('a browser that blocks its storage still shows and changes the language', async () => {
  const blocked = () => {
    throw new Error('blocked');
  };
  vi.stubGlobal('localStorage', { getItem: blocked, setItem: blocked });
  await i18n.startLanguage();
  await i18n.chooseLanguage('de');
  expect(i18n.language.value).toBe('de');
});

test('days have no time zone, and a missing time is a dash', () => {
  expect(i18n.day('2026-12-31')).toBe('31 Dec 2026');
  expect(i18n.time(null)).toBe('–');
  expect(i18n.time('2026-12-31T12:00:00Z')).toContain('2026');
});

test('JSON that cannot be read is explained in the language of the page', () => {
  expect(i18n.parseJson('[1]')).toEqual([1]);
  expect(() => i18n.parseJson('{')).toThrow('This is not valid JSON.');
});

test('a message with elements in it', async () => {
  const app = createSSRApp({ render: () => h(i18n.Rich, { message: 'error.status' }, { status: () => h('b', '502') }) });
  // Without the comments that mark fragments.
  expect((await renderToString(app)).replace(/<!--.*?-->/g, '')).toContain('status <b>502</b>.');
});
