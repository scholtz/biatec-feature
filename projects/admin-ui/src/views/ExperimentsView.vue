<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { useRouter } from 'vue-router';
import { get, request } from '../api';
import type { Experiment, FlagSummary, Metric } from '../api';
import { time, toKey } from '../format';
import { attempt, can, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';

const props = defineProps<{ project: string }>();
const router = useRouter();
const experiments = ref<Experiment[] | null>(null);
const flags = ref<FlagSummary[]>([]);
const creating = ref(false);
const metric = (): Metric => ({ event: '', kind: 'conversion', guardrail: false, lower_is_better: false });
const form = reactive({ name: '', hypothesis: '', environment: '', flag: '', control_variant: '', metrics: [metric()] });
const variants = computed(() => Object.keys(flags.value.find((f) => f.key === form.flag)?.variants ?? {}));

onMounted(() =>
  attempt(async () => {
    [experiments.value, flags.value] = await Promise.all([
      get<Experiment[]>(`/projects/${props.project}/experiments`),
      get<FlagSummary[]>(`/projects/${props.project}/flags`),
    ]);
  }),
);

async function create() {
  const key = toKey(form.name);
  if (await attempt(() => request('POST', `/projects/${props.project}/experiments`, { ...form, key }), 'Draft created')) {
    await router.push(`/projects/${props.project}/experiments/${key}`);
  }
}
</script>

<template>
  <div class="spread">
    <div><h1>Experiments</h1><p class="muted">Measure which variant of a flag works better.</p></div>
    <button v-if="can('editor', project)" class="primary" @click="creating = true">New experiment</button>
  </div>
  <div class="panel scroll">
    <table v-if="experiments?.length">
      <thead><tr><th>Experiment</th><th>Flag</th><th>Environment</th><th>Status</th><th class="number">Users</th><th>Started</th></tr></thead>
      <tbody>
        <tr v-for="x in experiments" :key="x.key">
          <td><RouterLink :to="`/projects/${project}/experiments/${x.key}`">{{ x.name }}</RouterLink></td>
          <td class="mono">{{ x.flag }}</td><td>{{ x.environment }}</td>
          <td><span class="tag" :class="{ on: x.status === 'running' }">{{ x.status }}</span></td>
          <td class="number">{{ x.units.toLocaleString('en') }}</td><td>{{ time(x.started_at) }}</td>
        </tr>
      </tbody>
    </table>
    <p v-else class="empty">{{ experiments ? 'No experiments yet. You need a flag that ends with a percentage split.' : 'Loading…' }}</p>
  </div>

  <ModalDialog v-if="creating" title="New experiment" @close="creating = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">Name<input v-model="form.name" required autofocus /></label>
      <label class="field">Hypothesis<textarea v-model="form.hypothesis" rows="2" placeholder="A shorter form increases sign-ups, because…" /></label>
      <div class="grid-2">
        <label class="field">Environment<select v-model="form.environment" required><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
        <label class="field">Flag<select v-model="form.flag" required><option v-for="f in flags.filter((f) => !f.archived)" :key="f.key">{{ f.key }}</option></select></label>
        <label class="field">Control variant<select v-model="form.control_variant" required><option v-for="v in variants" :key="v">{{ v }}</option></select></label>
      </div>
      <h3>Metrics</h3>
      <div v-for="(m, i) in form.metrics" :key="i" class="metric">
        <input v-model.trim="m.event" class="mono" placeholder="event name, e.g. purchase" aria-label="Event" required />
        <select v-model="m.kind" aria-label="Measure"><option value="conversion">Share of users</option><option value="mean">Average value</option></select>
        <label class="check"><input v-model="m.lower_is_better" type="checkbox" /> lower is better</label>
        <label class="check"><input v-model="m.guardrail" type="checkbox" /> guardrail</label>
        <button v-if="form.metrics.length > 1" type="button" class="quiet" aria-label="Remove metric" @click="form.metrics.splice(i, 1)">✕</button>
      </div>
      <button type="button" class="quiet" @click="form.metrics.push(metric())">+ Add metric</button>
      <div class="row"><button class="primary">Create draft</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
.metric { display: flex; flex-wrap: wrap; gap: 8px 14px; align-items: center; border-bottom: 1px solid var(--line); padding-bottom: 12px; }
.metric input:not([type='checkbox']) { flex: 1 1 200px; width: auto; }
.metric select { width: auto; }
form > .quiet { justify-self: start; }
</style>
