<script setup lang="ts">
import { useSite } from '../i18n';
import { repository } from '../site';
import { groupTitle, text } from '../status';
import type { Group, Status } from '../status';
import { RichText } from '../text';

const props = defineProps<{ groups: Group[]; first: string; notes: string }>();
const { t } = useSite();
const order: Status[] = ['full', 'partial', 'sdk', 'none'];
const rows = props.groups.flatMap((g) => g.rows);
const totals = order.map((status) => ({ status, count: rows.filter((r) => r.status === status).length })).filter((x) => x.count);
const href = (evidence: string) => (evidence.startsWith('https:') ? evidence : `${repository}/blob/main/${evidence}`);
const label = (evidence: string) => evidence.split('/').at(-1);
</script>

<template>
  <ul class="totals"><li v-for="x in totals" :key="x.status"><span :class="x.status">{{ t(`status.${x.status}`) }}</span> {{ x.count }}</li></ul>
  <div class="scroll">
    <table>
      <thead><tr><th>{{ first }}</th><th>{{ t('status.status') }}</th><th>{{ notes }}</th><th>{{ t('status.evidence') }}</th></tr></thead>
      <tbody v-for="group in groups.filter((g) => g.rows.length > 0)" :key="group.id">
        <tr class="group"><th colspan="4" scope="rowgroup">{{ t(groupTitle(group)) }}</th></tr>
        <tr v-for="row in group.rows" :key="row.id">
          <th scope="row"><RichText :text="t(text(row, 'name'))" /></th>
          <td><span :class="row.status">{{ t(`status.${row.status}`) }}</span></td>
          <td class="note"><RichText :text="t(text(row, 'note'))" /></td>
          <td class="evidence"><a v-if="row.evidence" :href="href(row.evidence)">{{ label(row.evidence) }}</a><template v-else>–</template></td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
.totals { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 10px 26px; font-weight: 600; }
table { min-width: 820px; }
thead th { border-bottom: 2px solid var(--ink); }
.group th { padding-top: 30px; font-weight: 650; font-size: 1.1rem; }
tbody th { font-weight: 550; width: 27%; }
.note { color: var(--muted); }
.evidence { font-size: 0.88rem; }
span:is(.full, .partial, .sdk, .none) { display: inline-block; padding: 2px 10px; border-radius: 5px; font-size: 0.88rem; font-weight: 600; white-space: nowrap; }
.full { background: #e3f3c0; color: #3a560c; }
.partial { background: #fbe8cb; color: #774400; }
.sdk { background: #dfe6ea; color: #2f4552; }
.none { background: none; color: var(--muted); box-shadow: inset 0 0 0 1px var(--line); }
</style>
