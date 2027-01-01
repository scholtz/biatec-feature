<script setup lang="ts">
import { computed, onMounted, provide, ref } from 'vue';
import LanguageMenu from './components/LanguageMenu.vue';
import PictureViewer from './components/PictureViewer.vue';
import { createSite, siteKey } from './i18n';
import type { Catalog, Language, TextKey } from './i18n';
import { pages } from './pages';
import { onStage, repository, service, sponsors, stageApp } from './site';

const props = defineProps<{ language: Language; catalog: Catalog; path: string }>();
const current = createSite(props.language, props.catalog);
provide(siteKey, current);
const { t, link } = current;
const app = ref(service.app);
onMounted(() => { if (onStage()) app.value = stageApp; });
const page = computed(() => pages[props.path].component);
const links: [string, TextKey][] = [['/docs', 'nav.docs'], ['/openfeature', 'nav.openfeature'], ['/compare', 'nav.compare']];
// The guide for AI agents has its own entry in the menu.
const assistants = '/docs/assistants';
const active = (to: string) => props.path === to || (to === '/docs' && props.path.startsWith('/docs/') && props.path !== assistants);
// A page that does not exist has no address in other languages.
const target = computed(() => (props.path === '/404' ? '/' : props.path));
</script>

<template>
  <header>
    <div class="wrap">
      <a :href="link('/')" class="brand"><img src="/brand/feature-v2-color.svg" alt="Biatec Feature" width="185" height="44" /></a>
      <nav :aria-label="t('nav.main')">
        <a v-for="[to, label] in links" :key="to" :href="link(to)" :aria-current="active(to) ? 'page' : undefined">{{ t(label) }}</a>
        <a :href="link(assistants)" :aria-current="active(assistants) ? 'page' : undefined">MCP</a>
        <a :href="repository">GitHub</a>
        <a class="signin" :href="app">{{ t('nav.signin') }}</a>
        <LanguageMenu :target="target" />
      </nav>
    </div>
  </header>
  <main><component :is="page" :path="path" /></main>
  <aside class="sponsor">
    <div class="wrap">
      <div><h2>{{ t('sponsor.title') }}</h2><p>{{ t('sponsor.text') }}</p></div>
      <a class="button" :href="sponsors"><svg viewBox="0 0 16 16" width="17" height="17" aria-hidden="true"><path fill="currentColor" d="M8 14.3 6.9 13.3C3.1 9.9 1 7.9 1 5.3 1 3.3 2.6 1.7 4.6 1.7c1.3 0 2.6.6 3.4 1.7.8-1.1 2.1-1.7 3.4-1.7 2 0 3.6 1.6 3.6 3.6 0 2.6-2.1 4.6-5.9 8z" /></svg> {{ t('sponsor.button') }}</a>
    </div>
  </aside>
  <footer>
    <div class="wrap">
      <span>{{ t('footer.licence') }}</span>
      <span><a :href="link('/terms')">{{ t('legal.terms') }}</a> <a :href="link('/privacy')">{{ t('legal.privacy') }}</a> <a :href="`${repository}/blob/main/docs/SPECIFICATION.md`">{{ t('footer.specification') }}</a> <a :href="`${repository}/issues`">{{ t('footer.problem') }}</a></span>
    </div>
  </footer>
  <PictureViewer />
</template>

<style scoped>
header { background: var(--deep); color: #fff; }
header .wrap { display: flex; justify-content: space-between; align-items: center; gap: 12px 24px; padding-block: 12px; flex-wrap: wrap; }
.brand img { display: block; }
nav { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 24px; }
nav a { color: #d9e3c4; text-decoration: none; }
nav > a { position: relative; padding-block: 4px; }
nav > a::after { content: ''; position: absolute; inset: auto 0 0; height: 2px; background: var(--tint); scale: 0 1; transition: scale 0.2s; }
nav > a.signin { background: var(--tint); color: var(--deep); padding: 6px 16px; border-radius: 6px; font-weight: 600; }
nav > a.signin::after { display: none; }
nav > a.signin:hover { color: var(--deep); filter: brightness(1.08); }
nav > a:hover, nav > a[aria-current] { color: #fff; }
nav > a:is(:hover, [aria-current])::after { scale: 1; }
.sponsor { background: var(--deep); color: #cfdab8; }
.sponsor .wrap { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 18px 40px; padding-block: 34px; }
.sponsor .wrap > div { display: grid; gap: 6px; max-width: 64ch; flex: 1 1 340px; }
.sponsor h2 { font-size: 1.3rem; color: #fff; }
.sponsor .button { background: var(--tint); color: var(--deep); display: inline-flex; align-items: center; gap: 9px; }
.sponsor svg { color: #c02f5e; flex: none; }
footer { border-top: 1px solid var(--line); color: var(--muted); font-size: 0.92rem; }
footer .wrap { padding-block: 30px; display: flex; flex-wrap: wrap; gap: 10px 30px; justify-content: space-between; }
footer a + a { margin-inline-start: 20px; }
/* The menu of the languages opens over the whole width of the header. */
@media (max-width: 860px) { header .wrap { position: relative; } }
</style>
