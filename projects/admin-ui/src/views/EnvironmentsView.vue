<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Edge, Environment, Key } from '../api';
import { keyPattern, toKey } from '../format';
import { attempt, can, isOperator, loadShared, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';
import { t, time } from '../i18n';

const edges = ref<Edge[]>([]);
const keys = ref<Key[]>([]);
const creating = ref<'environment' | 'key' | null>(null);
const secret = ref('');
const form = reactive({ name: '', key: '', protected: false });
const keyForm = reactive({ environment: '', name: '' });

// All organizations share the environments, so only the operator changes them.
const admin = computed(() => can('admin') && isOperator.value);

async function load() {
  edges.value = await get<Edge[]>('/edges');
  if (admin.value) keys.value = await get<Key[]>('/edge-keys');
}
onMounted(() => attempt(load));
const timer = setInterval(() => load().catch(() => {}), 10_000);
onUnmounted(() => clearInterval(timer));

/** Projects for which this edge does not have the current revision. */
const behind = (e: Edge) => Object.entries(e.expected).filter(([p, r]) => e.revisions[p] !== r).map(([p]) => p);
const byEnvironment = computed(() =>
  state.environments.map((environment) => ({
    environment,
    edges: edges.value.filter((e) => e.environment === environment.key),
    keys: keys.value.filter((k) => k.environment === environment.key),
  })),
);

async function create() {
  const body = { ...form, key: form.key || toKey(form.name), position: state.environments.length + 1 };
  if (await attempt(() => request('POST', '/environments', body), t('environments.created'))) creating.value = null;
  await attempt(loadShared);
}
async function protect(e: Environment) {
  const text = e.protected ? t('environments.confirmUnprotect', { name: e.name }) : t('environments.confirmProtect', { name: e.name });
  if (confirm(text)) await attempt(() => request('PATCH', `/environments/${e.key}`, { protected: !e.protected }), t('common.saved'));
  await attempt(loadShared);
}
async function remove(e: Environment) {
  if (prompt(t('environments.confirmDelete', { name: e.name, key: e.key })) !== e.key) return;
  await attempt(() => request('DELETE', `/environments/${e.key}`), t('environments.deleted'));
  await attempt(loadShared);
}
async function createKey() {
  await attempt(async () => {
    secret.value = (await request<{ key: string }>('POST', '/edge-keys', keyForm)).key;
    creating.value = null;
    await load();
  });
}
async function revoke(k: Key) {
  if (!confirm(t('environments.confirmRevoke', { name: k.name }))) return;
  await attempt(() => request('DELETE', `/edge-keys/${k.id}`), t('key.revoked'));
  await attempt(load);
}
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('environments.title') }}</h1><p class="muted">{{ t('environments.subtitle') }}</p></div>
    <div v-if="admin" class="row"><button @click="creating = 'key'">{{ t('environments.newKey') }}</button><button class="primary" @click="creating = 'environment'">{{ t('environments.new') }}</button></div>
  </div>
  <section v-for="x in byEnvironment" :key="x.environment.key" class="panel">
    <div class="pad spread">
      <div class="row"><h2>{{ x.environment.name }}</h2><span class="mono muted">{{ x.environment.key }}</span><span v-if="x.environment.protected" class="tag warn">{{ t('environments.protected') }}</span></div>
      <div v-if="admin" class="row"><button class="quiet" @click="protect(x.environment)">{{ x.environment.protected ? t('environments.unprotect') : t('environments.protect') }}</button><button class="quiet" :disabled="x.environment.protected" @click="remove(x.environment)">{{ t('common.delete') }}</button></div>
    </div>
    <div class="scroll">
      <table>
        <thead><tr><th>{{ t('environments.instance') }}</th><th>{{ t('environments.state') }}</th><th>{{ t('environments.version') }}</th><th>{{ t('environments.lastContact') }}</th></tr></thead>
        <tbody>
          <tr v-for="e in x.edges" :key="e.instance_id">
            <td class="mono">{{ e.instance_id }}</td>
            <td>
              <span v-if="!e.online" class="tag bad">{{ t('environments.noContact') }}</span><span v-else-if="behind(e).length" class="tag warn">{{ t('environments.updating', { projects: behind(e).join(', ') }) }}</span><span v-else class="tag on">{{ t('environments.upToDate') }}</span>
              <p v-if="e.last_error" class="hint">{{ e.last_error }}</p>
            </td>
            <td>{{ e.version }}</td><td>{{ time(e.seen_at) }}</td>
          </tr>
          <tr v-if="!x.edges.length"><td colspan="4" class="muted">{{ t('environments.noEdges') }}</td></tr>
        </tbody>
      </table>
    </div>
    <div v-if="x.keys.length" class="pad row keys"><span class="hint">{{ t('environments.edgeKeys') }}</span><span v-for="k in x.keys" :key="k.id" class="tag">{{ k.name }} <span class="mono">{{ k.hint }}</span> <button class="quiet" @click="revoke(k)">{{ t('common.revoke') }}</button></span></div>
  </section>

  <ModalDialog v-if="creating === 'environment'" :title="t('environments.new')" @close="creating = null">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" required autofocus /></label>
      <label class="field">{{ t('common.key') }}<input v-model="form.key" class="mono" :placeholder="toKey(form.name)" :required="!toKey(form.name)" :pattern="keyPattern" /></label>
      <label class="check"><input v-model="form.protected" type="checkbox" /> {{ t('environments.needsApproval') }}</label>
      <div class="row"><button class="primary">{{ t('environments.create') }}</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="creating === 'key'" :title="t('environments.newKey')" @close="creating = null">
    <form class="stack" @submit.prevent="createKey">
      <label class="field">{{ t('common.name') }}<input v-model="keyForm.name" required autofocus :placeholder="t('environments.keyExample')" /></label>
      <label class="field">{{ t('common.environment') }}<select v-model="keyForm.environment" required><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      <div class="row"><button class="primary">{{ t('key.create') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" :title="t('environments.edgeKey')" :secret="secret" @close="secret = ''"><p class="hint">{{ t('environments.keyHint') }}</p></SecretDialog>
</template>

<style scoped>
.keys { border-top: 1px solid var(--line); padding-block: 10px; }
.keys button { padding: 0 4px; }
</style>
