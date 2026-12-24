<script setup lang="ts">
import { computed } from 'vue';
import results from '../benchmarks.json';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';

const props = defineProps<{ name: string }>();
const { t, number } = useSite();

const digits = (value: number) => number(value, { maximumSignificantDigits: 2 });
type Sample = (typeof results.engines)[number];
/** Rows are scenarios and columns are engines. */
const engines = (scenarios: string[], cell: (sample: Sample) => string) => {
  const names = [...new Set(results.engines.map((r) => r.engine))];
  return {
    head: [t('bench.scenario'), ...names],
    rows: scenarios.map((id) => [
      t(`bench.${id}` as TextKey),
      ...names.map((engine) => {
        const sample = results.engines.find((r) => r.engine === engine && r.scenario === id);
        return sample ? cell(sample) : '–';
      }),
    ]),
  };
};
const table = computed(() => {
  if (props.name === 'engines') return engines(['U1', 'U2', 'U3', 'U4', 'U5'], (s) => digits(s.best_ns));
  if (props.name === 'threads') return engines(['U6', 'U7'], (s) => digits((s.threads * 1e3) / s.best_ns));
  return {
    head: [t('bench.server'), t('bench.best'), t('bench.median')],
    rows: results.servers.map((s) => [s.server, digits(s.best), digits(s.median)]),
  };
});
</script>

<template>
  <div class="scroll" :data-name="name">
    <table>
      <thead><tr><th v-for="x in table.head" :key="x">{{ x }}</th></tr></thead>
      <tbody>
        <tr v-for="row in table.rows" :key="row[0]">
          <th scope="row">{{ row[0] }}</th>
          <td v-for="(value, i) in row.slice(1)" :key="i">{{ value }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
table { min-width: 640px; }
th, td { padding-block: 9px; }
thead th { border-bottom: 2px solid var(--ink); font-size: 0.9rem; vertical-align: bottom; }
tbody th { font-weight: 500; }
td { font-variant-numeric: tabular-nums; }
/* The first engine or server is ours. */
[data-name='servers'] tbody tr:first-child > *, :not([data-name='servers']) > table td:nth-child(2) { font-weight: 650; }
</style>
