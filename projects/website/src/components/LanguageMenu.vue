<script setup lang="ts">
import { ChevronDown } from '@lucide/vue';
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { flags } from '../flags';
import { address, languages, useSite } from '../i18n';

defineProps<{ target: string }>();
const { t, language } = useSite();
const menu = ref<HTMLDetailsElement>();

function close(event: Event) {
  if (!menu.value?.open) return;
  if (event instanceof KeyboardEvent) {
    if (event.key !== 'Escape') return;
    // Only the languages close, not also the collapsed menu around them.
    event.preventDefault();
    menu.value.querySelector('summary')!.focus();
  } else if (menu.value.contains(event.target as Node)) return;
  menu.value.open = false;
}
// In the collapsed menu the list opens in place, which may be below the visible part of the menu.
// Only the menu scrolls: `scrollIntoView` would also move the page, and the header off the screen.
function reveal() {
  const list = menu.value!.querySelector('div')!;
  const nav = menu.value!.closest('nav');
  if (!nav || !menu.value!.open || getComputedStyle(list).position !== 'static') return;
  const view = nav.getBoundingClientRect();
  const below = list.getBoundingClientRect().bottom - view.bottom;
  // As far as needed, but the button of the languages stays visible.
  if (below > 0) nav.scrollTop += Math.min(below, menu.value!.getBoundingClientRect().top - view.top);
}
onMounted(() => { document.addEventListener('click', close); document.addEventListener('keydown', close); });
onBeforeUnmount(() => { document.removeEventListener('click', close); document.removeEventListener('keydown', close); });
</script>

<template>
  <details ref="menu" @toggle="reveal">
    <summary :aria-label="`${t('nav.language')}: ${languages[language]}`"><img :src="flags[language]" alt="" width="24" height="18" />{{ languages[language] }}<ChevronDown :size="16" aria-hidden="true" /></summary>
    <div><a v-for="(name, code) in languages" :key="code" :href="address(code, target)" :hreflang="code" :lang="code" :aria-current="code === language ? 'true' : undefined"><img :src="flags[code]" alt="" width="24" height="18" loading="lazy" />{{ name }}</a></div>
  </details>
</template>

<style scoped>
details { position: relative; }
summary { cursor: pointer; color: #d9e3c4; display: flex; align-items: center; gap: 9px; list-style: none; padding: 6px 10px; border: 1px solid var(--deep-line); border-radius: 8px; }
summary::-webkit-details-marker { display: none; }
summary:hover { color: #fff; border-color: #6d8040; }
summary svg { transition: rotate 0.2s; }
[open] summary svg { rotate: 180deg; }
img { flex: none; border-radius: 3px; box-shadow: 0 0 0 1px #ffffff30; }
div { position: absolute; z-index: 5; inset-inline-end: 0; top: calc(100% + 10px); display: grid; grid-template-columns: 1fr 1fr; gap: 2px; width: max-content; max-width: calc(100vw - 40px); padding: 10px; background: #222e09; border: 1px solid var(--deep-line); border-radius: 12px; box-shadow: 0 12px 32px #0006; }
a { padding: 8px 12px; border-radius: 7px; display: flex; align-items: center; gap: 11px; color: #d9e3c4; text-decoration: none; }
a:hover, a[aria-current] { background: #ffffff14; color: #fff; }
@media (prefers-reduced-motion: no-preference) {
  [open] div { animation: open 0.16s ease-out; }
  @keyframes open { from { opacity: 0; translate: 0 -6px; } }
}
/* In the collapsed menu of a narrow screen the languages open in place. */
@supports selector(:popover-open) {
  @media screen and (width < 1100px) {
    details { position: static; }
    summary { justify-content: center; padding-block: 10px; }
    div { position: static; width: auto; max-width: none; margin-top: 10px; box-shadow: none; }
    /* The list must not move while `reveal` measures it. */
    [open] div { animation: none; }
  }
}
/* Without popovers the links wrap, so the languages belong to the header and not to their button. */
@supports not selector(:popover-open) {
  @media (max-width: 1099.98px) {
    details { position: static; }
    div { top: calc(100% - 4px); }
  }
}
@media (prefers-reduced-motion: reduce) { summary svg { transition: none; } }
</style>
