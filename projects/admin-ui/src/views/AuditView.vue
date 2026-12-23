<script setup lang="ts">
import { onMounted, ref } from 'vue';
import { get } from '../api';
import type { AuditEntry } from '../api';
import { time } from '../format';
import { attempt } from '../state';
import ChangeDiff from '../components/ChangeDiff.vue';

const props = defineProps<{ project?: string }>();
const entries = ref<AuditEntry[]>([]);
const more = ref(true);
const open = ref<number | null>(null);

async function load() {
  await attempt(async () => {
    const query = new URLSearchParams({ limit: '50' });
    if (props.project) query.set('project', props.project);
    if (entries.value.length) query.set('before', String(entries.value.at(-1)!.id));
    const page = await get<AuditEntry[]>(`/audit?${query}`);
    entries.value.push(...page);
    more.value = page.length === 50;
  });
}
onMounted(load);
</script>

<template>
  <div><h1>{{ project ? 'History' : 'Audit log' }}</h1><p class="muted">Every change with its author. Entries cannot be edited or deleted.</p></div>
  <div class="panel scroll">
    <table>
      <thead><tr><th>Time</th><th>Who</th><th>What</th><th>Where</th><th /></tr></thead>
      <tbody>
        <template v-for="x in entries" :key="x.id">
          <tr>
            <td class="nowrap">{{ time(x.at) }}</td><td>{{ x.actor }}</td>
            <td><span class="tag">{{ x.action }}</span> <span class="mono">{{ x.target }}</span></td>
            <td>{{ [project ? null : x.project, x.environment].filter(Boolean).join(' / ') }}</td>
            <td class="actions"><button v-if="x.before || x.after" class="quiet" :aria-expanded="open === x.id" @click="open = open === x.id ? null : x.id">Details</button></td>
          </tr>
          <tr v-if="open === x.id"><td colspan="5"><ChangeDiff :before="x.before" :after="x.after" /></td></tr>
        </template>
      </tbody>
    </table>
    <p v-if="!entries.length && !more" class="empty">Nothing happened yet.</p>
  </div>
  <div v-if="more && entries.length"><button @click="load">Load older entries</button></div>
</template>

<style scoped>
.nowrap { white-space: nowrap; }
</style>
