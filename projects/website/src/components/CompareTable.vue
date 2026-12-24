<script setup lang="ts">
import type { Cell } from '../comparison';
import { key } from '../comparison';
import { useSite } from '../i18n';

defineProps<{ first: string; columns: string[]; groups: { title?: string; rows: { name: string; cells: Cell[] }[] }[] }>();
const { t } = useSite();
const label = (cell: Cell) => cell.text ?? (cell.mark && t(key('mark', cell.mark)));
</script>

<template>
  <div class="scroll" tabindex="0" role="region" :aria-label="first">
    <table>
      <thead><tr><th scope="col">{{ first }}</th><th v-for="name in columns" :key="name" scope="col">{{ name }}</th></tr></thead>
      <tbody v-for="(group, i) in groups" :key="i">
        <tr v-if="group.title" class="group"><th :colspan="columns.length + 1" scope="rowgroup"><span>{{ group.title }}</span></th></tr>
        <tr v-for="row in group.rows" :key="row.name">
          <th scope="row">{{ row.name }}</th>
          <td v-for="(cell, j) in row.cells" :key="j">
            <component :is="cell.href ? 'a' : 'span'" :href="cell.href" :class="cell.mark">{{ label(cell) }}</component>
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
table { font-size: 0.92rem; }
th, td { padding-inline-end: 14px; min-width: 92px; }
thead th { border-bottom: 2px solid var(--ink); vertical-align: bottom; }
.group th { padding-top: 28px; font-weight: 650; font-size: 1.08rem; }
tbody tr:not(.group) th { font-weight: 550; min-width: 210px; }
/* The names of the group and the row stay visible while the products scroll. */
.group span { position: sticky; inset-inline-start: 0; }
tr:not(.group) > th:first-child { position: sticky; inset-inline-start: 0; background: var(--ground); z-index: 1; }
td:nth-child(2) { font-weight: 600; }
thead th { font-weight: 650; }
.pass, .differs { white-space: nowrap; padding: 2px 9px; border-radius: 5px; font-weight: 600; }
.pass { background: #e3f3c0; color: #3a560c; }
.differs { background: #fbe8cb; color: #774400; }
:is(.unsupported, .files, .unclear, .notFound) { color: var(--muted); font-weight: 400; }
@media (max-width: 640px) { tbody tr:not(.group) th { min-width: 132px; } }
</style>
