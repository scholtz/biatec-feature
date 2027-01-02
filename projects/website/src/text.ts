// The markup of the texts in `locales`. Translators keep it as it is.
import { h } from 'vue';
import type { FunctionalComponent, VNodeChild } from 'vue';
import { samples, tabbed } from './code';
import BenchmarkTable from './components/BenchmarkTable.vue';
import CodeTabs from './components/CodeTabs.vue';
import CopyBox from './components/CopyBox.vue';
import { useSite } from './i18n';
import { repository } from './site';

const inline = /`([^`]+)`|\*\*([^*]+)\*\*|\[([^\]]+)\]\(([^)]+)\)/g;

function format(text: string, link: (path: string) => string): VNodeChild[] {
  const out: VNodeChild[] = [];
  let end = 0;
  for (const match of text.matchAll(inline)) {
    const [all, code, bold, label, target] = match;
    out.push(text.slice(end, match.index));
    if (code) out.push(h('code', code));
    else if (bold) out.push(h('b', bold));
    else {
      const href = target.startsWith('/') ? link(target) : target.replace(/^repo:/, `${repository}/blob/main/`);
      out.push(h('a', { href }, label));
    }
    end = match.index + all.length;
  }
  out.push(text.slice(end));
  return out;
}

/** Text with `code`, **bold** and [links](/docs). Paths follow the language. */
export const RichText: FunctionalComponent<{ text: string }> = (props) => format(props.text, useSite().link);
RichText.props = ['text'];

const images = import.meta.glob<string>('./screenshots/*.png', { eager: true, query: '?url', import: 'default' });

/** Headings as `## {#id} Title`. */
export const headings = (blocks: string[]) =>
  blocks.flatMap((block) => {
    const match = /^## \{#([\w-]+)\} (.+)$/.exec(block);
    return match ? [{ id: match[1], title: match[2] }] : [];
  });

/**
 * One block per text: `# title`, `> introduction`, `## {#id} heading`,
 * `1. step`, `- item`, `!name| description` for a screenshot, `$name` for a
 * code sample or a group of them in tabs, `@name` for a table of benchmarks, and everything else is a paragraph.
 * With `sub`, the article is a part of a page and its headings are one level lower.
 */
export const Article: FunctionalComponent<{ blocks: string[]; sub?: boolean }> = (props) => {
  const { link, t } = useSite();
  const out: VNodeChild[] = [];
  let list: { tag: string; items: VNodeChild[] } | undefined;
  const flush = () => {
    if (list) out.push(h(list.tag, list.items));
    list = undefined;
  };
  for (const block of props.blocks) {
    const item = /^(1\.|-) (.+)$/.exec(block);
    if (item) {
      const tag = item[1] === '-' ? 'ul' : 'ol';
      if (list?.tag !== tag) flush();
      list ??= { tag, items: [] };
      list.items.push(h('li', format(item[2], link)));
      continue;
    }
    flush();
    const heading = /^## \{#([\w-]+)\} (.+)$/.exec(block);
    const image = /^!([\w-]+)\| (.+)$/.exec(block);
    if (heading) out.push(h(props.sub ? 'h3' : 'h2', { id: heading[1] }, heading[2]));
    else if (image) {
      const src = images[`./screenshots/${image[1]}.png`];
      out.push(h('figure', [
        h('a', { href: src, 'data-lightbox': '' }, h('img', { src, alt: image[2], width: 1920, height: 1200, loading: 'lazy' })),
        h('figcaption', image[2]),
      ]));
    } else if (block.startsWith('# ')) out.push(h('h1', block.slice(2)));
    else if (block.startsWith('> ')) out.push(h('p', { class: 'lead' }, format(block.slice(2), link)));
    else if (block.startsWith('$')) {
      const name = block.slice(1);
      out.push(tabbed[name] ? h(CodeTabs, { tabs: tabbed[name], label: t(name === 'database' ? 'tabs.database' : 'tabs.language') }) : h(CopyBox, { text: samples[name] }));
    }
    else if (block.startsWith('@')) out.push(h(BenchmarkTable, { name: block.slice(1) }));
    else out.push(h('p', format(block, link)));
  }
  flush();
  return out;
};
Article.props = { blocks: Array, sub: Boolean };
