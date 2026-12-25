<script setup lang="ts">
import { ScrollText } from '@lucide/vue';
import { onMounted, ref } from 'vue';
import { get } from '../api';
import type { AuditEntry } from '../api';
import { attempt } from '../state';
import PersonBadge from '../components/PersonBadge.vue';
import ChangeDiff from '../components/ChangeDiff.vue';
import { isMessage, t, time } from '../i18n';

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
    // The server ends a page early when the next entry is very large.
    if (page.length && page.length < 50) {
      query.set('limit', '1');
      query.set('before', String(page.at(-1)!.id));
      more.value = (await get<AuditEntry[]>(`/audit?${query}`)).length > 0;
    } else more.value = page.length > 0;
    entries.value.push(...page);
  });
}
onMounted(load);
// Actions of a newer server are shown as they are.
function actionLabel(action: string) {
  const key = `action.${action}`;
  return isMessage(key) ? t(key) : action;
}
</script>

<template>
  <div><h1>{{ project ? t('audit.history') : t('audit.title') }}</h1><p class="muted">{{ t('audit.subtitle') }}</p></div>
  <div class="panel scroll">
    <table>
      <thead><tr><th>{{ t('common.time') }}</th><th>{{ t('common.who') }}</th><th>{{ t('audit.what') }}</th><th>{{ t('common.where') }}</th><th /></tr></thead>
      <tbody>
        <template v-for="x in entries" :key="x.id">
          <tr>
            <td class="nowrap">{{ time(x.at) }}</td><td><span class="actor"><PersonBadge :name="x.actor" />{{ x.actor }}</span></td>
            <td><span class="tag" :title="x.action">{{ actionLabel(x.action) }}</span> <span class="mono">{{ x.target }}</span></td>
            <td>{{ [project ? null : x.project, x.environment].filter(Boolean).join(' / ') }}</td>
            <td class="actions"><button v-if="x.before || x.after" class="quiet" :aria-expanded="open === x.id" @click="open = open === x.id ? null : x.id">{{ t('audit.details') }}</button></td>
          </tr>
          <tr v-if="open === x.id"><td colspan="5"><ChangeDiff :before="x.before" :after="x.after" /></td></tr>
        </template>
      </tbody>
    </table>
    <p v-if="!entries.length && !more" class="empty"><ScrollText />{{ t('audit.empty') }}</p>
  </div>
  <div v-if="more && entries.length"><button @click="load">{{ t('audit.older') }}</button></div>
</template>

<style scoped>
.actor { display: flex; align-items: center; gap: 9px; }
.actor .badge { width: 22px; height: 22px; font-size: 0.6rem; }
.nowrap { white-space: nowrap; }
</style>
