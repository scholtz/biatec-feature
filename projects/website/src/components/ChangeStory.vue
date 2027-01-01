<script setup lang="ts">
import { History, Send, ShieldCheck } from '@lucide/vue';
import proposal from '../screenshots/proposal.png';
import review from '../screenshots/review.png';
import history from '../screenshots/audit.png';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';

const { t } = useSite();
const steps = [
  { id: 'ask', icon: Send, picture: proposal },
  { id: 'approve', icon: ShieldCheck, picture: review },
  { id: 'history', icon: History, picture: history },
] as const;
const say = (id: string, part: string) => t(`home.story.${id}.${part}` as TextKey);
</script>

<template>
  <ol>
    <li v-for="(step, i) in steps" :key="step.id">
      <div class="words">
        <div class="mark" aria-hidden="true"><span class="tile"><component :is="step.icon" :size="24" /></span><span class="number">0{{ i + 1 }}</span></div>
        <h3>{{ say(step.id, 'title') }}</h3>
        <p>{{ say(step.id, 'text') }}</p>
      </div>
      <a :href="step.picture" class="reveal" data-lightbox><img :src="step.picture" :alt="say(step.id, 'title')" width="1920" height="1200" loading="lazy" /></a>
    </li>
  </ol>
</template>

<style scoped>
ol { list-style: none; margin: 48px 0 0; padding: 0; display: grid; gap: clamp(40px, 6vw, 72px); }
li { display: grid; grid-template-columns: minmax(0, 4fr) minmax(0, 7fr); gap: 24px 56px; align-items: center; }
li:nth-child(even) .words { order: 2; }
li:nth-child(even) { grid-template-columns: minmax(0, 7fr) minmax(0, 4fr); }
.words { display: grid; gap: 14px; }
.mark { display: flex; align-items: center; gap: 14px; }
.tile { display: grid; place-items: center; width: 52px; height: 52px; border-radius: 14px; background: var(--deep); color: var(--tint); box-shadow: 0 10px 24px -12px #1a240580; }
.number { font: 600 0.95rem var(--mono); letter-spacing: 0.08em; color: var(--green); }
.number::after { content: ''; display: inline-block; width: 44px; height: 1px; margin-inline-start: 12px; vertical-align: middle; background: var(--line); }
h3 { font-size: 1.45rem; }
p { color: var(--muted); }
a { display: block; border-radius: 12px; overflow: hidden; border: 1px solid var(--line); box-shadow: 0 1px 2px #1a240512, 0 18px 44px -16px #1a24053d; }
img { display: block; width: 100%; height: auto; transition: scale 0.4s; }
a:hover img { scale: 1.015; }
@media (max-width: 760px) {
  li, li:nth-child(even) { grid-template-columns: minmax(0, 1fr); }
  li:nth-child(even) .words { order: 0; }
}
@media (prefers-reduced-motion: reduce) { img { transition: none; } }
</style>
