<script setup lang="ts">
import { computed, provide } from 'vue';
import { address, createSite, languages, siteKey } from './i18n';
import type { Catalog, Language, TextKey } from './i18n';
import { pages } from './pages';
import { repository } from './site';

const props = defineProps<{ language: Language; catalog: Catalog; path: string }>();
const current = createSite(props.language, props.catalog);
provide(siteKey, current);
const { t, link } = current;
const page = computed(() => pages[props.path].component);
const links: [string, TextKey][] = [['/docs', 'nav.docs'], ['/openfeature', 'nav.openfeature'], ['/compare', 'nav.compare']];
const active = (to: string) => props.path === to || (to === '/docs' && props.path.startsWith('/docs/'));
// A page that does not exist has no address in other languages.
const target = computed(() => (props.path === '/404' ? '/' : props.path));
</script>

<template>
  <header>
    <div class="wrap">
      <a :href="link('/')" class="brand"><img src="/brand/feature-v2-color.svg" alt="Biatec Feature" width="190" height="44" /></a>
      <nav :aria-label="t('nav.main')">
        <a v-for="[to, label] in links" :key="to" :href="link(to)" :aria-current="active(to) ? 'page' : undefined">{{ t(label) }}</a>
        <a :href="repository">GitHub</a>
        <details>
          <summary :aria-label="`${t('nav.language')}: ${languages[language]}`">{{ languages[language] }}</summary>
          <div><a v-for="(name, code) in languages" :key="code" :href="address(code, target)" :hreflang="code" :lang="code" :aria-current="code === language ? 'true' : undefined">{{ name }}</a></div>
        </details>
      </nav>
    </div>
  </header>
  <main><component :is="page" :path="path" /></main>
  <footer>
    <div class="wrap">
      <span>{{ t('footer.licence') }}</span>
      <span><a :href="`${repository}/blob/main/docs/SPECIFICATION.md`">{{ t('footer.specification') }}</a> <a :href="`${repository}/issues`">{{ t('footer.problem') }}</a></span>
    </div>
  </footer>
</template>

<style scoped>
header { background: var(--deep); color: #fff; }
header .wrap { display: flex; justify-content: space-between; align-items: center; gap: 12px 24px; padding-block: 12px; flex-wrap: wrap; }
.brand img { display: block; }
nav { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 24px; }
nav a { color: #d9e3c4; text-decoration: none; }
nav a:hover, nav a[aria-current] { color: #fff; text-decoration: underline; }
footer { border-top: 1px solid var(--line); color: var(--muted); font-size: 0.92rem; }
footer .wrap { padding-block: 30px; display: flex; flex-wrap: wrap; gap: 10px 30px; justify-content: space-between; }
footer a + a { margin-inline-start: 20px; }
details { position: relative; }
summary { cursor: pointer; color: #d9e3c4; }
summary:hover { color: #fff; }
details div { position: absolute; z-index: 5; inset-inline-end: 0; top: calc(100% + 10px); display: grid; grid-template-columns: 1fr 1fr; gap: 2px; width: max-content; max-width: calc(100vw - 40px); padding: 10px; background: #222e09; border: 1px solid var(--deep-line); border-radius: 10px; box-shadow: 0 12px 32px #0006; }
details a { padding: 6px 12px; border-radius: 6px; }
/* The links can wrap, so the menu belongs to the header and not to its button. */
@media (max-width: 860px) {
  header .wrap { position: relative; }
  details { position: static; }
  details div { top: calc(100% - 4px); }
}
</style>
