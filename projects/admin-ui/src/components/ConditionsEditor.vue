<script setup lang="ts">
import type { Matcher, Segment } from '../api';
import { isSegmentOperator, needsValue, operatorLabel, operators } from '../format';
import ValuesInput from './ValuesInput.vue';
import { t } from '../i18n';

const matcher = defineModel<Matcher>({ required: true });
const props = defineProps<{ segments?: Segment[]; disabled?: boolean }>();
const available = operators.filter((o) => props.segments || !isSegmentOperator(o));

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
      <span>{{ t('condition.match') }}</span>
      <select v-model="matcher.match" class="fit"><option value="all">{{ t('condition.all') }}</option><option value="any">{{ t('condition.any') }}</option></select>
    </label>
    <div v-for="(condition, i) in matcher.conditions" :key="i" class="condition">
      <input v-if="!isSegmentOperator(condition.operator)" v-model.trim="condition.attribute" :aria-label="t('condition.attribute')" :placeholder="t('condition.attributeExample')" list="context-attributes" maxlength="200" required class="mono" />
      <span v-else class="muted user">{{ t('condition.userSubject') }}</span>
      <select v-model="condition.operator" :aria-label="t('condition.operator')" @change="changed(i)">
        <option v-for="value in available" :key="value" :value="value">{{ operatorLabel(value) }}</option>
      </select>
      <ValuesInput v-if="needsValue(condition.operator)" v-model="condition.values" :options="isSegmentOperator(condition.operator) ? segments?.map((s) => s.key) : undefined" />
      <span v-else />
      <button type="button" class="quiet" :aria-label="t('condition.remove')" @click="matcher.conditions.splice(i, 1)">✕</button>
      <p v-if="condition.operator === 'before' || condition.operator === 'after'" class="hint date">{{ t('condition.dateHint', { example: '2027-01-31T12:00:00Z' }) }}</p>
    </div>
    <button type="button" class="quiet add" @click="add">{{ t('condition.add') }}</button>
    <datalist id="context-attributes"><option value="targetingKey" /><option value="email" /><option value="country" /><option value="version" /><option value="plan" /></datalist>
  </fieldset>
</template>

<style scoped>
fieldset { border: 0; padding: 0; margin: 0; display: grid; gap: 8px; min-width: 0; }
.fit { width: auto; }
.condition { display: grid; grid-template-columns: minmax(120px, 1fr) minmax(140px, 190px) minmax(160px, 1.6fr) auto; gap: 8px; align-items: start; }
.user { padding: 8px 4px; }
.date { grid-column: 1 / -1; margin: 0; }
.add { justify-self: start; }
@media (max-width: 760px) {
  .condition { grid-template-columns: minmax(0, 1fr) auto; border-inline-start: 2px solid var(--line); padding-inline-start: 10px; }
  .condition > :nth-child(1), .condition > :nth-child(2), .condition > :nth-child(3) { grid-column: 1; }
  .condition > button { grid-column: 2; grid-row: 1; }
}
</style>
