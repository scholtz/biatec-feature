import { createSSRApp } from 'vue';
import { renderToString } from 'vue/server-renderer';
import App from './App.vue';
import { pages, site } from './pages';

export { pages, site };
export const render = (path: string) => renderToString(createSSRApp(App, { path }));
