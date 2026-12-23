// Compares every language with English: keys, placeholders, plural forms and
// markup. Also checks that guides name buttons exactly as the GUI does.
//   node scripts/check-locales.mjs [language…]
import { readFileSync, readdirSync } from 'node:fs';

const root = new URL('../', import.meta.url);
const read = (path) => readFileSync(new URL(path, root), 'utf8');
const catalogs = {
  api: 'projects/control-plane/locales',
  gui: 'projects/admin-ui/src/locales',
  website: 'projects/website/src/locales',
};
const load = (name, code) => JSON.parse(read(`${catalogs[name]}/${code}.json`));
const problems = [];
const codesIn = (path, pattern) => [...pattern.exec(read(path))[1].matchAll(/(?<!\p{L})([a-z]{2})(?!\p{L})/gu)].map((m) => m[1]).sort();

const codes = codesIn('projects/admin-ui/src/i18n.ts', /languages = \{([^}]+)\}/);
const lists = {
  'projects/website/src/i18n.ts': codesIn('projects/website/src/i18n.ts', /languages = \{([^}]+)\}/),
  'projects/control-plane/src/messages.rs': codesIn('projects/control-plane/src/messages.rs', /\nlocales! \{([^}]+)\}/),
  'deploy/nginx/website.conf.template': [...codesIn('deploy/nginx/website.conf.template', /\^\/\(([^)]+)\)/), 'en'].sort(),
  ...Object.fromEntries(Object.values(catalogs).map((d) => [d, readdirSync(new URL(d, root)).map((f) => f.replace('.json', '')).sort()])),
};
const wanted = process.argv.slice(2);
if (!wanted.length) {
  for (const [place, list] of Object.entries(lists)) {
    if (String(list) !== String(codes)) problems.push(`${place} has the languages ${list}, the GUI has ${codes}`);
  }
}

const sorted = (text, pattern) => [...text.matchAll(pattern)].map((m) => m[1]).sort().join(' ');
const markup = {
  placeholder: /\{(\w+)\}/g,
  code: /`([^`]+)`/g,
  link: /\]\(([^)]+)\)/g,
  marker: /^(# |> |## \{#[\w-]+\} |1\. |- |![\w-]+\| |[$@][\w-]+$)/g,
};
function compare(where, english, text) {
  if (typeof text !== 'string' || !text.trim()) return problems.push(`${where}: no text`);
  if (text !== text.trim()) problems.push(`${where}: space at the start or end`);
  for (const [name, pattern] of Object.entries(markup)) {
    const [a, b] = [sorted(english, pattern), sorted(text, pattern)];
    if (a !== b) problems.push(`${where}: ${name} is "${b}" instead of "${a}"`);
  }
  if ((english.match(/\*\*/g) ?? []).length !== (text.match(/\*\*/g) ?? []).length) problems.push(`${where}: other number of bold parts`);
  const prose = english.replace(/`[^`]+`|[$@][\w-]+$/g, '');
  if (!where.includes('/en ') && text === english && prose.split(' ').length > 4) problems.push(`${where}: not translated`);
}
const bold = (text) => [...text.matchAll(/\*\*([^*]+)\*\*/g)].map((m) => m[1]);

const english = Object.fromEntries(Object.keys(catalogs).map((name) => [name, load(name, 'en')]));
const labels = Object.entries(english.gui).filter(([, v]) => typeof v === 'string');
for (const code of wanted.length ? wanted : codes) {
  const forms = [...new Set(Array.from({ length: 1000 }, (_, n) => new Intl.PluralRules(code).select(n)))].sort();
  const local = {};
  for (const name of Object.keys(catalogs)) {
    try {
      local[name] = load(name, code);
    } catch (error) {
      problems.push(`${name}/${code}: ${error.message}`);
      continue;
    }
    for (const key of Object.keys(local[name])) if (!(key in english[name])) problems.push(`${name}/${code} ${key}: unknown key`);
    for (const [key, source] of Object.entries(english[name])) {
      const where = `${name}/${code} ${key}`;
      const target = local[name][key];
      if (target === undefined) problems.push(`${where}: missing`);
      else if (typeof source === 'string') compare(where, source, target);
      else if (Array.isArray(source)) {
        if (source.length !== target.length) problems.push(`${where}: ${target.length} blocks instead of ${source.length}`);
        else source.forEach((block, i) => compare(`${where}[${i}]`, block, target[i]));
      } else {
        if (String(Object.keys(target).sort()) !== String(forms)) problems.push(`${where}: plural forms ${Object.keys(target)} instead of ${forms}`);
        for (const [form, text] of Object.entries(target)) compare(`${where}.${form}`, source.other, text);
      }
    }
  }
  if (!local.gui || !local.website) continue;
  for (const [key, source] of Object.entries(english.website)) {
    const [blocks, targets] = [[source].flat(), [local.website[key] ?? []].flat()];
    blocks.forEach((block, i) => {
      const found = bold(targets[i] ?? '');
      for (const label of bold(block)) {
        const keys = labels.filter(([, v]) => v === label).map(([k]) => k);
        const names = keys.map((k) => local.gui[k]);
        if (!keys.length) problems.push(`website/en ${key}[${i}]: the GUI has no "${label}"`);
        else if (!names.some((n) => found.includes(n))) problems.push(`website/${code} ${key}[${i}]: **${label}** is called "${[...new Set(names)].join('" or "')}" in the GUI`);
      }
    });
  }
}
if (problems.length) {
  console.error(problems.join('\n'));
  console.error(`${problems.length} problems`);
  process.exit(1);
}
console.log(`${(wanted.length ? wanted : codes).length} languages are complete`);
