<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { get } from '../api';
import { number, t } from '../i18n';

const props = defineProps<{ path: string; environment: string }>();
interface Row { environment: string; variant: string; day: string; count: number }
const rows = ref<Row[]>([]);
onMounted(async () => {
  rows.value = await get<Row[]>(`${props.path}/usage`).catch(() => []);
});
const totals = computed(() => {
  const sums = new Map<string, number>();
  for (const r of rows.value) {
    if (r.environment === props.environment) sums.set(r.variant, (sums.get(r.variant) ?? 0) + r.count);
  }
  const max = Math.max(1, ...sums.values());
  return [...sums].sort((a, b) => b[1] - a[1]).map(([variant, count]) => ({ variant, count, share: (100 * count) / max }));
});
</script>

<template>
  <section class="panel pad stack">
    <h2>{{ t('usage.title') }}</h2>
    <p v-if="!totals.length" class="muted">{{ t('usage.empty') }}</p>
    <div v-for="row in totals" :key="row.variant" class="line">
      <span class="mono">{{ row.variant || t('usage.default') }}</span><span class="number">{{ number(row.count) }}</span>
      <div><i :style="{ width: `${row.share}%` }" /></div>
    </div>
  </section>
</template>

<style scoped>
.line { display: grid; grid-template-columns: 1fr auto; gap: 2px 10px; }
.line div { grid-column: 1 / -1; height: 6px; background: var(--sunken); border-radius: 3px; }
.line i { display: block; height: 100%; background: var(--on); border-radius: 3px; }
</style>
