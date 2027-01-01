<script setup lang="ts">
import { Bot } from '@lucide/vue';
import { computed, onMounted, ref } from 'vue';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { guides } from '../pages';
import { onStage, site, stageSite } from '../site';
import CopyBox from './CopyBox.vue';

const props = defineProps<{ path: string }>();
const { t, link } = useSite();
const assistants = '/docs/assistants';
// The stage website sends the agent to its own pages. Known only in the browser.
const base = ref(site);
onMounted(() => { if (onStage()) base.value = stageSite; });
// What to do, and then what every agent should know, with the address of this page.
const prompt = computed(() => [
  t(guides[props.path].prompt),
  t('docs.prompt.common' as TextKey)
    .replaceAll('{url}', base.value + link(props.path))
    .replaceAll('{assistants}', base.value + link(assistants)),
].join('\n\n'));
</script>

<template>
  <aside class="agent">
    <p class="title"><span class="tile"><Bot :size="20" aria-hidden="true" /></span>{{ t('docs.prompt.title') }}</p>
    <p class="about">{{ t('docs.prompt.text') }} <a v-if="path !== assistants" :href="link(assistants)">{{ t('docs.prompt.mcp') }}</a></p>
    <CopyBox :key="path" :text="prompt" prose />
  </aside>
</template>

<style scoped>
.agent { display: grid; gap: 12px; padding: clamp(18px, 2.4vw, 24px); border-radius: 14px; background: var(--surface); border: 1px solid var(--line); border-top: 3px solid var(--lime); }
.title { display: flex; align-items: center; gap: 12px; font-size: 1.12rem; font-weight: 650; }
.tile { display: grid; place-items: center; width: 36px; height: 36px; border-radius: 9px; background: linear-gradient(160deg, #f1f9de, #dff0b6); color: var(--green); }
.about { color: var(--muted); font-size: 0.95rem; }
</style>
