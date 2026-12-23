import { createApp, createSSRApp } from 'vue';
import '@fontsource-variable/instrument-sans';
import App from './App.vue';
import { pages } from './pages';
import './styles.css';

const path = location.pathname.replace(/(\.html|\/)$/, '') || '/';
const known = path in pages ? path : '/404';
// The development server has no prerendered HTML.
const create = import.meta.env.DEV ? createApp : createSSRApp;
create(App, { path: known }).mount('#app');
