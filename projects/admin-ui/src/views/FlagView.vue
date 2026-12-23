<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { flagPath, get, request } from '../api';
import type { AuditEntry, Flag, FlagConfig, Rule, Segment } from '../api';
import { clone, describeServe, time } from '../format';
import { own } from '../own-flags';
import { attempt, can, state, submit } from '../state';
import ConditionsEditor from '../components/ConditionsEditor.vue';
import FlagProperties from '../components/FlagProperties.vue';
import FlagTrial from '../components/FlagTrial.vue';
import FlagUsage from '../components/FlagUsage.vue';
import ServeEditor from '../components/ServeEditor.vue';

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
    if (!tab.value) tab.value = state.environments[0]?.key ?? 'properties';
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
  if (!dirty.value || confirm('Discard unsaved changes in this environment?')) tab.value = to;
}

async function save(config: FlagConfig, title: string) {
  saving.value = true;
  await submit(props.project, { kind: 'flag_config', flag: props.flag, environment: tab.value, config, version: saved.value!.version }, title);
  await load();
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
  void save({ ...clone(saved.value!.config), enabled }, `Turn ${props.flag} ${enabled ? 'on' : 'off'} in ${environment.value!.name}`);
}
async function kill() {
  if (!confirm(`Switch ${props.flag} off in ${environment.value!.name} now, without approval?`)) return;
  await attempt(() => request('POST', `${path.value}/environments/${tab.value}/kill`), 'The flag is off');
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
      <RouterLink :to="`/projects/${project}/flags`" class="hint">Flags</RouterLink>
      <div class="spread">
        <h1 class="mono">{{ data.key }}</h1>
        <div class="row">
          <span class="tag">{{ data.kind }}</span><span class="tag">{{ data.type }}</span>
          <span v-if="data.client_visible" class="tag">visible in clients</span>
          <span v-if="data.archived" class="tag warn">archived</span>
        </div>
      </div>
      <p v-if="data.description" class="muted">{{ data.description }}</p>
    </div>

    <div class="tabs" role="tablist">
      <button v-for="e in state.environments" :key="e.key" role="tab" :aria-selected="tab === e.key" @click="change(e.key)">
        <i :class="{ on: data.environments[e.key]?.config.enabled }" />{{ e.name }}
      </button>
      <button role="tab" :aria-selected="tab === 'properties'" @click="change('properties')">Variants and settings</button>
    </div>

    <FlagProperties v-if="tab === 'properties'" :project="project" :flag="data" @changed="load" @deleted="router.push(`/projects/${project}/flags`)" />

    <div v-else-if="draft && environment" class="columns">
      <form class="stack" @submit.prevent="save(result!, `Change ${flag} in ${environment!.name}`)">
        <section class="panel pad stack">
          <div class="spread">
            <label class="row state">
              <input type="checkbox" role="switch" class="switch" :checked="draft.enabled" :disabled="!editable || saving" @change="toggle" />
              <b>{{ draft.enabled ? 'On' : 'Off' }} in {{ environment.name }}</b>
            </label>
            <div class="row">
              <span v-if="environment.protected" class="tag warn">protected, needs approval</span>
              <button v-if="environment.protected && saved!.config.enabled && can('approver', project, tab)" type="button" class="danger" @click="kill">Emergency off</button>
            </div>
          </div>
          <label class="row">While off, serve
            <select v-model="draft.off_variant" class="fit" :disabled="!editable"><option :value="null">application default</option><option v-for="v in variants" :key="v" :value="v">{{ v }}</option></select>
          </label>
        </section>

        <section v-if="useCustom" class="panel pad stack">
          <div class="spread"><h2>Custom targeting</h2><button type="button" class="quiet" :disabled="!editable" @click="useCustom = false">Use rules</button></div>
          <textarea v-model="custom" class="mono" rows="12" spellcheck="false" :disabled="!editable" aria-label="JsonLogic" />
          <p v-if="!result" class="note bad">This is not valid JSON.</p>
          <p class="hint">JsonLogic in <a href="https://flagd.dev/reference/flag-definitions/" target="_blank" rel="noopener">flagd format</a>. The result is the name of a variant, or null for the default below.</p>
        </section>

        <template v-else>
          <section v-for="(rule, i) in draft.rules" :key="i" class="panel pad stack">
            <div class="spread">
              <div class="row title"><b>{{ i + 1 }}.</b><input v-model="rule.name" placeholder="Rule name (optional)" :aria-label="`Name of rule ${i + 1}`" :disabled="!editable" /></div>
              <div v-if="editable" class="row">
                <button type="button" class="quiet" :disabled="i === 0" aria-label="Move up" @click="move(i, -1)">↑</button>
                <button type="button" class="quiet" :disabled="i === draft.rules.length - 1" aria-label="Move down" @click="move(i, 1)">↓</button>
                <button type="button" class="quiet" @click="draft.rules.splice(i, 1)">Remove</button>
              </div>
            </div>
            <h3>If</h3>
            <ConditionsEditor v-model="draft.rules[i]" :segments="segments" :disabled="!editable" />
            <h3>serve</h3>
            <ServeEditor v-model="rule.serve" :variants="variants" :disabled="!editable" />
          </section>
          <div v-if="editable" class="row">
            <button type="button" @click="addRule">Add rule</button>
            <button v-if="own.customTargeting" type="button" class="quiet" @click="useCustom = true">Write JsonLogic instead</button>
          </div>
        </template>

        <section class="panel pad stack">
          <h2>{{ draft.rules.length || useCustom ? 'Everyone else gets' : 'Everyone gets' }}</h2>
          <ServeEditor v-model="draft.fallthrough" :variants="variants" :disabled="!editable" allow-default />
        </section>

        <div v-if="dirty || !result" class="save panel">
          <span>Unsaved changes</span>
          <div class="row"><button type="button" @click="reset">Discard</button><button class="primary" :disabled="saving || !result">{{ environment.protected ? 'Request approval' : 'Save and publish' }}</button></div>
        </div>
      </form>

      <aside class="stack">
        <FlagTrial :project="project" :flag="flag" :environment="tab" :dirty="dirty" />
        <FlagUsage :path="path" :environment="tab" />
        <section class="panel pad stack">
          <h2>History</h2>
          <p v-if="!history.length" class="muted">Never changed here.</p>
          <ol v-else>
            <li v-for="entry in history" :key="entry.id">
              <div>{{ { 'flag.enable': 'Turned on', 'flag.disable': 'Turned off' }[entry.action] ?? 'Changed' }} <span class="hint">by {{ entry.actor }}</span></div>
              <div class="hint">{{ time(entry.at) }} <template v-if="restorable(entry)">· before: {{ (entry.before as FlagConfig).enabled ? describeServe((entry.before as FlagConfig).fallthrough) : 'off' }}</template></div>
              <button v-if="editable && restorable(entry)" type="button" class="quiet" @click="restore(entry)">Load the state before this</button>
            </li>
          </ol>
        </section>
      </aside>
    </div>
  </template>
  <p v-else class="panel empty">Loading…</p>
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
li button { margin-left: -8px; }
@media (max-width: 1000px) { .columns { grid-template-columns: minmax(0, 1fr); } }
</style>
