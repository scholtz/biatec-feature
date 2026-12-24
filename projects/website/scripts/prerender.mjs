// Writes every page in every language as static HTML, so that it works without JavaScript.
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { address, catalogOf, codes, direction, pages, render, site } from '../.ssr/server.js';

const template = readFileSync('dist/index.html', 'utf8');
const escape = (text) => text.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');
const paths = Object.keys(pages);
const alternates = (path) => [...codes.map((code) => [code, code]), ['x-default', 'en']]
  .map(([tag, code]) => [tag, `${site}${address(code, path)}`]);

for (const language of codes) {
  const texts = catalogOf(language);
  for (const path of paths) {
    const folder = language === 'en' ? 'dist' : `dist/${language}`;
    const file = `${folder}${path === '/' ? '/index' : path}.html`;
    const title = escape(texts[pages[path].title]);
    const description = escape(texts[pages[path].description]);
    const head = [
      `<title>${title}</title>`,
      `<meta name="description" content="${description}" />`,
      `<meta property="og:title" content="${title}" />`,
      `<meta property="og:description" content="${description}" />`,
      ...(path === '/404'
        ? ['<meta name="robots" content="noindex" />']
        : [
            `<link rel="canonical" href="${site}${address(language, path)}" />`,
            ...alternates(path).map(([tag, url]) => `<link rel="alternate" hreflang="${tag}" href="${url}" />`),
          ]),
    ].join('\n    ');
    const app = await render(language, path);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, template
      .replace('<html lang="en">', `<html lang="${language}" dir="${direction(language)}">`)
      .replace('<!--head-->', () => head)
      .replace('<!--app-->', () => app));
  }
}
const urls = paths.filter((p) => p !== '/404').flatMap((path) => {
  const links = alternates(path).map(([tag, url]) => `<xhtml:link rel="alternate" hreflang="${tag}" href="${url}"/>`).join('');
  return codes.map((code) => `<url><loc>${site}${address(code, path)}</loc>${links}</url>`);
});
writeFileSync('dist/sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">${urls.join('')}</urlset>`);
writeFileSync('dist/robots.txt', `User-agent: *\nAllow: /\nSitemap: ${site}/sitemap.xml\n`);
rmSync('.ssr', { recursive: true });
