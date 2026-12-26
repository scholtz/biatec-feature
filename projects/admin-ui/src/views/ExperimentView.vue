<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import { get, request } from '../api';
import type { Comparison, Experiment, Metric, Results } from '../api';
import { attempt, can } from '../state';
import { Rich, number, t, time } from '../i18n';

const props = defineProps<{ project: string; experiment: string }>();
const router = useRouter();
const data = ref<Experiment | null>(null);
const results = ref<Results | null>(null);
const path = `/projects/${props.project}/experiments`;
const total = computed(() => Object.values(results.value?.units ?? {}).reduce((a, b) => a + b, 0));

async function load() {
  const all = await get<Experiment[]>(path);
  data.value = all.find((x) => x.key === props.experiment) ?? null;
  if (!data.value) throw new Error(t('experiment.missing'));
  if (data.value.status !== 'draft') results.value = await get<Results>(`${path}/${props.experiment}/results`);
}
onMounted(() => attempt(load));
// Results can take longer than the time between two questions.
let loading = false;
const timer = setInterval(async () => {
  if (loading || data.value?.status !== 'running') return;
  loading = true;
  await load().catch(() => {});
  loading = false;
}, 15_000);
onUnmounted(() => clearInterval(timer));

async function act(action: 'start' | 'stop', message: string) {
  if (action === 'stop' && !confirm(t('experiment.confirmStop'))) return;
  await attempt(() => request('POST', `${path}/${props.experiment}/${action}`), message);
  await attempt(load);
}
async function remove() {
  if (!confirm(t('experiment.confirmDelete'))) return;
  if (await attempt(() => request('DELETE', `${path}/${props.experiment}`), t('common.deleted'))) await router.push(path);
}
const percentage = (n: number, digits: number, signDisplay?: 'exceptZero') =>
  number(n, { style: 'percent', minimumFractionDigits: digits, maximumFractionDigits: digits, signDisplay });
const value = (m: Metric, mean: number) =>
  m.kind === 'conversion' ? percentage(mean, 2) : number(mean, { maximumFractionDigits: 3 });
/** Keeps a sign on the left of its number in Arabic too. */
const leftToRight = (text: string) => `\u2066${text}\u2069`;
/** With what the units did before, the same difference is more certain. */
const shown = (v: Results['metrics'][number]['variants'][number]): Comparison | null => v.adjusted?.comparison ?? v.comparison;
const signed = (n: number) => leftToRight(percentage(n, 1, 'exceptZero'));
const probability = (p: number) => (p < 0.001 ? leftToRight(`< ${number(0.001)}`) : number(p, { minimumFractionDigits: 3, maximumFractionDigits: 3 }));
</script>

<template>
  <template v-if="data">
    <div>
      <RouterLink :to="path" class="hint">{{ t('experiments.title') }}</RouterLink>
      <div class="spread">
        <h1>{{ data.name }}</h1>
        <div v-if="can('editor', project, data.environment)" class="row">
          <button v-if="data.status === 'draft'" class="primary" @click="act('start', t('experiment.started'))">{{ t('experiment.start') }}</button>
          <button v-if="data.status === 'running'" @click="act('stop', t('experiment.stopped'))">{{ t('experiment.stop') }}</button>
          <button v-if="data.status !== 'running'" class="danger" @click="remove">{{ t('common.delete') }}</button>
        </div>
      </div>
      <p v-if="data.hypothesis" class="muted">{{ data.hypothesis }}</p>
    </div>
    <div class="row">
      <span class="tag" :class="{ on: data.status === 'running' }">{{ t(`experimentStatus.${data.status}`) }}</span>
      <Rich message="experiment.flagIn"><template #flag><RouterLink class="mono" :to="`/projects/${project}/flags/${encodeURIComponent(data.flag)}?tab=${data.environment}`">{{ data.flag }}</RouterLink></template><template #environment>{{ data.environment }}</template></Rich>
      <span v-if="data.started_at" class="muted">{{ data.stopped_at ? t('experiment.period', { start: time(data.started_at), end: time(data.stopped_at) }) : t('experiment.since', { start: time(data.started_at) }) }}</span>
    </div>
    <p v-if="data.status === 'draft'" class="note">{{ t('experiment.draftHint', { environment: data.environment }) }}</p>

    <template v-if="results">
      <p v-if="results.sample_ratio.mismatch" class="note bad"><b>{{ t('experiment.mismatch') }}</b> {{ t('experiment.mismatchHint', { p: probability(results.sample_ratio.p_value!) }) }}</p>
      <p v-if="results.excluded_units" class="note warn">{{ t('experiment.excluded', { count: results.excluded_units }) }}</p>
      <p v-if="!total" class="note">{{ t('experiment.noUsers') }}</p>
      <section v-for="m in results.metrics" :key="m.metric.event" class="panel">
        <div class="pad row"><h2 class="mono">{{ m.metric.event }}</h2><span class="muted">{{ [t(`metric.${m.metric.kind}`), ...(m.metric.lower_is_better ? [t('experiments.lowerIsBetter')] : [])].join(', ') }}</span><span v-if="m.metric.guardrail" class="tag">{{ t('experiments.guardrail') }}</span></div>
        <div class="scroll">
          <table>
            <thead><tr><th>{{ t('common.variant') }}</th><th class="number">{{ t('access.users') }}</th><th class="number">{{ t('experiment.result') }}</th><th class="number">{{ t('experiment.lift') }}</th><th class="number">{{ t('experiment.interval') }}</th><th class="number">{{ t('experiment.pOnce') }}</th><th class="number">{{ t('experiment.pAlways') }}</th><th>{{ t('experiment.conclusion') }}</th></tr></thead>
            <tbody>
              <tr v-for="v in m.variants" :key="v.variant">
                <td class="mono">{{ v.variant }}</td><td class="number">{{ number(v.units) }}</td><td class="number">{{ value(m.metric, v.mean) }}</td>
                <template v-if="v.comparison">
                  <td class="number">{{ shown(v)!.lift === null ? '–' : signed(shown(v)!.lift!) }}</td>
                  <td class="number">{{ t('experiment.range', { from: value(m.metric, shown(v)!.interval[0]), to: value(m.metric, shown(v)!.interval[1]) }) }}</td>
                  <td class="number">{{ probability(shown(v)!.p_value) }}</td><td class="number">{{ probability(shown(v)!.sequential_p_value) }}</td>
                  <td><span class="tag" :class="{ on: v.verdict === 'better', bad: v.verdict === 'worse' }">{{ t(`verdict.${v.verdict!}`) }}</span></td>
                </template>
                <td v-else colspan="5" class="muted">{{ v.variant === results.control ? t('experiment.control') : t('experiment.tooFew') }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p v-for="v in m.variants.filter((x) => x.adjusted)" :key="v.variant" class="pad muted">{{ t('experiment.cuped', { variant: v.variant, theta: number(v.adjusted!.theta, { maximumFractionDigits: 2 }), correlation: number(v.adjusted!.correlation, { maximumFractionDigits: 2 }) }) }}</p>
      </section>
      <p class="hint">{{ t('experiment.explanation') }}</p>
    </template>
  </template>
  <p v-else class="panel empty">{{ t('common.loading') }}</p>
</template>
