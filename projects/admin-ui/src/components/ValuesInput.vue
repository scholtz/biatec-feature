<script setup lang="ts">
import { ref } from 'vue';
import { t } from '../i18n';

const values = defineModel<unknown[]>({ required: true });
defineProps<{ options?: string[] }>();
const text = ref('');

function add() {
  // Lists are often pasted from a spreadsheet or a query result. Commas of other scripts
  // stay, because they can be a part of the value, for example of a Japanese address.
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
      <button type="button" :aria-label="t('values.remove', { value: String(value) })" @click="values = values.filter((_, n) => n !== i)">✕</button>
    </span>
    <span v-if="values.length > 50" class="tag">{{ t('values.more', { count: values.length - 50 }) }}</span>
    <select v-if="options" :aria-label="t('common.segment')" @change="select">
      <option value="">{{ options.length ? t('values.chooseSegment') : t('values.noSegments') }}</option>
      <option v-for="o in options" :key="o" :value="o">{{ o }}</option>
    </select>
    <input v-else v-model="text" :aria-label="t('common.value')" :placeholder="values.length ? t('values.another') : t('values.first')" :required="values.length === 0" @keydown.enter.prevent="add" @blur="add" />
  </div>
</template>

<style scoped>
.values { display: flex; flex-wrap: wrap; gap: 4px; border: 1px solid var(--line); border-radius: 6px; background: var(--surface); padding: 3px; }
.values input, .values select { border: 0; flex: 1; width: auto; min-width: 110px; padding: 4px 6px; background: none; }
.values option { background: var(--surface); }
.tag { display: inline-flex; align-items: center; gap: 4px; color: var(--ink); white-space: normal; overflow-wrap: anywhere; }
.tag button { border: 0; background: none; padding: 0 2px; color: var(--muted); font-size: 0.75rem; }
</style>
