<script setup lang="ts">
import { Menu, X } from '@lucide/vue';
import { computed, onBeforeUnmount, onMounted, provide, ref } from 'vue';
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
// On a narrow screen the links are a popover, which works before this script has loaded.
const menu = ref<HTMLElement>();
const closeLanguages = () => menu.value?.querySelector('details')?.removeAttribute('open');
// Early versions of popovers throw for a menu that is closed already.
function hideMenu() {
  try { menu.value?.hidePopover?.(); } catch { /* It is closed. */ }
}
function closeMenu() {
  closeLanguages();
  hideMenu();
}
// Also when the browser closes the menu itself, as on a tap outside or on the back gesture.
const toggled = (event: Event) => { if ((event as ToggleEvent).newState === 'closed') closeLanguages(); };
// The keyboard must not move on to what the open menu covers.
const leave = (event: FocusEvent) => {
  const next = event.relatedTarget as Node | null;
  if (next && !menu.value!.closest('header')!.contains(next)) closeMenu();
};
// Older versions of Safari on phones do not reliably close a popover on a tap outside it.
// A finger that scrolls the page ends in `pointercancel`, so it leaves the menu open. A press
// has to begin and end outside, so that dragging out of the menu leaves it open as well.
const away = (event: PointerEvent) => !menu.value!.closest('header')!.contains(event.target as Node);
let pressedAway = false;
const press = (event: PointerEvent) => { pressedAway = away(event); };
const release = (event: PointerEvent) => { if (pressedAway && away(event)) closeMenu(); };
// A wider window shows the links in the header, and a link of the same page keeps the page.
let wide: MediaQueryList | undefined;
onMounted(() => {
  wide = matchMedia('(min-width: 1100px)');
  wide.addEventListener('change', closeMenu);
  // An open menu is above the page and would be printed over it.
  addEventListener('beforeprint', closeMenu);
  document.addEventListener('pointerdown', press);
  document.addEventListener('pointerup', release);
  // The menu may have been opened, and the window widened, before this script ran. The languages
  // stay as they are: in the header of a wide window they are not a part of it.
  if (wide.matches) hideMenu();
});
onBeforeUnmount(() => {
  wide?.removeEventListener('change', closeMenu);
  removeEventListener('beforeprint', closeMenu);
  document.removeEventListener('pointerdown', press);
  document.removeEventListener('pointerup', release);
});
// A link opened in another tab leaves the menu of this page open.
const follow = (event: MouseEvent) => {
  if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
  if ((event.target as Element).closest('a')) closeMenu();
};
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
      <button class="toggle" type="button" popovertarget="menu" :aria-label="t('nav.menu')"><Menu :size="24" class="open" aria-hidden="true" /><X :size="24" class="close" aria-hidden="true" /></button>
      <nav id="menu" ref="menu" popover :aria-label="t('nav.main')" @click="follow" @focusout="leave" @toggle="toggled">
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
/* The links are a popover only on a narrow screen. Here its usual box is taken away. */
nav { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 20px; position: static; inset: auto; width: auto; height: auto; margin: 0; padding: 0; border: 0; background: none; color: inherit; overflow: visible; }
.toggle { display: none; }
nav a { color: #d9e3c4; text-decoration: none; }
nav > a { position: relative; padding-block: 4px; }
nav > a::after { content: ''; position: absolute; inset: auto 0 0; height: 2px; background: var(--tint); scale: 0 1; transition: scale 0.2s; }
nav > a.signin { background: var(--tint); color: var(--deep); padding: 6px 16px; border-radius: 6px; font-weight: 600; }
nav > a.signin::after { display: none; }
nav > a.signin:hover { color: var(--deep); filter: brightness(1.08); }
nav > a:hover, nav > a[aria-current] { color: #fff; }
nav > a:is(:hover, [aria-current])::after { scale: 1; }
@supports not selector(:popover-open) { header .wrap { position: relative; } }
/* A browser without popovers keeps the links in the header, where they wrap. */
@supports selector(:popover-open) {
  @media screen and (width < 1100px) {
    header .wrap { flex-wrap: nowrap; }
    .brand img { max-width: 100%; height: auto; }
    .toggle { display: grid; place-items: center; flex: none; width: 44px; height: 44px; padding: 0; color: #fff; background: none; border: 1px solid var(--deep-line); border-radius: 8px; cursor: pointer; }
    .toggle .close, header:has(nav:popover-open) .toggle .open { display: none; }
    header:has(nav:popover-open) .toggle .close { display: block; }
    header:has(nav:popover-open) .toggle { background: #ffffff14; }
    /* Below the header: 44px of the logo and 12px above and below it. It scrolls with the page. */
    nav:popover-open { display: flex; flex-direction: column; flex-wrap: nowrap; align-items: stretch; gap: 0; position: absolute; inset: 68px 0 auto; width: 100%; max-height: calc(100dvh - 68px); overflow-y: auto; overscroll-behavior: contain; padding: 8px 20px 20px; background: var(--deep); color: #fff; border-block-start: 1px solid var(--deep-line); box-shadow: 0 24px 40px #0007; }
    nav:not(:popover-open) { display: none; }
    nav > a { flex: none; padding: 13px 4px; font-size: 1.05rem; border-bottom: 1px solid var(--deep-line); }
    nav > a::after { display: none; }
    nav > a[aria-current] { color: var(--tint); font-weight: 600; }
    nav > a.signin { margin-block: 16px 12px; padding: 12px 16px; border: 0; text-align: center; }
  }
}
@media screen and (width < 1100px) and (prefers-reduced-motion: no-preference) {
  nav:popover-open { animation: drop 0.18s ease-out; }
  @keyframes drop { from { opacity: 0; translate: 0 -8px; } }
}
.sponsor { background: var(--deep); color: #cfdab8; }
.sponsor .wrap { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 18px 40px; padding-block: 34px; }
.sponsor .wrap > div { display: grid; gap: 6px; max-width: 64ch; flex: 1 1 340px; }
.sponsor h2 { font-size: 1.3rem; color: #fff; }
.sponsor .button { background: var(--tint); color: var(--deep); display: inline-flex; align-items: center; gap: 9px; }
.sponsor svg { color: #c02f5e; flex: none; }
footer { border-top: 1px solid var(--line); color: var(--muted); font-size: 0.92rem; }
footer .wrap { padding-block: 30px; display: flex; flex-wrap: wrap; gap: 10px 30px; justify-content: space-between; }
footer a + a { margin-inline-start: 20px; }
</style>
