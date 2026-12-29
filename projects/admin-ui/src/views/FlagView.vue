<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { flagPath, get, request } from '../api';
import type { AuditEntry, Flag, FlagConfig, Rule, Segment } from '../api';
import { clone, describeServe } from '../format';
import { own } from '../own-flags';
import { attempt, can, environmentsOf, state, submit } from '../state';
import ScheduleDialog from '../components/ScheduleDialog.vue';
import ConditionsEditor from '../components/ConditionsEditor.vue';
import FlagProperties from '../components/FlagProperties.vue';
import FlagTrial from '../components/FlagTrial.vue';
import FlagUsage from '../components/FlagUsage.vue';
import ServeEditor from '../components/ServeEditor.vue';
import { Rich, t, time } from '../i18n';

const props = defineProps<{ project: string; flag: string }>();
const route = useRoute();
const router = useRouter();
const data = ref<Flag | null>(null);
const segments = ref<Segment[]>([]);
const history = ref<AuditEntry[]>([]);
const tab = ref(String(route.query.tab ?? ''));
const draft = ref<FlagConfig | null>(null);
const custom = ref('');
const useCustom = ref(false);
const saving = ref(false);
const path = computed(() => flagPath(props.project, props.flag));

const environment = computed(() => state.environments.find((e) => e.key === tab.value));
const saved = computed(() => data.value?.environments[tab.value]);
const variants = computed(() => Object.keys(data.value?.variants ?? {}));
const editable = computed(() => !data.value?.archived && can('editor', props.project, tab.value));

/** What would be sent. `undefined` while the JsonLogic is not valid JSON. */
const result = computed<FlagConfig | undefined>(() => {
  if (!draft.value) return undefined;
  try {
    return { ...draft.value, custom: useCustom.value ? JSON.parse(custom.value) : null };
  } catch {
    return undefined;
  }
});
const dirty = computed(() => !!saved.value && JSON.stringify(result.value) !== JSON.stringify(saved.value.config));

function reset() {
  draft.value = saved.value ? clone(saved.value.config) : null;
  useCustom.value = draft.value?.custom != null;
  custom.value = useCustom.value ? JSON.stringify(draft.value!.custom, null, 2) : '{ "if": [ { "in": [ "@example.com", { "var": "email" } ] }, "on", null ] }';
}

async function load() {
  await attempt(async () => {
    [data.value, segments.value] = await Promise.all([
      get<Flag>(path.value),
      get<Segment[]>(`/projects/${props.project}/segments`),
    ]);
    // Also for a link to an environment that is out of reach.
    const reach = environmentsOf(props.project);
    if (tab.value !== 'properties' && !reach.some((e) => e.key === tab.value)) tab.value = reach[0]?.key ?? 'properties';
    reset();
    await loadHistory();
  });
}
async function loadHistory() {
  if (!environment.value) return;
  const query = new URLSearchParams({ project: props.project, target: props.flag, environment: tab.value, limit: '20' });
  history.value = await get<AuditEntry[]>(`/audit?${query}`);
}
onMounted(load);
watch(tab, (value) => {
  void router.replace({ query: { tab: value } });
  reset();
  void attempt(loadHistory);
});

function change(to: string) {
  if (!dirty.value || confirm(t('flag.confirmDiscard'))) tab.value = to;
}

const scheduling = ref(false);
async function scheduled(done: boolean) {
  scheduling.value = false;
  if (done) await load();
}

async function save(config: FlagConfig, title: string) {
  saving.value = true;
  const done = await submit(props.project, { kind: 'flag_config', flag: props.flag, environment: tab.value, config, version: saved.value!.version }, title);
  if (done !== undefined) await load();
  saving.value = false;
}
function toggle(event: Event) {
  const element = event.target as HTMLInputElement;
  const enabled = element.checked;
  element.checked = !enabled;
  if (dirty.value) {
    // Together with the other edits, when they are saved.
    draft.value!.enabled = enabled;
    return;
  }
  void save({ ...clone(saved.value!.config), enabled }, t(enabled ? 'proposal.turnOn' : 'proposal.turnOff', { flag: props.flag, environment: environment.value!.name }));
}
async function kill() {
  if (!confirm(t('flag.confirmKill', { flag: props.flag, environment: environment.value!.name }))) return;
  await attempt(() => request('POST', `${path.value}/environments/${tab.value}/kill`), t('flag.killed'));
  await load();
}
function addRule() {
  const rule: Rule = { name: '', match: 'all', conditions: [{ attribute: '', operator: 'one_of', values: [] }], serve: { variant: variants.value[0] } };
  draft.value!.rules.push(rule);
}
function move(index: number, by: number) {
  const [rule] = draft.value!.rules.splice(index, 1);
  draft.value!.rules.splice(index + by, 0, rule);
}
const historyLabel = (entry: AuditEntry) =>
  t(entry.action === 'flag.enable' ? 'flag.turnedOn' : entry.action === 'flag.disable' ? 'flag.turnedOff' : 'flag.changed');
