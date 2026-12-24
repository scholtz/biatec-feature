import { createApp, createSSRApp } from 'vue';
import '@fontsource-variable/instrument-sans';
import App from './App.vue';
import { direction, locate } from './i18n';
import type { Catalog } from './i18n';
import { pages } from './pages';
import './styles.css';

// The language comes only from the address, like in the prerendered page.
const { language, path } = locate(location.pathname);
const catalogs = import.meta.glob<Catalog>('./locales/*.json', { import: 'default' });
const catalog = await catalogs[`./locales/${language}.json`]();
const known = path in pages ? path : '/404';
if (import.meta.env.DEV) {
  document.documentElement.lang = language;
  document.documentElement.dir = direction(language);
}
// The development server has no prerendered HTML.
const create = import.meta.env.DEV ? createApp : createSSRApp;
create(App, { language, catalog, path: known }).mount('#app');
