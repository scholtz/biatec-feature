<script setup lang="ts">
import { CalendarClock } from '@lucide/vue';
import { computed, onMounted, ref, watch } from 'vue';
import { ApiError, get, request } from '../api';
import type { Flag, FlagSummary, Schedule } from '../api';
import { attempt, can, environmentsOf, notify } from '../state';
import { t, time } from '../i18n';
import { heldUntil } from '../schedules';

const props = defineProps<{ project: string }>();
const schedules = ref<Schedule[] | null>(null);
const flags = ref<FlagSummary[]>([]);
const waiting = computed(() => schedules.value?.filter((s) => s.status === 'waiting') ?? []);
const done = computed(() => schedules.value?.filter((s) => s.status !== 'waiting') ?? []);

const flag = ref('');
const environment = ref('');
const to = ref('');
const detail = ref<Flag | null>(null);
const steps = ref([{ at: '', percent: 10 }]);
const busy = ref(false);

async function load() {
  schedules.value = await get<Schedule[]>(`/projects/${props.project}/schedules`);
}
onMounted(() =>
  attempt(async () => {
    await load();
    flags.value = (await get<FlagSummary[]>(`/projects/${props.project}/flags`)).filter((f) => !f.archived);
  }),
);
watch(flag, (key) =>
  attempt(async () => {
    detail.value = key ? await get<Flag>(`/projects/${props.project}/flags/${encodeURIComponent(key)}`) : null;
    to.value = '';
  }),
);

const variants = computed(() => Object.keys(detail.value?.variants ?? {}));
const planned = computed(() => steps.value.length > 0 && steps.value.every((s) => s.at && s.percent > 0 && s.percent <= 100));
const iso = (local: string) => new Date(local).toISOString();

function addStep() {
  const last = steps.value[steps.value.length - 1];
  steps.value.push({ at: '', percent: Math.min(100, (last?.percent ?? 0) * 2 || 10) });
}

async function plan() {
  busy.value = true;
  const body = { title: t('schedules.rolloutTitle', { flag: flag.value }), flag: flag.value, environment: environment.value, to: to.value, steps: steps.value.map((s) => ({ at: iso(s.at), percent: s.percent })) };
  try {
    const made = await request<{ mode: string }>('POST', `/projects/${props.project}/rollouts`, body);
    notify(t(made.mode === 'proposed' ? 'schedules.proposed' : 'schedules.planned'));
    await load();
  } catch (error) {
    notify(error instanceof ApiError || error instanceof Error ? error.message : String(error), true);
  }
  busy.value = false;
}

async function cancel(s: Schedule) {
  await attempt(() => request('DELETE', `/projects/${props.project}/schedules/${s.id}`), t('schedules.cancelled'));
  await attempt(load);
}
const environmentName = (c: Schedule['changes'][number]) => ('environment' in c ? c.environment : '');
</script>

<template>
  <div><h1>{{ t('schedules.title') }}</h1><p class="muted">{{ t('schedules.subtitle') }}</p></div>
  <div v-if="waiting.length" class="panel scroll">
    <table>
      <thead><tr><th>{{ t('schedules.change') }}</th><th>{{ t('schedules.due') }}</th><th>{{ t('requests.author') }}</th><th></th></tr></thead>
      <tbody>
        <tr v-for="s in waiting" :key="s.id">
          <td>{{ s.title }} <span class="hint">{{ s.changes.map(environmentName).filter(Boolean).join(', ') }}</span></td>
          <td>{{ time(s.due_at) }} <span v-if="heldUntil(s, waiting)" class="tag warn">{{ t('schedules.retrying', { time: time(heldUntil(s, waiting)) }) }}</span></td>
          <td>{{ s.author }}</td>
          <td><button v-if="can('editor', project)" @click="cancel(s)">{{ t('schedules.cancel') }}</button></td>
        </tr>
      </tbody>
    </table>
  </div>
  <p v-else-if="schedules" class="panel empty"><CalendarClock />{{ t('schedules.empty') }}</p>

  <section v-if="can('editor', project)" class="panel pad stack">
    <h2>{{ t('schedules.rollout') }}</h2>
    <p class="hint">{{ t('schedules.rolloutHint') }}</p>
    <div class="row">
      <label class="field">{{ t('schedules.flag') }}
        <select v-model="flag"><option value="" disabled></option><option v-for="f in flags" :key="f.key" :value="f.key">{{ f.key }}</option></select>
      </label>
      <label class="field">{{ t('schedules.environment') }}
        <select v-model="environment"><option value="" disabled></option><option v-for="e in environmentsOf(project)" :key="e.key" :value="e.key">{{ e.name }}</option></select>
      </label>
      <label class="field">{{ t('schedules.variant') }}
        <select v-model="to"><option value="" disabled></option><option v-for="v in variants" :key="v" :value="v">{{ v }}</option></select>
      </label>
    </div>
    <div v-for="(step, i) in steps" :key="i" class="row">
      <strong>{{ t('schedules.step', { n: i + 1 }) }}</strong>
      <label class="field">{{ t('schedules.at') }}<input v-model="step.at" type="datetime-local" required /></label>
      <label class="field">{{ t('schedules.percent') }}<input v-model.number="step.percent" type="number" min="0.001" max="100" step="any" required /></label>
      <button v-if="steps.length > 1" type="button" @click="steps.splice(i, 1)">{{ t('common.remove') }}</button>
    </div>
    <div class="row">
      <button type="button" :disabled="steps.length >= 20" @click="addStep">{{ t('schedules.addStep') }}</button>
      <button class="primary" :disabled="busy || !flag || !environment || !to || !planned" @click="plan">{{ t('schedules.plan') }}</button>
    </div>
  </section>

  <div v-if="done.length" class="panel scroll">
    <table>
      <thead><tr><th>{{ t('schedules.history') }}</th><th>{{ t('common.status') }}</th><th>{{ t('schedules.outcome') }}</th><th>{{ t('common.time') }}</th></tr></thead>
      <tbody>
        <tr v-for="s in done" :key="s.id"><td>{{ s.title }}</td><td><span class="tag" :class="{ on: s.status === 'applied' }">{{ t(`scheduleStatus.${s.status}`) }}</span></td><td>{{ s.outcome }}</td><td>{{ time(s.resolved_at) }}</td></tr>
      </tbody>
    </table>
  </div>
</template>
