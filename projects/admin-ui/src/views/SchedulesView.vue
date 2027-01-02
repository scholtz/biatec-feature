<script setup lang="ts">
import { CalendarClock } from '@lucide/vue';
import { computed, onMounted, ref, watch } from 'vue';
import { ApiError, get, request } from '../api';
import type { Flag, FlagSummary, Guard, Measured, Schedule } from '../api';
import { attempt, can, environmentsOf, notify, state } from '../state';
import { number, t, time } from '../i18n';
import { own } from '../own-flags';
import { environments, groups, scopes, unfinished } from '../schedules';
import type { Group } from '../schedules';

const props = defineProps<{ project: string }>();
const schedules = ref<Schedule[] | null>(null);
const flags = ref<FlagSummary[]>([]);
const waiting = computed(() => groups(schedules.value ?? []));
const done = computed(() => schedules.value?.filter((s) => !unfinished(s)) ?? []);

const flag = ref('');
const environment = ref('');
const to = ref('');
const detail = ref<Flag | null>(null);
const steps = ref([{ at: '', percent: 10 }]);
const busy = ref(false);
const watching = ref(false);
const metric = (): Guard['metrics'][number] => ({ event: '', kind: 'conversion', lower_is_better: false });
const guard = ref<Guard>({ metrics: [metric()], action: 'pause', min_units: 100 });
/** What the rollouts show, by the key of their group, once somebody asked. */
const measured = ref<Record<string, Measured['reading']>>({});

async function measure(group: Group) {
  await attempt(async () => {
    // The last step: the earlier ones may have run since the list was loaded.
    const { id } = group.steps[group.steps.length - 1];
    const { reading } = await get<Measured>(`/projects/${props.project}/schedules/${id}/guard`);
    measured.value = { ...measured.value, [group.key]: reading };
  });
}
const watches = (g: Guard) =>
  `${t(g.action === 'rollback' ? 'schedules.watchesRollback' : 'schedules.watchesPause', { events: g.metrics.map((m) => `${m.event} (${t(m.kind === 'mean' ? 'experiments.average' : 'experiments.share')}) ${m.lower_is_better ? '↓' : '↑'}`).join(', ') })} ${t('schedules.minUnits')}: ${number(g.min_units)}.`;

