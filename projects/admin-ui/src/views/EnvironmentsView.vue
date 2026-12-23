<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Edge, Environment, Key } from '../api';
import { keyPattern, time, toKey } from '../format';
import { attempt, can, loadShared, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';

const edges = ref<Edge[]>([]);
const keys = ref<Key[]>([]);
const creating = ref<'environment' | 'key' | null>(null);
const secret = ref('');
const form = reactive({ name: '', key: '', protected: false });
const keyForm = reactive({ environment: '', name: '' });

async function load() {
  edges.value = await get<Edge[]>('/edges');
  if (can('admin')) keys.value = await get<Key[]>('/edge-keys');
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
  if (await attempt(() => request('POST', '/environments', body), 'Environment created')) creating.value = null;
  await attempt(loadShared);
}
async function protect(e: Environment) {
  const text = e.protected ? `Remove the protection of ${e.name}? Changes then need no approval.` : `Protect ${e.name}? Changes then need the approval of a second person.`;
  if (confirm(text)) await attempt(() => request('PATCH', `/environments/${e.key}`, { protected: !e.protected }), 'Saved');
  await attempt(loadShared);
}
async function remove(e: Environment) {
  if (prompt(`This deletes the configuration of all flags in ${e.name}. Type ${e.key} to confirm.`) !== e.key) return;
  await attempt(() => request('DELETE', `/environments/${e.key}`), 'Environment deleted');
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
  if (!confirm(`Revoke ${k.name}? Edges that use it keep their last state but receive no more changes.`)) return;
  await attempt(() => request('DELETE', `/edge-keys/${k.id}`), 'Key revoked');
  await attempt(load);
}
</script>

<template>
  <div class="spread">
    <div><h1>Environments</h1><p class="muted">Each environment has its own edges. They keep serving flags when this server is down.</p></div>
    <div v-if="can('admin')" class="row"><button @click="creating = 'key'">New edge key</button><button class="primary" @click="creating = 'environment'">New environment</button></div>
  </div>
  <section v-for="x in byEnvironment" :key="x.environment.key" class="panel">
    <div class="pad spread">
      <div class="row"><h2>{{ x.environment.name }}</h2><span class="mono muted">{{ x.environment.key }}</span><span v-if="x.environment.protected" class="tag warn">protected</span></div>
      <div v-if="can('admin')" class="row"><button class="quiet" @click="protect(x.environment)">{{ x.environment.protected ? 'Remove protection' : 'Protect' }}</button><button class="quiet" :disabled="x.environment.protected" @click="remove(x.environment)">Delete</button></div>
    </div>
    <div class="scroll">
      <table>
        <thead><tr><th>Edge instance</th><th>State</th><th>Version</th><th>Last contact</th></tr></thead>
        <tbody>
          <tr v-for="e in x.edges" :key="e.instance_id">
            <td class="mono">{{ e.instance_id }}</td>
            <td>
              <span v-if="!e.online" class="tag bad">no contact</span><span v-else-if="behind(e).length" class="tag warn">updating {{ behind(e).join(', ') }}</span><span v-else class="tag on">up to date</span>
              <p v-if="e.last_error" class="hint">{{ e.last_error }}</p>
            </td>
            <td>{{ e.version }}</td><td>{{ time(e.seen_at) }}</td>
          </tr>
          <tr v-if="!x.edges.length"><td colspan="4" class="muted">No edge has connected in the last day.</td></tr>
        </tbody>
      </table>
    </div>
    <div v-if="x.keys.length" class="pad row keys"><span class="hint">Edge keys</span><span v-for="k in x.keys" :key="k.id" class="tag">{{ k.name }} <span class="mono">{{ k.hint }}</span> <button class="quiet" @click="revoke(k)">Revoke</button></span></div>
  </section>

  <ModalDialog v-if="creating === 'environment'" title="New environment" @close="creating = null">
    <form class="stack" @submit.prevent="create">
      <label class="field">Name<input v-model="form.name" required autofocus /></label>
      <label class="field">Key<input v-model="form.key" class="mono" :placeholder="toKey(form.name)" :pattern="keyPattern" /></label>
      <label class="check"><input v-model="form.protected" type="checkbox" /> Changes need the approval of a second person</label>
      <div class="row"><button class="primary">Create environment</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="creating === 'key'" title="New edge key" @close="creating = null">
    <form class="stack" @submit.prevent="createKey">
      <label class="field">Name<input v-model="keyForm.name" required autofocus placeholder="Cluster that uses it" /></label>
      <label class="field">Environment<select v-model="keyForm.environment" required><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      <div class="row"><button class="primary">Create key</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" title="Edge key" :secret="secret" @close="secret = ''"><p class="hint">Store it as a Kubernetes secret and refer to it in the values of the edge chart.</p></SecretDialog>
</template>

<style scoped>
.keys { border-top: 1px solid var(--line); padding-block: 10px; }
.keys button { padding: 0 4px; }
</style>
