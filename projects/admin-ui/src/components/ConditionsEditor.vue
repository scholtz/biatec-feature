<script setup lang="ts">
import type { Matcher, Segment } from '../api';
import { isSegmentOperator, needsValue, operators } from '../format';
import ValuesInput from './ValuesInput.vue';

const matcher = defineModel<Matcher>({ required: true });
const props = defineProps<{ segments?: Segment[]; disabled?: boolean }>();
const available = Object.entries(operators).filter(([o]) => props.segments || !isSegmentOperator(o));

function add() {
  matcher.value.conditions.push({ attribute: '', operator: 'one_of', values: [] });
}
function changed(index: number) {
  const condition = matcher.value.conditions[index];
  if (isSegmentOperator(condition.operator)) {
    condition.attribute = '';
    const known = new Set(props.segments?.map((s) => s.key));
    condition.values = condition.values.filter((v) => known.has(String(v)));
  }
  if (!needsValue(condition.operator)) condition.values = [];
}
</script>

<template>
  <fieldset :disabled="disabled">
    <label v-if="matcher.conditions.length > 1" class="row">
      <span>Match</span>
      <select v-model="matcher.match" class="fit"><option value="all">all conditions</option><option value="any">any condition</option></select>
    </label>
    <div v-for="(condition, i) in matcher.conditions" :key="i" class="condition">
      <input v-if="!isSegmentOperator(condition.operator)" v-model.trim="condition.attribute" aria-label="Attribute" placeholder="attribute, e.g. user.country" list="context-attributes" required class="mono" />
      <span v-else class="muted user">User</span>
      <select v-model="condition.operator" aria-label="Operator" @change="changed(i)">
        <option v-for="[value, label] in available" :key="value" :value="value">{{ label }}</option>
      </select>
      <ValuesInput v-if="needsValue(condition.operator)" v-model="condition.values" :options="isSegmentOperator(condition.operator) ? segments?.map((s) => s.key) : undefined" />
      <span v-else />
      <button type="button" class="quiet" aria-label="Remove condition" @click="matcher.conditions.splice(i, 1)">✕</button>
    </div>
    <button type="button" class="quiet add" @click="add">+ Add condition</button>
    <datalist id="context-attributes"><option value="targetingKey" /><option value="email" /><option value="country" /><option value="version" /><option value="plan" /></datalist>
  </fieldset>
</template>

<style scoped>
fieldset { border: 0; padding: 0; margin: 0; display: grid; gap: 8px; min-width: 0; }
.fit { width: auto; }
.condition { display: grid; grid-template-columns: minmax(120px, 1fr) minmax(140px, 190px) minmax(160px, 1.6fr) auto; gap: 8px; align-items: start; }
.user { padding: 8px 4px; }
.add { justify-self: start; }
@media (max-width: 760px) {
  .condition { grid-template-columns: minmax(0, 1fr) auto; border-left: 2px solid var(--line); padding-left: 10px; }
  .condition > :nth-child(1), .condition > :nth-child(2), .condition > :nth-child(3) { grid-column: 1; }
  .condition > button { grid-column: 2; grid-row: 1; }
}
</style>
