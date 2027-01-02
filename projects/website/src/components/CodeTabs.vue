<script lang="ts">
import { ref } from 'vue';

// Shared: who has chosen a language sees it in every sample.
const chosen = ref<string[]>([]);
</script>

<script setup lang="ts">
import { computed, nextTick, onMounted, ref as local, useId } from 'vue';
import CopyBox from './CopyBox.vue';

const props = defineProps<{ tabs: Record<string, string>; label: string }>();
const id = useId();
const labels = computed(() => Object.keys(props.tabs));
const active = computed(() => chosen.value.find((label) => label in props.tabs) ?? labels.value[0]);
// Without JavaScript every variant is shown, each under its name.
const ready = local(false);
onMounted(async () => {
  // Hiding the other variants moves what is below: go to the section of the address again,
  // unless the reader has already scrolled elsewhere. Measured before anything is hidden.
  const section = location.hash ? document.getElementById(location.hash.slice(1)) : null;
  const top = section?.getBoundingClientRect().top ?? -1;
  const atEnd = scrollY + innerHeight >= document.documentElement.scrollHeight - 2;
  const stillThere = top >= 0 && (top < 100 || atEnd);
  ready.value = true;
  if (!section || !stillThere) return;
  await nextTick();
  section.scrollIntoView({ behavior: 'instant' });
});
const buttons = local<HTMLButtonElement[]>([]);

function choose(label: string) {
  chosen.value = [label, ...chosen.value.filter((other) => other !== label)];
}
async function key(event: KeyboardEvent, index: number) {
  const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
  // With a modifier the arrows belong to the browser: Alt and Left goes back.
  if (!step || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  event.preventDefault();
  const next = (index + step + labels.value.length) % labels.value.length;
  choose(labels.value[next]);
  await nextTick();
  buttons.value[next]?.focus();
}
</script>

<template>
  <div class="tabs">
    <div v-if="ready" class="list" role="tablist" :aria-label="label" dir="ltr">
      <button v-for="(label, i) in labels" :id="`${id}-tab-${i}`" :key="label" ref="buttons" type="button" role="tab" :aria-selected="label === active" :aria-controls="`${id}-panel-${i}`" :tabindex="label === active ? 0 : -1" @click="choose(label)" @keydown="key($event, i)">{{ label }}</button>
    </div>
    <div v-for="(label, i) in labels" v-show="!ready || label === active" :id="`${id}-panel-${i}`" :key="label" :role="ready ? 'tabpanel' : undefined" :aria-labelledby="ready ? `${id}-tab-${i}` : undefined">
      <p v-if="!ready" class="name">{{ label }}</p>
      <CopyBox :text="tabs[label]" />
    </div>
  </div>
</template>

<style scoped>
.tabs { display: grid; gap: 10px; min-width: 0; }
.tabs > * { min-width: 0; }
.list { display: flex; flex-wrap: wrap; gap: 4px; border-bottom: 1px solid var(--line); }
.list button { font: inherit; font-size: 0.92rem; font-weight: 600; padding: 7px 14px; border: 0; border-bottom: 3px solid transparent; background: none; color: var(--muted); cursor: pointer; }
.list button:hover { color: var(--green); }
.list button[aria-selected='true'] { color: var(--green); border-bottom-color: var(--green); }
.name { font-weight: 650; }
</style>