const restorable = (entry: AuditEntry) => entry.action.startsWith('flag.') && entry.before !== null && 'fallthrough' in (entry.before as object);
function restore(entry: AuditEntry) {
  draft.value = clone(entry.before as FlagConfig);
  useCustom.value = draft.value.custom != null;
  if (useCustom.value) custom.value = JSON.stringify(draft.value.custom, null, 2);
}
</script>

<template>
  <template v-if="data">
    <div>
      <RouterLink :to="`/projects/${project}/flags`" class="hint">{{ t('flags.title') }}</RouterLink>
      <div class="spread">
        <h1 class="mono">{{ data.key }}</h1>
        <div class="row">
          <span class="tag">{{ t(`kind.${data.kind}`) }}</span><span class="tag">{{ data.type }}</span>
          <span v-if="data.client_visible" class="tag">{{ t('flag.visible') }}</span>
          <span v-if="data.archived" class="tag warn">{{ t('flag.archivedTag') }}</span>
        </div>
      </div>
      <p v-if="data.description" class="muted">{{ data.description }}</p>
    </div>

    <div class="tabs" role="tablist">
      <button v-for="e in environmentsOf(project)" :key="e.key" role="tab" :aria-selected="tab === e.key" @click="change(e.key)">
        <i :class="{ on: data.environments[e.key]?.config.enabled }" />{{ e.name }}
      </button>
      <button role="tab" :aria-selected="tab === 'properties'" @click="change('properties')">{{ t('flag.properties') }}</button>
    </div>

    <FlagProperties :key="data.version" v-if="tab === 'properties'" :project="project" :flag="data" @changed="load" @deleted="router.push(`/projects/${project}/flags`)" />

    <div v-else-if="draft && environment" class="columns">
      <form class="stack" @submit.prevent="save(result!, t('proposal.change', { flag, environment: environment!.name }))">
        <section class="panel pad stack">
          <div class="spread">
            <label class="row state">
              <input type="checkbox" role="switch" class="switch" :checked="draft.enabled" :disabled="!editable || saving" @change="toggle" />
              <b>{{ t(draft.enabled ? 'flag.onIn' : 'flag.offIn', { environment: environment.name }) }}</b>
            </label>
            <div class="row">
              <span v-if="environment.needs_approval" class="tag warn">{{ t('flag.protected') }}</span>
              <button v-if="environment.needs_approval && saved!.config.enabled && can('approver', project, tab)" type="button" class="danger" @click="kill">{{ t('flag.kill') }}</button>
            </div>
          </div>
          <label class="row">{{ t('flag.whileOff') }}
            <select v-model="draft.off_variant" class="fit" :disabled="!editable"><option :value="null">{{ t('common.applicationDefault') }}</option><option v-for="v in variants" :key="v" :value="v">{{ v }}</option></select>
          </label>
        </section>

        <section v-if="useCustom" class="panel pad stack">
          <div class="spread"><h2>{{ t('flag.custom') }}</h2><button type="button" class="quiet" :disabled="!editable" @click="useCustom = false">{{ t('flag.useRules') }}</button></div>
          <textarea v-model="custom" class="mono" rows="12" spellcheck="false" :disabled="!editable" aria-label="JsonLogic" />
          <p v-if="!result" class="note bad">{{ t('error.json') }}</p>
          <p class="hint"><Rich message="flag.logicHint"><template #format><a href="https://flagd.dev/reference/flag-definitions/" target="_blank" rel="noopener noreferrer">{{ t('flag.logicFormat') }}</a></template></Rich></p>
        </section>

        <template v-else>
          <section v-for="(rule, i) in draft.rules" :key="i" class="panel pad stack">
            <div class="spread">
              <div class="row title"><b>{{ i + 1 }}.</b><input v-model="rule.name" :placeholder="t('flag.ruleName')" :aria-label="t('flag.nameOfRule', { number: i + 1 })" :disabled="!editable" /></div>
              <div v-if="editable" class="row">
                <button type="button" class="quiet" :disabled="i === 0" :aria-label="t('flag.moveUp')" @click="move(i, -1)">↑</button>
                <button type="button" class="quiet" :disabled="i === draft.rules.length - 1" :aria-label="t('flag.moveDown')" @click="move(i, 1)">↓</button>
                <button type="button" class="quiet" @click="draft.rules.splice(i, 1)">{{ t('common.remove') }}</button>
              </div>
            </div>
            <h3>{{ t('flag.if') }}</h3>
            <ConditionsEditor v-model="draft.rules[i]" :segments="segments" :disabled="!editable" />
            <h3>{{ t('flag.serve') }}</h3>
            <ServeEditor v-model="rule.serve" :variants="variants" :disabled="!editable" />
          </section>
          <div v-if="editable" class="row">
            <button type="button" @click="addRule">{{ t('flag.addRule') }}</button>
            <button v-if="own.customTargeting" type="button" class="quiet" @click="useCustom = true">{{ t('flag.writeLogic') }}</button>
          </div>
        </template>

        <section class="panel pad stack">
          <h2>{{ draft.rules.length || useCustom ? t('flag.everyoneElse') : t('flag.everyone') }}</h2>
          <ServeEditor v-model="draft.fallthrough" :variants="variants" :disabled="!editable" allow-default />
        </section>

        <div v-if="dirty || !result" class="save panel">
          <span>{{ t('flag.unsaved') }}</span>
          <div class="row"><button type="button" @click="reset">{{ t('common.discard') }}</button><button v-if="result && editable" type="button" @click="scheduling = true">{{ t('schedules.later') }}</button><button class="primary" :disabled="saving || !result">{{ environment.needs_approval ? t('flag.requestApproval') : t('flag.publish') }}</button></div>
        </div>
      </form>

      <aside class="stack">
        <ScheduleDialog v-if="scheduling && result" :project="project" :title="t('proposal.change', { flag, environment: environment!.name })" :changes="[{ kind: 'flag_config', flag, environment: tab, config: result, version: saved!.version }]" @close="scheduled" />
        <FlagTrial :project="project" :flag="flag" :environment="tab" :dirty="dirty" />
        <FlagUsage :path="path" :environment="tab" />
        <section class="panel pad stack">
          <h2>{{ t('audit.history') }}</h2>
          <p v-if="!history.length" class="muted">{{ t('flag.neverChanged') }}</p>
          <ol v-else>
            <li v-for="entry in history" :key="entry.id">
              <div>{{ historyLabel(entry) }} <span class="hint">{{ entry.actor }}</span></div>
              <div class="hint">{{ time(entry.at) }} <template v-if="restorable(entry)">· {{ t('flag.before', { state: (entry.before as FlagConfig).enabled ? describeServe((entry.before as FlagConfig).fallthrough) : t('flag.off') }) }}</template></div>
              <button v-if="editable && restorable(entry)" type="button" class="quiet" @click="restore(entry)">{{ t('flag.loadBefore') }}</button>
            </li>
          </ol>
        </section>
      </aside>
    </div>
  </template>
  <p v-else class="panel empty">{{ t('common.loading') }}</p>
</template>

<style scoped>
.columns { display: grid; grid-template-columns: minmax(0, 1.9fr) minmax(260px, 1fr); gap: 18px; align-items: start; }
.fit { width: auto; }
.state { font-size: 1.05rem; cursor: pointer; }
.title { flex: 1; flex-wrap: nowrap; }
.title input { border-color: transparent; font-weight: 600; }
.title input:hover, .title input:focus { border-color: var(--line); }
.tabs i { width: 8px; height: 8px; border-radius: 50%; border: 1px solid var(--muted); }
.tabs i.on { background: var(--on); border-color: var(--on); }
.save { position: sticky; bottom: 14px; padding: 12px 16px; display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; box-shadow: 0 6px 24px #0003; border-color: var(--on); }
ol { list-style: none; margin: 0; padding: 0; display: grid; gap: 12px; }
li button { margin-inline-start: -8px; }
@media (max-width: 1000px) { .columns { grid-template-columns: minmax(0, 1fr); } }
</style>
