<script setup lang="ts">
import { Check, Copy } from '@lucide/vue';
import { onMounted, ref } from 'vue';
import { useSite } from '../i18n';

// A code sample, or with `prose` a text in the language of the page.
const props = defineProps<{ text: string; prose?: boolean }>();
const { t } = useSite();
// Without JavaScript there is no button, and the text can still be selected.
const ready = ref(false);
const copied = ref(false);
const box = ref<HTMLElement>();
let timer: number | undefined;
onMounted(() => (ready.value = true));
async function copy() {
  try {
    await navigator.clipboard.writeText(props.text);
  } catch {
    // Not allowed here: select the text, so that the keyboard can copy it.
    getSelection()?.selectAllChildren(box.value!);
    return;
  }
  copied.value = true;
  clearTimeout(timer);
  timer = window.setTimeout(() => (copied.value = false), 2000);
}
</script>

<template>
  <div class="copybox">
    <p v-if="prose" ref="box" class="prose">{{ text }}</p>
    <pre v-else><code ref="box">{{ text }}</code></pre>
    <button type="button" :class="{ waiting: !ready }" @click="copy"><component :is="copied ? Check : Copy" :size="15" aria-hidden="true" /><span aria-live="polite">{{ t(copied ? 'copy.done' : 'copy.button') }}</span></button>
  </div>
</template>

<style scoped>
.copybox { display: grid; gap: 8px; min-width: 0; justify-items: end; }
pre, .prose { justify-self: stretch; min-width: 0; }
.prose { max-width: none; white-space: pre-line; padding: 16px 18px; border-radius: 10px; background: var(--ground); border: 1px solid var(--line); color: var(--ink); font-size: 0.95rem; overflow-wrap: anywhere; }
button { display: inline-flex; align-items: center; gap: 7px; font: inherit; font-size: 0.88rem; font-weight: 600; padding: 6px 14px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface); color: var(--green); cursor: pointer; }
/* Keeps its place, so that nothing moves when the button appears. */
.waiting { visibility: hidden; }
button:hover { border-color: var(--green); }
</style>
