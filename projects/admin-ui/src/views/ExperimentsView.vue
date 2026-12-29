<script setup lang="ts">
import { FlaskConical } from '@lucide/vue';
import { computed, onMounted, reactive, ref } from 'vue';
import { useRouter } from 'vue-router';
import { get, request } from '../api';
import type { Experiment, FlagSummary, Metric } from '../api';
import { keyPattern, toKey } from '../format';
import { attempt, can, environmentsOf } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import { number, t, time } from '../i18n';

const props = defineProps<{ project: string }>();
const router = useRouter();
const experiments = ref<Experiment[] | null>(null);
const flags = ref<FlagSummary[]>([]);
const creating = ref(false);
const metric = (): Metric => ({ event: '', kind: 'conversion', guardrail: false, lower_is_better: false });
const form = reactive({ name: '', key: '', hypothesis: '', environment: '', flag: '', control_variant: '', metrics: [metric()] });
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
  const key = form.key || toKey(form.name);
  if (await attempt(() => request('POST', `/projects/${props.project}/experiments`, { ...form, key }), t('experiments.draftCreated'))) {
    await router.push(`/projects/${props.project}/experiments/${key}`);
  }
}
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('experiments.title') }}</h1><p class="muted">{{ t('experiments.subtitle') }}</p></div>
    <button v-if="can('editor', project)" class="primary" @click="creating = true">{{ t('experiments.new') }}</button>
  </div>
  <div class="panel scroll">
    <table v-if="experiments?.length">
      <thead><tr><th>{{ t('experiments.experiment') }}</th><th>{{ t('common.flag') }}</th><th>{{ t('common.environment') }}</th><th>{{ t('common.status') }}</th><th class="number">{{ t('access.users') }}</th><th>{{ t('experiments.started') }}</th></tr></thead>
      <tbody>
        <tr v-for="x in experiments" :key="x.key">
          <td><RouterLink :to="`/projects/${project}/experiments/${x.key}`">{{ x.name }}</RouterLink></td>
          <td class="mono">{{ x.flag }}</td><td>{{ x.environment }}</td>
          <td><span class="tag" :class="{ on: x.status === 'running' }">{{ t(`experimentStatus.${x.status}`) }}</span></td>
          <td class="number">{{ number(x.units) }}</td><td>{{ time(x.started_at) }}</td>
        </tr>
      </tbody>
    </table>
    <p v-else class="empty"><FlaskConical v-if="experiments" />{{ experiments ? t('experiments.empty') : t('common.loading') }}</p>
  </div>

  <ModalDialog v-if="creating" :title="t('experiments.new')" @close="creating = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" required autofocus /></label>
      <label class="field">{{ t('common.key') }}<input v-model="form.key" class="mono" :placeholder="toKey(form.name)" :required="!toKey(form.name)" :pattern="keyPattern" /></label>
      <label class="field">{{ t('experiments.hypothesis') }}<textarea v-model="form.hypothesis" rows="2" :placeholder="t('experiments.hypothesisExample')" /></label>
      <div class="grid-2">
        <label class="field">{{ t('common.environment') }}<select v-model="form.environment" required><option v-for="e in environmentsOf(project)" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
        <label class="field">{{ t('common.flag') }}<select v-model="form.flag" required><option v-for="f in flags.filter((f) => !f.archived)" :key="f.key">{{ f.key }}</option></select></label>
        <label class="field">{{ t('experiments.control') }}<select v-model="form.control_variant" required><option v-for="v in variants" :key="v">{{ v }}</option></select></label>
      </div>
      <h3>{{ t('experiments.metrics') }}</h3>
      <div v-for="(m, i) in form.metrics" :key="i" class="metric">
        <input v-model.trim="m.event" class="mono" :placeholder="t('experiments.eventExample')" :aria-label="t('experiments.event')" required />
        <select v-model="m.kind" :aria-label="t('experiments.measure')"><option value="conversion">{{ t('experiments.share') }}</option><option value="mean">{{ t('experiments.average') }}</option></select>
        <label class="check"><input v-model="m.lower_is_better" type="checkbox" /> {{ t('experiments.lowerIsBetter') }}</label>
        <label class="check"><input v-model="m.guardrail" type="checkbox" /> {{ t('experiments.guardrail') }}</label>
        <button v-if="form.metrics.length > 1" type="button" class="quiet" :aria-label="t('experiments.removeMetric')" @click="form.metrics.splice(i, 1)">✕</button>
      </div>
      <button type="button" class="quiet" @click="form.metrics.push(metric())">{{ t('experiments.addMetric') }}</button>
      <div class="row"><button class="primary">{{ t('experiments.createDraft') }}</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
.metric { display: flex; flex-wrap: wrap; gap: 8px 14px; align-items: center; border-bottom: 1px solid var(--line); padding-bottom: 12px; }
.metric input:not([type='checkbox']) { flex: 1 1 200px; width: auto; }
.metric select { width: auto; }
form > .quiet { justify-self: start; }
</style>
