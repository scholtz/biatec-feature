<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import { get, request } from '../api';
import type { Experiment, Metric, Results } from '../api';
import { time } from '../format';
import { attempt, can } from '../state';

const props = defineProps<{ project: string; experiment: string }>();
const router = useRouter();
const data = ref<Experiment | null>(null);
const results = ref<Results | null>(null);
const path = `/projects/${props.project}/experiments`;
const total = computed(() => Object.values(results.value?.units ?? {}).reduce((a, b) => a + b, 0));

async function load() {
  const all = await get<Experiment[]>(path);
  data.value = all.find((x) => x.key === props.experiment) ?? null;
  if (!data.value) throw new Error('This experiment does not exist.');
  if (data.value.status !== 'draft') results.value = await get<Results>(`${path}/${props.experiment}/results`);
}
onMounted(() => attempt(load));
const timer = setInterval(() => data.value?.status === 'running' && load().catch(() => {}), 15_000);
onUnmounted(() => clearInterval(timer));

async function act(action: 'start' | 'stop', message: string) {
  if (action === 'stop' && !confirm('Stop collecting data? An experiment cannot be started again.')) return;
  await attempt(() => request('POST', `${path}/${props.experiment}/${action}`), message);
  await attempt(load);
}
async function remove() {
  if (!confirm('Delete this experiment and its data?')) return;
  if (await attempt(() => request('DELETE', `${path}/${props.experiment}`), 'Deleted')) await router.push(path);
}
const value = (m: Metric, mean: number) =>
  m.kind === 'conversion' ? `${(mean * 100).toFixed(2)}%` : mean.toLocaleString('en', { maximumFractionDigits: 3 });
const signed = (n: number) => `${n > 0 ? '+' : ''}${(n * 100).toFixed(1)}%`;
const probability = (p: number) => (p < 0.001 ? '< 0.001' : p.toFixed(3));
const labels = { better: 'Better', worse: 'Worse', inconclusive: 'No clear difference yet' };
</script>

<template>
  <template v-if="data">
    <div>
      <RouterLink :to="path" class="hint">Experiments</RouterLink>
      <div class="spread">
        <h1>{{ data.name }}</h1>
        <div v-if="can('editor', project, data.environment)" class="row">
          <button v-if="data.status === 'draft'" class="primary" @click="act('start', 'The experiment is running')">Start</button>
          <button v-if="data.status === 'running'" @click="act('stop', 'The experiment is stopped')">Stop</button>
          <button v-if="data.status !== 'running'" class="danger" @click="remove">Delete</button>
        </div>
      </div>
      <p v-if="data.hypothesis" class="muted">{{ data.hypothesis }}</p>
    </div>
    <div class="row">
      <span class="tag" :class="{ on: data.status === 'running' }">{{ data.status }}</span>
      <span>Flag <RouterLink class="mono" :to="`/projects/${project}/flags/${encodeURIComponent(data.flag)}?tab=${data.environment}`">{{ data.flag }}</RouterLink> in {{ data.environment }}</span>
      <span v-if="data.started_at" class="muted">{{ time(data.started_at) }} to {{ data.stopped_at ? time(data.stopped_at) : 'now' }}</span>
    </div>
    <p v-if="data.status === 'draft'" class="note">Turn the flag on in {{ data.environment }} and give everyone else a percentage split. Then start. The split cannot change while the experiment runs.</p>

    <template v-if="results">
      <p v-if="results.sample_ratio.mismatch" class="note bad"><b>The groups do not have the expected size.</b> The difference is not explained by chance (p = {{ probability(results.sample_ratio.p_value!) }}). Do not trust the results below. Often one variant fails before the exposure is recorded.</p>
      <p v-if="results.excluded_units" class="note warn">{{ results.excluded_units }} users saw more than one variant and are left out.</p>
      <p v-if="!total" class="note">No users yet. Data arrives a few seconds after the first evaluation.</p>
      <section v-for="m in results.metrics" :key="m.metric.event" class="panel">
        <div class="pad row"><h2 class="mono">{{ m.metric.event }}</h2><span class="muted">{{ m.metric.kind === 'conversion' ? 'share of users' : 'average per user' }}{{ m.metric.lower_is_better ? ', lower is better' : '' }}</span><span v-if="m.metric.guardrail" class="tag">guardrail</span></div>
        <div class="scroll">
          <table>
            <thead><tr><th>Variant</th><th class="number">Users</th><th class="number">Result</th><th class="number">Lift</th><th class="number">95% interval</th><th class="number">p, one look</th><th class="number">p, any time</th><th>Conclusion</th></tr></thead>
            <tbody>
              <tr v-for="v in m.variants" :key="v.variant">
                <td class="mono">{{ v.variant }}</td><td class="number">{{ v.units.toLocaleString('en') }}</td><td class="number">{{ value(m.metric, v.mean) }}</td>
                <template v-if="v.comparison">
                  <td class="number">{{ v.comparison.lift === null ? '–' : signed(v.comparison.lift) }}</td>
                  <td class="number">{{ value(m.metric, v.comparison.interval[0]) }} to {{ value(m.metric, v.comparison.interval[1]) }}</td>
                  <td class="number">{{ probability(v.comparison.p_value) }}</td><td class="number">{{ probability(v.comparison.sequential_p_value) }}</td>
                  <td><span class="tag" :class="{ on: v.verdict === 'better', bad: v.verdict === 'worse' }">{{ labels[v.verdict!] }}</span></td>
                </template>
                <td v-else colspan="5" class="muted">{{ v.variant === results.control ? 'Control' : 'At least 30 users per variant are needed' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </section>
      <p class="hint">The conclusion uses the sequential test ("any time"), so you may check as often as you like and stop when it is clear. The interval is for the difference to control.</p>
    </template>
  </template>
  <p v-else class="panel empty">Loading…</p>
</template>
