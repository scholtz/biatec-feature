<script setup lang="ts">
import { Webhook as WebhookIcon } from '@lucide/vue';
import { computed, onMounted, reactive, ref } from 'vue';
import { request } from '../api';
import type { Webhook } from '../api';
import { attempt, getNew, isOperator, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';
import WebhookMessages from '../components/WebhookMessages.vue';
import { t, time } from '../i18n';

const webhooks = ref<Webhook[]>();
const editing = ref<Webhook | 'new' | null>(null);
const open = ref<string | null>(null);
const secret = ref('');
const busy = ref(false);
/** The server reads an empty list as "all", which nobody means who has chosen "only these". */
const form = reactive({ name: '', url: '', allEvents: true, events: [] as string[], allProjects: true, projects: [] as string[] });

/** Kinds of changes that only the organization of the operator has. */
const operatorOnly = ['alert', 'auth', 'edge_key', 'environment', 'group', 'user'];
const labels = computed((): Record<string, string> => ({
  flag: t('flags.title'),
  segment: t('segments.title'),
  experiment: t('experiments.title'),
  change_request: t('requests.title'),
  project: t('projects.title'),
  sdk_key: t('webhooks.sdkKeys'),
  environment: t('environments.title'),
  edge_key: t('environments.edgeKeys'),
  role_binding: t('access.roles'),
  user: t('access.users'),
  group: t('access.groups'),
  schedule: t('schedules.title'),
  invitation: t('invitation.title'),
  token: t('access.tokens'),
  auth: t('webhooks.signIns'),
  webhook: t('webhooks.title'),
  organization: t('organization.title'),
  alert: t('alerts.title'),
  warehouse: t('export.title'),
  git_source: t('git.title'),
}));
const stored = computed(() => (editing.value === 'new' ? null : editing.value));
const label = (event: string) => labels.value[event] ?? event;
/** Those that are stored stay in the list, also when they are unknown or deleted. */
const events = computed(() => [
  ...new Set([...Object.keys(labels.value).filter((e) => isOperator.value || !operatorOnly.includes(e)), ...(stored.value?.events ?? [])]),
]);
const projects = computed(() => [...new Set([...state.projects.map((p) => p.key), ...(stored.value?.projects ?? [])])]);
const projectName = (key: string) => state.projects.find((p) => p.key === key)?.name ?? key;

let asked = 0;
let shown = 0;
async function load() {
  const turn = ++asked;
  const list = await getNew<Webhook>('/webhooks');
  // A slower answer must not bring back an older state.
  if (turn < shown) return;
  shown = turn;
  webhooks.value = list;
}
const follow = () => load().catch(() => {});
onMounted(() => attempt(load));

function edit(webhook: Webhook | 'new') {
  const { name, url, events, projects } = webhook === 'new' ? { name: '', url: '', events: [], projects: [] } : webhook;
  Object.assign(form, { name, url, allEvents: !events.length, events: [...events], allProjects: !projects.length, projects: [...projects] });
  editing.value = webhook;
}

async function run(action: () => Promise<unknown>, message: string) {
  if (busy.value) return false;
  busy.value = true;
  const done = await attempt(action, message);
  await attempt(load);
  busy.value = false;
  return done;
}

const same = (a: unknown, b: unknown) => JSON.stringify(Array.isArray(a) ? [...a].sort() : a) === JSON.stringify(Array.isArray(b) ? [...b].sort() : b);
async function save() {
  const webhook = editing.value;
  if (!webhook) return;
  const body = { name: form.name, url: form.url, events: form.allEvents ? [] : form.events, projects: form.allProjects ? [] : form.projects };
  // Only what was changed here, because somebody else may have changed the rest.
  const changes = webhook === 'new' ? body : Object.fromEntries(Object.entries(body).filter(([key, value]) => !same(value, webhook[key as keyof typeof body])));
  if (!Object.keys(changes).length) return void (editing.value = null);
  const done = webhook !== 'new'
    ? await run(() => request('PATCH', `/webhooks/${webhook.id}`, changes), t('common.saved'))
    : await run(async () => (secret.value = (await request<{ secret: string }>('POST', '/webhooks', body)).secret), t('action.webhook.create'));
  // Another one may be open by now.
  if (done && editing.value === webhook) editing.value = null;
}
const toggle = ({ id, enabled }: Webhook) =>
  run(() => request('PATCH', `/webhooks/${id}`, { enabled: !enabled }), t(enabled ? 'action.webhook.disable' : 'webhooks.turnedOn'));
async function test({ id }: Webhook) {
  if (await run(() => request('POST', `/webhooks/${id}/test`), t('action.webhook.test'))) open.value = id;
}
function remove({ id, name }: Webhook) {
  if (confirm(t('webhooks.confirmDelete', { name }))) void run(() => request('DELETE', `/webhooks/${id}`), t('common.deleted'));
}
/** The rest of an address can be a secret, which nobody should read over a shoulder. */
const host = (url: string) => new URL(url).host;
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('webhooks.title') }}</h1><p class="muted">{{ t('webhooks.subtitle') }}</p></div>
    <button class="primary" :disabled="busy" @click="edit('new')">{{ t('webhooks.new') }}</button>
  </div>
  <div class="panel scroll">
    <table v-if="webhooks?.length">
      <thead><tr><th>{{ t('webhooks.active') }}</th><th>{{ t('common.name') }}</th><th>{{ t('webhooks.changes') }}</th><th>{{ t('projects.title') }}</th><th /></tr></thead>
      <tbody>
        <template v-for="w in webhooks" :key="w.id">
          <tr>
            <td><input type="checkbox" role="switch" class="switch" :checked="w.enabled" :aria-label="`${t('webhooks.active')}: ${w.name}`" :disabled="busy" @click.prevent="toggle(w)" /></td>
            <td>
              {{ w.name }}<div class="hint mono">{{ host(w.url) }}</div>
              <span v-if="w.failing_since" class="tag bad">{{ t('webhooks.failing', { time: time(w.failing_since) }) }}</span>
            </td>
            <td>{{ w.events.map(label).join(', ') || t('webhooks.all') }}</td>
            <td>{{ w.projects.map(projectName).join(', ') || t('common.allProjects') }}</td>
            <td class="actions">
              <button class="quiet" :aria-expanded="open === w.id" @click="open = open === w.id ? null : w.id">{{ t('webhooks.messages') }}</button>
              <button class="quiet" :disabled="busy || !w.enabled" @click="test(w)">{{ t('webhooks.test') }}</button>
              <button class="quiet" :disabled="busy" @click="edit(w)">{{ t('segments.edit') }}</button>
              <button class="quiet" :disabled="busy" @click="remove(w)">{{ t('common.delete') }}</button>
            </td>
          </tr>
          <tr v-if="open === w.id"><td colspan="5"><WebhookMessages :webhook="w.id" @loaded="follow" /></td></tr>
        </template>
      </tbody>
    </table>
    <p v-else-if="webhooks" class="empty"><WebhookIcon />{{ t('webhooks.empty') }}</p>
  </div>

  <ModalDialog v-if="editing" :title="stored ? t('webhooks.editTitle', { name: stored.name }) : t('webhooks.new')" @close="editing = null">
    <form class="stack" @submit.prevent="save">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" required autofocus /></label>
      <label class="field">{{ t('webhooks.address') }}<input v-model="form.url" type="url" class="mono" placeholder="https://" required autocomplete="off" /><small>{{ t('webhooks.addressHint') }}</small></label>
      <fieldset>
        <legend>{{ t('webhooks.changes') }}</legend>
        <label class="check"><input v-model="form.allEvents" type="radio" name="events" :value="true" /> {{ t('webhooks.all') }}</label>
        <label class="check"><input v-model="form.allEvents" type="radio" name="events" :value="false" /> {{ t('webhooks.some') }}</label>
        <div v-if="!form.allEvents" class="choices">
          <label v-for="e in events" :key="e" class="check"><input v-model="form.events" type="checkbox" :value="e" :required="!form.events.length" /> {{ label(e) }}</label>
        </div>
      </fieldset>
      <fieldset>
        <legend>{{ t('projects.title') }}</legend>
        <label class="check"><input v-model="form.allProjects" type="radio" name="projects" :value="true" /> {{ t('common.allProjects') }}</label>
        <label class="check"><input v-model="form.allProjects" type="radio" name="projects" :value="false" :disabled="!projects.length" /> {{ t('webhooks.someProjects') }}</label>
        <template v-if="!form.allProjects">
          <div class="choices">
            <label v-for="p in projects" :key="p" class="check"><input v-model="form.projects" type="checkbox" :value="p" :required="!form.projects.length" /> {{ projectName(p) }}</label>
          </div>
          <p class="hint">{{ t('webhooks.someProjectsHint') }}</p>
        </template>
      </fieldset>
      <div class="row"><button class="primary" :disabled="busy">{{ stored ? t('common.save') : t('webhooks.create') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" :title="t('webhooks.secret')" :once="t('webhooks.secretOnce')" :secret="secret" @close="secret = ''"><p class="hint">{{ t('webhooks.secretHint') }}</p></SecretDialog>
</template>

<style scoped>
fieldset { border: 0; padding: 0; margin: 0; display: grid; gap: 6px; min-width: 0; }
legend { padding: 0 0 6px; font-weight: 550; font-size: 0.9rem; }
.choices { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(170px, 100%), 1fr)); gap: 6px 14px; padding: 10px 14px; background: var(--sunken); border-radius: 6px; max-height: 260px; overflow-y: auto; overflow-wrap: anywhere; }
</style>
