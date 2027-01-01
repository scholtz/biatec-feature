<script setup lang="ts">
import { Heart } from '@lucide/vue';
import { computed, onMounted, ref } from 'vue';
import { useSite } from '../i18n';
import { guides } from '../pages';
import { onStage, repository, service, sponsors, stageApp } from '../site';
import { Article, headings } from '../text';

const props = defineProps<{ path: string }>();
const { t, article, link } = useSite();
/** The part about the hosted service is shown from the day the service is open. */
const withoutClosed = (all: string[]) => {
  if (service.live) return all;
  const start = all.findIndex((block) => block.startsWith('## {#hosted} '));
  if (start < 0) return all;
  const end = all.findIndex((block, i) => i > start && block.startsWith('## '));
  return [...all.slice(0, start), ...all.slice(end < 0 ? all.length : end)];
};
const blocks = computed(() => withoutClosed(article(guides[props.path].article)));
const order = Object.keys(guides);
// As in the header: the stage website leads to the stage service.
const app = ref(service.app);
onMounted(() => { if (onStage()) app.value = stageApp; });
const next = computed(() => order[order.indexOf(props.path) + 1]);
</script>

<template>
  <div class="wrap page">
    <nav :aria-label="t('docs.contents')">
      <template v-for="(guide, to) in guides" :key="to">
        <a :href="link(to)" :aria-current="path === to ? 'page' : undefined">{{ t(guide.title) }}</a>
        <template v-if="path === to"><a v-for="x in headings(blocks)" :key="x.id" class="part" :href="`#${x.id}`">{{ x.title }}</a></template>
      </template>
    </nav>
    <article>
      <aside v-if="path === '/docs'" class="promo">
        <h2>{{ t('docs.promo.title') }}</h2>
        <p>{{ t('docs.promo.text') }}</p>
        <div>
          <a class="button" :href="app">{{ t('docs.promo.start') }}</a>
          <a class="button plain" :href="`${repository}/issues/new`">{{ t('docs.promo.custom') }}</a>
          <a class="button plain" :href="sponsors"><Heart :size="17" aria-hidden="true" />{{ t('sponsor.button') }}</a>
        </div>
      </aside>
      <Article :blocks="blocks" />
      <p v-if="next" class="next">{{ t('docs.next') }} <a :href="link(next)">{{ t(guides[next].title) }}</a></p>
    </article>
  </div>
</template>

<style scoped>
.page { display: grid; grid-template-columns: 230px minmax(0, 1fr); gap: 56px; padding-block: 56px 88px; }
nav { position: sticky; top: 28px; align-self: start; display: grid; gap: 9px; font-size: 0.95rem; }
nav a { color: var(--ink); text-decoration: none; }
nav a:hover { color: var(--green); text-decoration: underline; }
nav a[aria-current] { color: var(--green); font-weight: 650; }
nav .part { color: var(--muted); margin-inline-start: 14px; font-size: 0.9rem; }
article { display: grid; gap: 18px; min-width: 0; }
article > :deep(*) { min-width: 0; }
article :deep(h1) { font-size: clamp(2.1rem, 4.5vw, 3rem); }
article :deep(h2) { font-size: 1.5rem; margin-top: 34px; scroll-margin-top: 24px; }
article :deep(:is(p, li)) { max-width: 70ch; }
article :deep(:is(ul, ol)) { margin: 0; padding-inline-start: 1.4em; display: grid; gap: 8px; }
article :deep(figure) { margin: 8px 0; }
article :deep(img) { display: block; width: 100%; height: auto; border: 1px solid var(--line); border-radius: 10px; }
article :deep(figcaption) { margin-top: 8px; font-size: 0.9rem; color: var(--muted); }
.promo { display: grid; gap: 14px; padding: clamp(22px, 3vw, 32px); border-radius: 16px; color: #cfdab8; background: radial-gradient(520px 300px at 92% 0, #41600e 0, transparent 70%), var(--deep); }
.promo h2 { color: #fff; margin: 0; }
.promo div { display: flex; flex-wrap: wrap; gap: 12px; margin-top: 6px; }
.promo .button { background: var(--tint); color: var(--deep); }
.promo .button.plain { background: none; color: #fff; }
.next { margin-top: 30px; padding-top: 18px; border-top: 1px solid var(--line); }
@media (max-width: 860px) { .page { grid-template-columns: minmax(0, 1fr); gap: 32px; } nav { position: static; } }
</style>
