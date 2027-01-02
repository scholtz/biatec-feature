<script setup lang="ts">
import { GitPullRequest } from '@lucide/vue';
import { computed, onMounted, ref } from 'vue';
import { flagPath, get, request } from '../api';
import type { Change, ChangeRequest, Flag, Guard } from '../api';
import { attempt, can, loadShared, state } from '../state';
import PersonBadge from '../components/PersonBadge.vue';
import ChangeDiff from '../components/ChangeDiff.vue';
import { number, t, time } from '../i18n';

const props = defineProps<{ project: string }>();
const requests = ref<ChangeRequest[] | null>(null);
const current = ref<Record<string, unknown>>({});
const comments = ref<Record<string, string>>({});
const open = computed(() => requests.value?.filter((r) => r.status === 'open') ?? []);
const closed = computed(() => requests.value?.filter((r) => r.status !== 'open') ?? []);
const id = (c: Change) => JSON.stringify(c);

async function load() {
  requests.value = await get<ChangeRequest[]>(`/projects/${props.project}/change-requests`);
  const now: Record<string, unknown> = {};
  await Promise.all(
    open.value.flatMap((r) => r.change).map(async (c) => {
      // The flag may be gone, then the new state is shown alone.
      if (c.kind === 'flag_config') {
        const flag = await get<Flag>(flagPath(props.project, c.flag)).catch(() => null);
        now[id(c)] = flag?.environments[c.environment]?.config;
      } else if (c.kind === 'flag') {
        const flag = await get<Flag>(flagPath(props.project, c.flag)).catch(() => null);
        if (flag) now[id(c)] = Object.fromEntries(Object.keys(c.update).map((k) => [k, flag[k as keyof Flag]]));
      }
    }),
  );
  current.value = now;
}
onMounted(() => attempt(load));

const environment = (c: Change) => (c.kind === 'flag_config' || c.kind === 'rollout' || c.kind === 'guarded_rollout' ? c.environment : undefined);
const isOwn = (r: ChangeRequest) => (r.person ?? r.author_id) === state.me?.id;
const mayApprove = (r: ChangeRequest) => !isOwn(r) && r.change.every((c) => can('approver', props.project, environment(c)));

async function resolve(r: ChangeRequest, action: 'approve' | 'reject', message: string) {
  const body = { comment: comments.value[r.id] ?? '' };
  await attempt(() => request('POST', `/projects/${props.project}/change-requests/${r.id}/${action}`, body), message);
  await attempt(async () => {
    await load();
    await loadShared();
  });
}
// Whoever approves the rollout also approves what it does by itself.
const watches = (guard: Guard) =>
  `${t(guard.action === 'rollback' ? 'schedules.watchesRollback' : 'schedules.watchesPause', { events: guard.metrics.map((m) => `${m.event} (${t(m.kind === 'mean' ? 'experiments.average' : 'experiments.share')}) ${m.lower_is_better ? '↓' : '↑'}`).join(', ') })} ${t('schedules.minUnits')}: ${number(guard.min_units)}.`;
function subject(c: Change) {
  switch (c.kind) {
    case 'flag_config':
      return t('requests.flagIn', { flag: c.flag, environment: c.environment });
    case 'flag':
      return t('requests.flagProperties', { flag: c.flag });
    case 'segment':
      return t('requests.segment', { segment: c.segment.name });
    case 'delete_segment':
      return t('proposal.deleteSegment', { segment: c.segment });
    case 'rollout':
    case 'guarded_rollout':
      return t('requests.rollout', { flag: c.flag, environment: c.environment, percent: c.percent / 1000, to: c.to });
  }
}
const next = (c: Change) => (c.kind === 'flag_config' ? c.config : c.kind === 'flag' ? c.update : c.kind === 'segment' ? c.segment : null);
</script>

<template>
  <div><h1>{{ t('requests.title') }}</h1><p class="muted">{{ t('requests.subtitle') }}</p></div>
  <article v-for="r in open" :key="r.id" class="panel pad stack">
    <div class="head"><PersonBadge :name="r.author" /><div><h2>{{ r.title }}</h2><p class="hint">{{ r.author }}, {{ time(r.created_at) }}<template v-if="r.apply_at"> · {{ t('requests.applyAt', { time: time(r.apply_at) }) }}</template></p></div></div>
    <div v-for="(c, i) in r.change" :key="i" class="stack tight"><h3>{{ subject(c) }}</h3><p v-if="c.kind === 'guarded_rollout'" class="hint">{{ watches(c.guard) }}</p><ChangeDiff :before="current[id(c)]" :after="next(c)" /></div>
    <div v-if="mayApprove(r)" class="row">
      <input v-model="comments[r.id]" class="comment" :placeholder="t('requests.commentOptional')" :aria-label="t('requests.comment')" />
      <button class="primary" @click="resolve(r, 'approve', t('requests.approved'))">{{ t('requests.approve') }}</button>
      <button class="danger" @click="resolve(r, 'reject', t('requests.rejected'))">{{ t('requests.reject') }}</button>
    </div>
    <div v-else-if="isOwn(r)" class="row"><span class="muted">{{ t('requests.somebodyElse') }}</span><button @click="resolve(r, 'reject', t('requests.withdrawn'))">{{ t('requests.withdraw') }}</button></div>
  </article>
  <p v-if="requests && !open.length" class="panel empty"><GitPullRequest />{{ t('requests.empty') }}</p>
  <div v-if="closed.length" class="panel scroll">
    <table>
      <thead><tr><th>{{ t('requests.closed') }}</th><th>{{ t('common.status') }}</th><th>{{ t('requests.author') }}</th><th>{{ t('requests.reviewer') }}</th><th>{{ t('common.time') }}</th></tr></thead>
      <tbody>
        <tr v-for="r in closed" :key="r.id"><td>{{ r.title }}<p v-if="r.comment" class="hint">“{{ r.comment }}”</p></td><td><span class="tag" :class="{ on: r.status === 'applied' }">{{ t(`requestStatus.${r.status}`) }}</span></td><td>{{ r.author }}</td><td>{{ r.reviewer }}</td><td>{{ time(r.resolved_at) }}</td></tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
.tight { gap: 8px; }
.head { display: flex; gap: 12px; align-items: center; }
.head > div { min-width: 0; }
.comment { flex: 1 1 220px; width: auto; }
</style>
