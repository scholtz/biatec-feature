<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { get } from '../api';
import { attempt } from '../state';
import { t } from '../i18n';

interface Item { name: string; used: number; max: number }
interface Day { day: string; count: number }
interface Usage {
  unlimited: boolean;
  limits: Item[];
  projects: { key: string; name: string; flags: Item }[];
  evaluations: Day[];
  changes: Day[];
  mails: Day[];
}

const usage = ref<Usage>();
onMounted(() => attempt(async () => (usage.value = await get<Usage>('/usage'))));

const label = (name: string) => t(`usage.${name}` as never);
const percent = (i: Item) => Math.min(100, Math.round((i.used / i.max) * 100));
const total = (days: Day[]) => days.reduce((sum, d) => sum + d.count, 0);
const series = computed(() => [
  { key: 'evaluations', days: usage.value?.evaluations ?? [] },
  { key: 'changes', days: usage.value?.changes ?? [] },
  { key: 'mails', days: usage.value?.mails ?? [] },
]);
/** The bar of the day is as high as its share of the busiest day. */
const height = (days: Day[], d: Day) => `${Math.max(4, Math.round((d.count / Math.max(1, ...days.map((x) => x.count))) * 100))}%`;
</script>

<template>
  <h1>{{ t('usage.page') }}</h1>
  <p class="hint">{{ t('usage.hint') }}</p>
  <p v-if="usage?.unlimited" class="note" role="status">{{ t('usage.unlimited') }}</p>
  <template v-if="usage">
    <section class="panel pad stack">
      <h2>{{ t('usage.limits') }}</h2>
      <div v-for="i in usage.limits" :key="i.name" class="meter">
        <div class="spread"><span>{{ label(i.name) }}</span><span class="muted">{{ i.used }} / {{ usage.unlimited ? '∞' : i.max }}</span></div>
        <progress v-if="!usage.unlimited" :value="i.used" :max="i.max" :class="{ full: !usage.unlimited && percent(i) >= 90 }" :aria-label="label(i.name)" />
      </div>
      <div v-for="p in usage.projects" :key="p.key" class="meter">
        <div class="spread"><span>{{ p.name }}: {{ t('usage.flags') }}</span><span class="muted">{{ p.flags.used }} / {{ usage.unlimited ? '∞' : p.flags.max }}</span></div>
        <progress v-if="!usage.unlimited" :value="p.flags.used" :max="p.flags.max" :class="{ full: !usage.unlimited && percent(p.flags) >= 90 }" :aria-label="p.name" />
      </div>
    </section>
    <section v-for="s in series" :key="s.key" class="panel pad stack">
      <div class="spread"><h2>{{ t(`usage.${s.key}` as never) }}</h2><strong>{{ total(s.days) }}</strong></div>
      <p class="hint">{{ t(`usage.${s.key}Hint` as never) }}</p>
      <div v-if="s.days.length" class="bars" role="img" :aria-label="`${t(`usage.${s.key}` as never)}: ${total(s.days)}`">
        <span v-for="d in s.days" :key="d.day" class="bar" :style="{ height: height(s.days, d) }" :title="`${d.day}: ${d.count}`" />
      </div>
      <p v-else class="muted">{{ t('usage.none') }}</p>
    </section>
  </template>
</template>

<style scoped>
.meter { display: grid; gap: 4px; }
.meter progress { width: 100%; height: 8px; accent-color: var(--on); }
.meter progress.full { accent-color: var(--warn); }
.bars { display: flex; align-items: flex-end; gap: 3px; height: 90px; }
.bar { flex: 1; min-width: 3px; background: var(--on); border-radius: 2px 2px 0 0; }
</style>
