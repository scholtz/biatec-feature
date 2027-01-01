import { expect, test } from 'vitest';
import { createSSRApp, h } from 'vue';
import { renderToString } from 'vue/server-renderer';
import { createSite, siteKey } from '../src/i18n';
import { repository } from '../src/site';
import { Article, RichText, headings } from '../src/text';

/** The markup of a component in Slovak, without the comments that mark fragments. */
async function render(component: Parameters<typeof h>[0], props: Record<string, unknown>) {
  const app = createSSRApp({ render: () => h(component, props) });
  app.provide(siteKey, createSite('sk', {}));
  return (await renderToString(app)).replace(/<!--.*?-->/g, '');
}

test('code, bold and links in a text, with paths that follow the language', async () => {
  const text = 'Run `ls`, **then** read [the guide](/docs), [the code](repo:README.md) or [this](https://example.com).';
  expect(await render(RichText, { text })).toBe(
    'Run <code>ls</code>, <b>then</b> read <a href="/sk/docs">the guide</a>, '
    + `<a href="${repository}/blob/main/README.md">the code</a> or <a href="https://example.com">this</a>.`);
});

test('the blocks of an article', async () => {
  const blocks = ['# Title', '> Lead', '## {#a-b} Part', '1. one', '1. two', '- three', 'Text & more', '$logic', '!missing| A picture'];
  const html = await render(Article, { blocks });
  expect(html).toContain('<h1>Title</h1><p class="lead">Lead</p><h2 id="a-b">Part</h2>');
  // Numbered and bulleted items make two lists.
  expect(html).toContain('<ol><li>one</li><li>two</li></ol><ul><li>three</li></ul><p>Text &amp; more</p>');
  expect(html).toMatch(/<pre[^>]*><code[^>]*>\{ &quot;if&quot;/);
  expect(html).toContain('<figcaption>A picture</figcaption>');
  // A part of a page has headings one level lower.
  expect(await render(Article, { blocks: ['## {#x} Sub'], sub: true })).toContain('<h3 id="x">Sub</h3>');
});

test('the headings of an article', () => {
  expect(headings(['# Title', '## {#one} One', 'text', '## {#two-b} Two', '## Without id']))
    .toEqual([{ id: 'one', title: 'One' }, { id: 'two-b', title: 'Two' }]);
});
