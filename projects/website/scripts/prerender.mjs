// Writes every page as static HTML, so that it works without JavaScript.
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { pages, render, site } from '../.ssr/server.js';

const template = readFileSync('dist/index.html', 'utf8');
const escape = (text) => text.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');
for (const [path, page] of Object.entries(pages)) {
  const file = path === '/' ? 'dist/index.html' : `dist${path}.html`;
  const head = [
    `<title>${escape(page.title)}</title>`,
    `<meta name="description" content="${escape(page.description)}" />`,
    `<meta property="og:title" content="${escape(page.title)}" />`,
    `<meta property="og:description" content="${escape(page.description)}" />`,
    path === '/404' ? '<meta name="robots" content="noindex" />' : `<link rel="canonical" href="${site}${path}" />`,
  ].join('\n    ');
  mkdirSync(dirname(file), { recursive: true });
  const app = await render(path);
  writeFileSync(file, template.replace('<!--head-->', () => head).replace('<!--app-->', () => app));
}
const urls = Object.keys(pages).filter((p) => p !== '/404').map((p) => `<url><loc>${site}${p}</loc></url>`).join('');
writeFileSync('dist/sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${urls}</urlset>`);
writeFileSync('dist/robots.txt', `User-agent: *\nAllow: /\nSitemap: ${site}/sitemap.xml\n`);
rmSync('.ssr', { recursive: true });
