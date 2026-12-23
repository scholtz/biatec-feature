<script setup lang="ts">
import { ref } from 'vue';

const values = defineModel<unknown[]>({ required: true });
defineProps<{ options?: string[] }>();
const text = ref('');

function add() {
  // Lists are often pasted from a spreadsheet or a query result.
  const parts = text.value.split(/[\n\t,;]+/).map((p) => p.trim()).filter(Boolean);
  values.value = [...new Set([...values.value, ...parts])];
  text.value = '';
}
function select(event: Event) {
  const element = event.target as HTMLSelectElement;
  if (element.value) values.value = [...new Set([...values.value, element.value])];
  element.value = '';
}
</script>

<template>
  <div class="values">
    <span v-for="(value, i) in values.slice(0, 50)" :key="String(value)" class="tag">
      <span class="mono">{{ value }}</span>
      <button type="button" :aria-label="`Remove ${value}`" @click="values = values.filter((_, n) => n !== i)">✕</button>
    </span>
    <span v-if="values.length > 50" class="tag">and {{ values.length - 50 }} more</span>
    <select v-if="options" aria-label="Segment" @change="select">
      <option value="">{{ options.length ? 'Choose a segment…' : 'No segments yet' }}</option>
      <option v-for="o in options" :key="o" :value="o">{{ o }}</option>
    </select>
    <input v-else v-model="text" aria-label="Value" :placeholder="values.length ? 'add another' : 'value, Enter to add'" :required="values.length === 0" @keydown.enter.prevent="add" @blur="add" />
  </div>
</template>

<style scoped>
.values { display: flex; flex-wrap: wrap; gap: 4px; border: 1px solid var(--line); border-radius: 6px; background: var(--surface); padding: 3px; }
.values input, .values select { border: 0; flex: 1; width: auto; min-width: 110px; padding: 4px 6px; background: none; }
.values option { background: var(--surface); }
.tag { display: inline-flex; align-items: center; gap: 4px; color: var(--ink); white-space: normal; overflow-wrap: anywhere; }
.tag button { border: 0; background: none; padding: 0 2px; color: var(--muted); font-size: 0.75rem; }
</style>
