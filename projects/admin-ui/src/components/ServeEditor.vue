<script setup lang="ts">
import { computed } from 'vue';
import type { Serve, Weighted } from '../api';
import { percent } from '../format';
import { t } from '../i18n';

const serve = defineModel<Serve>({ required: true });
const props = defineProps<{ variants: string[]; disabled?: boolean; allowDefault?: boolean }>();

const split = computed(() => ('split' in serve.value ? serve.value : null));
const total = computed(() => split.value?.split.reduce((sum, s) => sum + s.weight, 0) ?? 0);
const single = computed({
  get: () => ('split' in serve.value ? '' : (serve.value.variant ?? '')),
  set: (variant: string) => (serve.value = { variant: variant || null }),
});

function choose(event: Event) {
  if ((event.target as HTMLSelectElement).value === 'one') {
    serve.value = { variant: split.value?.split[0]?.variant ?? props.variants[0] };
    return;
  }
  const share = Math.floor(100_000 / props.variants.length);
  const parts: Weighted[] = props.variants.map((variant) => ({ variant, weight: share }));
  parts[0].weight += 100_000 - share * parts.length;
  serve.value = { split: parts, bucket_by: null };
}
/** With two variants the other one follows, so the sum stays complete. */
function setWeight(index: number, event: Event) {
  const parts = split.value!.split;
  const value = Number((event.target as HTMLInputElement).value);
  parts[index].weight = Math.round(Math.min(100, Math.max(0, value || 0)) * 1000);
  if (parts.length === 2) parts[1 - index].weight = 100_000 - parts[index].weight;
}
function setBucket(event: Event) {
  split.value!.bucket_by = (event.target as HTMLInputElement).value.trim() || null;
}
</script>

<template>
  <fieldset :disabled="disabled">
    <div class="row">
      <select class="fit" :aria-label="t('serve.how')" :value="split ? 'split' : 'one'" @change="choose">
        <option value="one">{{ t('serve.one') }}</option>
        <option value="split">{{ t('serve.split') }}</option>
      </select>
      <select v-if="!split" v-model="single" class="fit" :aria-label="t('common.variant')">
        <option v-if="allowDefault || single === ''" value="">{{ t('common.applicationDefault') }}</option>
        <option v-for="v in variants" :key="v">{{ v }}</option>
      </select>
    </div>
    <template v-if="split">
      <div class="bar" aria-hidden="true">
        <span v-for="(part, i) in split.split" :key="part.variant" :class="`v${i % 5}`" :style="{ width: `${part.weight / 1000}%` }" />
      </div>
      <div class="parts">
        <label v-for="(part, i) in split.split" :key="part.variant" class="row">
          <i :class="`v${i % 5}`" /><span class="mono">{{ part.variant }}</span>
          <input type="number" min="0" max="100" step="0.001" :value="part.weight / 1000" @change="setWeight(i, $event)" /> %
        </label>
      </div>
      <p v-if="total !== 100_000" class="note bad">{{ t('serve.sum', { total: percent(total), expected: percent(100_000) }) }}</p>
      <label class="row hint">{{ t('serve.bucket') }}
        <input class="fit mono" :value="split.bucket_by ?? ''" placeholder="targetingKey" @change="setBucket" />
      </label>
    </template>
  </fieldset>
</template>

<style scoped>
fieldset { border: 0; margin: 0; padding: 0; display: grid; gap: 10px; min-width: 0; }
.fit { width: auto; }
.bar { display: flex; height: 10px; border-radius: 5px; overflow: hidden; background: var(--sunken); gap: 2px; }
.parts { display: flex; flex-wrap: wrap; gap: 8px 22px; }
.parts input { width: 96px; }
.parts i { width: 10px; height: 10px; border-radius: 2px; }
.v0 { background: #7fb51c; }
.v1 { background: #d9822b; }
.v2 { background: #4a7fd1; }
.v3 { background: #b0529c; }
.v4 { background: #858b7a; }
</style>
