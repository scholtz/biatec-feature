import { createSSRApp } from 'vue';
import { renderToString } from 'vue/server-renderer';
import App from './App.vue';
import { address, codes, direction } from './i18n';
import type { Catalog, Language } from './i18n';
import { pages } from './pages';
import { site } from './site';

export { address, codes, direction, pages, site };
const catalogs = import.meta.glob<Catalog>('./locales/*.json', { eager: true, import: 'default' });
export const catalogOf = (language: Language) => catalogs[`./locales/${language}.json`];
export const render = (language: Language, path: string) =>
  renderToString(createSSRApp(App, { language, catalog: catalogOf(language), path }));
