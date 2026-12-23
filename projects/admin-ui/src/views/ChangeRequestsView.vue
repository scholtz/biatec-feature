<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { flagPath, get, request } from '../api';
import type { Change, ChangeRequest, Flag } from '../api';
import { time } from '../format';
import { attempt, can, loadShared, state } from '../state';
import ChangeDiff from '../components/ChangeDiff.vue';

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

const environment = (c: Change) => (c.kind === 'flag_config' ? c.environment : undefined);
const mayApprove = (r: ChangeRequest) => r.author_id !== state.me?.id && r.change.every((c) => can('approver', props.project, environment(c)));

async function resolve(r: ChangeRequest, action: 'approve' | 'reject', message: string) {
  const body = { comment: comments.value[r.id] ?? '' };
  await attempt(() => request('POST', `/projects/${props.project}/change-requests/${r.id}/${action}`, body), message);
  await attempt(async () => {
    await load();
    await loadShared();
  });
}
const subject = (c: Change) =>
  ({ flag_config: () => `${(c as any).flag} in ${(c as any).environment}`, flag: () => `${(c as any).flag}, variants or settings`, segment: () => `Segment ${(c as any).segment.name}`, delete_segment: () => `Delete segment ${(c as any).segment}` })[c.kind]();
const next = (c: Change) => (c.kind === 'flag_config' ? c.config : c.kind === 'flag' ? c.update : c.kind === 'segment' ? c.segment : null);
</script>

<template>
  <div><h1>Change requests</h1><p class="muted">Changes to protected environments that wait for a second person.</p></div>
  <article v-for="r in open" :key="r.id" class="panel pad stack">
    <div><h2>{{ r.title }}</h2><p class="hint">{{ r.author }}, {{ time(r.created_at) }}</p></div>
    <div v-for="(c, i) in r.change" :key="i" class="stack tight"><h3>{{ subject(c) }}</h3><ChangeDiff :before="current[id(c)]" :after="next(c)" /></div>
    <div v-if="mayApprove(r)" class="row">
      <input v-model="comments[r.id]" class="comment" placeholder="Comment (optional)" aria-label="Comment" />
      <button class="primary" @click="resolve(r, 'approve', 'Approved and published')">Approve and publish</button>
      <button class="danger" @click="resolve(r, 'reject', 'Rejected')">Reject</button>
    </div>
    <div v-else-if="r.author_id === state.me?.id" class="row"><span class="muted">Somebody else has to approve this.</span><button @click="resolve(r, 'reject', 'Withdrawn')">Withdraw</button></div>
  </article>
  <p v-if="requests && !open.length" class="panel empty">Nothing is waiting for approval.</p>
  <div v-if="closed.length" class="panel scroll">
    <table>
      <thead><tr><th>Closed</th><th>Status</th><th>Author</th><th>Reviewer</th><th>Time</th></tr></thead>
      <tbody>
        <tr v-for="r in closed" :key="r.id"><td>{{ r.title }}<p v-if="r.comment" class="hint">“{{ r.comment }}”</p></td><td><span class="tag" :class="{ on: r.status === 'applied' }">{{ r.status }}</span></td><td>{{ r.author }}</td><td>{{ r.reviewer }}</td><td>{{ time(r.resolved_at) }}</td></tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
.tight { gap: 8px; }
.comment { flex: 1 1 220px; width: auto; }
</style>