async function load() {
  schedules.value = await get<Schedule[]>(`/projects/${props.project}/schedules`);
  // What was measured belongs to the steps as they were.
  measured.value = {};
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
/** What the server would refuse, so that the field can be corrected first. */
const guardFilled = computed(() => {
  const { metrics, min_units } = guard.value;
  const named = metrics.map((m) => `${m.kind} ${m.event}`);
  const fits = (event: string) => event !== '' && new TextEncoder().encode(event).length <= 100;
  return metrics.every((m) => fits(m.event)) && new Set(named).size === named.length
    && Number.isInteger(min_units) && min_units >= 30 && min_units <= 1_000_000;
});
// With metrics, every share below 100 percent needs a step after it that can be held back.
const guardable = computed(() => !watching.value || (steps.value.length > 1 && steps.value[steps.value.length - 1]?.percent === 100));
const iso = (local: string) => new Date(local).toISOString();

function addStep() {
  const last = steps.value[steps.value.length - 1];
  steps.value.push({ at: '', percent: Math.min(100, (last?.percent ?? 0) * 2 || 10) });
}

async function plan() {
  busy.value = true;
  const body = { title: t('schedules.rolloutTitle', { flag: flag.value }), flag: flag.value, environment: environment.value, to: to.value, steps: steps.value.map((s) => ({ at: iso(s.at), percent: s.percent })), guard: watching.value ? guard.value : undefined };
  try {
    const made = await request<{ mode: string }>('POST', `/projects/${props.project}/rollouts`, body);
    notify(t(made.mode === 'proposed' ? 'schedules.proposed' : 'schedules.planned'));
    await load();
  } catch (error) {
    notify(error instanceof ApiError || error instanceof Error ? error.message : String(error), true);
  }
  busy.value = false;
}

// A role can be limited to environments: it is needed in each that the change is about.
function may(role: 'editor' | 'approver', group: Group) {
  return scopes(group.steps[0]).every((e) => can(role, props.project, e));
}
// As for approving: an approved change is resumed by an approver who is not its author.
const mayResume = (group: Group) => {
  const { approved, person } = group.steps[0];
  return !approved || (person !== state.me?.id && may('approver', group));
};
// One action at a time: turning back pauses first, and nothing else may come in between.
async function act(group: Group, method: string, action: string, done: string) {
  busy.value = true;
  // The last step: the earlier ones may have run since the list was loaded.
  const { id } = group.steps[group.steps.length - 1];
  await attempt(() => request(method, `/projects/${props.project}/schedules/${id}${action}`), done);
  await attempt(load);
  busy.value = false;
}
const pause = (group: Group) => act(group, 'POST', '/pause', t('schedules.pausedNotice'));
const resume = (group: Group) => act(group, 'POST', '/resume', t('schedules.resumedNotice'));
type Rollback = { mode: 'applied' | 'proposed' | 'unchanged' | 'paused'; reason: string | null };
// Nothing was turned back when no step had run yet: the rollout is only cancelled.
const rollbackNotices = { applied: 'schedules.rolledBack', proposed: 'schedules.rollbackProposed', unchanged: 'schedules.cancelled' } as const;
async function rollback(group: Group) {
  if (!confirm(t('schedules.confirmRollback', { title: group.title }))) return;
  const { id } = group.steps[group.steps.length - 1];
  busy.value = true;
  await attempt(async () => {
    const { mode, reason } = await request<Rollback>('POST', `/projects/${props.project}/schedules/${id}/rollback`);
    if (mode === 'paused') notify(t('schedules.rollbackFailed', { reason: reason ?? '' }), true);
    else notify(t(rollbackNotices[mode]));
  });
  await attempt(load);
  busy.value = false;
}
async function cancel(group: Group) {
  if (confirm(t('schedules.confirmCancel', { title: group.title }))) await act(group, 'DELETE', '', t('schedules.cancelled'));
}
</script>

<template>
  <div><h1>{{ t('schedules.title') }}</h1><p class="muted">{{ t('schedules.subtitle') }}</p></div>
  <div v-if="waiting.length" class="panel scroll">
    <table>
      <thead><tr><th>{{ t('schedules.change') }}</th><th>{{ t('schedules.due') }}</th><th>{{ t('requests.author') }}</th><th></th></tr></thead>
      <tbody v-for="g in waiting" :key="g.key">
        <tr>
          <td>
            <strong>{{ g.title }}</strong> <span class="hint">{{ environments(g.steps[0]).join(', ') }}</span>
            <span v-if="g.paused" class="tag warn">{{ t('scheduleStatus.paused') }}</span>
            <div v-if="g.share !== null" class="hint">{{ t('schedules.progress', { percent: number(g.share), steps: number(g.steps.length) }) }}</div>
            <template v-if="g.guard">
              <div class="hint">{{ watches(g.guard) }}</div>
              <div v-if="g.steps[0].outcome" class="hint"><span class="tag warn">{{ g.steps[0].outcome }}</span></div>
              <button v-if="g.share" type="button" class="quiet" @click="measure(g)">{{ t('schedules.measure') }}</button>
              <template v-if="g.key in measured">
                <p v-if="!measured[g.key]" class="hint">{{ t('schedules.noMeasurement') }}</p>
                <div v-else class="hint">
                  {{ t(`schedules.guard_${measured[g.key]!.state}`) }}: {{ t('schedules.units', { control: number(measured[g.key]!.control_units), treatment: number(measured[g.key]!.treatment_units) }) }}
                  <div v-if="measured[g.key]!.reason">{{ measured[g.key]!.reason }}</div>
                  <div v-for="(m, i) in measured[g.key]!.metrics" :key="i" :class="{ 'tag warn': m.harm }"><span class="mono">{{ m.event }}</span> {{ number(m.control) }} → {{ number(m.treatment) }}</div>
                </div>
              </template>
            </template>
          </td>
          <td><template v-if="!g.steps[0].series">{{ time(g.steps[0].due_at) }} <span v-if="g.steps[0].retry_at" class="tag warn">{{ t('schedules.retrying', { time: time(g.steps[0].retry_at) }) }}</span></template></td>
          <td>{{ g.steps[0].author }}</td>
          <td>
            <div v-if="may('editor', g)" class="row">
              <button v-if="g.paused && mayResume(g)" :disabled="busy" @click="resume(g)">{{ t('schedules.resume') }}</button>
              <button v-if="!g.paused" :disabled="busy" @click="pause(g)">{{ t('schedules.pause') }}</button>
              <button v-if="g.share" :disabled="busy" @click="rollback(g)">{{ t('schedules.rollback') }}</button>
              <button :disabled="busy" @click="cancel(g)">{{ t('schedules.cancel') }}</button>
            </div>
          </td>
        </tr>
        <template v-if="g.steps[0].series">
          <tr v-for="s in g.steps" :key="s.id">
            <td class="hint">{{ s.title }}</td>
            <td>{{ time(s.due_at) }} <span v-if="s.retry_at && !(g.guard && g.steps[0].outcome?.startsWith('waiting'))" class="tag warn">{{ t('schedules.retrying', { time: time(s.retry_at) }) }}</span></td>
            <td></td>
            <td></td>
          </tr>
        </template>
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
    <label v-if="own.experiments" class="check"><input v-model="watching" type="checkbox" /> {{ t('schedules.watch') }}</label>
    <template v-if="watching">
      <p class="hint">{{ t('schedules.watchHint') }}</p>
      <div v-for="(m, i) in guard.metrics" :key="i" class="row">
        <input v-model.trim="m.event" class="mono" maxlength="100" :placeholder="t('experiments.eventExample')" :aria-label="t('experiments.event')" />
        <select v-model="m.kind" :aria-label="t('experiments.measure')"><option value="conversion">{{ t('experiments.share') }}</option><option value="mean">{{ t('experiments.average') }}</option></select>
        <label class="check"><input v-model="m.lower_is_better" type="checkbox" /> {{ t('experiments.lowerIsBetter') }}</label>
        <button v-if="guard.metrics.length > 1" type="button" class="quiet" :aria-label="t('experiments.removeMetric')" @click="guard.metrics.splice(i, 1)">✕</button>
      </div>
      <button type="button" class="quiet" :disabled="guard.metrics.length >= 5" @click="guard.metrics.push(metric())">{{ t('experiments.addMetric') }}</button>
      <div class="row">
        <label class="field">{{ t('schedules.action') }}
          <select v-model="guard.action"><option value="pause">{{ t('schedules.actionPause') }}</option><option value="rollback">{{ t('schedules.actionRollback') }}</option></select>
        </label>
        <label class="field">{{ t('schedules.minUnits') }}<input v-model.number="guard.min_units" type="number" min="30" max="1000000" step="1" /></label>
      </div>
    </template>
    <div class="row">
      <button type="button" :disabled="steps.length >= 20" @click="addStep">{{ t('schedules.addStep') }}</button>
      <button class="primary" :disabled="busy || !flag || !environment || !to || !planned || !guardable || (watching && !guardFilled)" @click="plan">{{ t('schedules.plan') }}</button>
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
