<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Key } from '../api';
import { time } from '../format';
import { attempt, can, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';

const props = defineProps<{ project: string }>();
const keys = ref<Key[] | null>(null);
const creating = ref(false);
const secret = ref('');
const form = reactive({ environment: '', kind: 'server', name: '' });
const path = `/projects/${props.project}/sdk-keys`;
const load = () => attempt(async () => (keys.value = await get<Key[]>(path)));
onMounted(load);
const allowed = computed(() => state.environments.filter((e) => can('admin', props.project, e.key)));

async function create() {
  await attempt(async () => {
    secret.value = (await request<{ key: string }>('POST', path, form)).key;
    creating.value = false;
  });
  await load();
}
async function revoke(key: Key) {
  if (!confirm(`Revoke ${key.name}? Applications that use it stop receiving flags.`)) return;
  await attempt(() => request('DELETE', `${path}/${key.id}`), 'Key revoked');
  await load();
}

const samples: Record<string, { label: string; code: string }> = {
  node: { label: 'Node.js', code: `import { OpenFeature } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: process.env.FEATURE_EDGE_URL,
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));

const client = OpenFeature.getClient();
const enabled = await client.getBooleanValue('my-flag', false, { targetingKey: user.id });` },
  web: { label: 'Browser', code: `import { OpenFeature } from '@openfeature/web-sdk';
import { OFREPWebProvider } from '@openfeature/ofrep-web-provider';

await OpenFeature.setContext({ targetingKey: user.id });
OpenFeature.setProvider(new OFREPWebProvider({
  baseUrl: 'https://flags.example.com',
  headers: [['Authorization', 'Bearer <client key>']],
}));

const enabled = OpenFeature.getClient().getBooleanValue('my-flag', false);` },
  inprocess: { label: 'In-process (flagd)', code: `import { OpenFeature } from '@openfeature/server-sdk';
import { FlagdProvider } from '@openfeature/flagd-provider';

// Evaluates inside your process, without a request per flag.
await OpenFeature.setProviderAndWait(new FlagdProvider({
  resolverType: 'in-process',
  host: 'biatec-feature-edge',
  port: 8015,
  selector: 'flagSetId=${props.project}',
}));` },
  curl: { label: 'curl', code: `curl -X POST "$FEATURE_EDGE_URL/ofrep/v1/evaluate/flags/my-flag" \\
  -H "Authorization: Bearer $FEATURE_KEY" -H 'Content-Type: application/json' \\
  -d '{"context": {"targetingKey": "user-1"}}'` },
};
const sample = ref('node');
</script>

<template>
  <div class="spread">
    <div><h1>Connect</h1><p class="muted">Use any OpenFeature SDK with a provider for OFREP or flagd.</p></div>
    <button v-if="allowed.length" class="primary" @click="creating = true">New SDK key</button>
  </div>
  <div class="panel scroll">
    <table v-if="keys?.length">
      <thead><tr><th>Name</th><th>Environment</th><th>Kind</th><th>Key</th><th>Created</th><th /></tr></thead>
      <tbody>
        <tr v-for="k in keys" :key="k.id"><td>{{ k.name }}</td><td>{{ k.environment }}</td><td><span class="tag">{{ k.kind }}</span></td><td class="mono">{{ k.hint }}</td><td class="hint">{{ time(k.created_at) }}<br />{{ k.created_by }}</td><td class="actions"><button v-if="can('admin', project, k.environment)" class="quiet" @click="revoke(k)">Revoke</button></td></tr>
      </tbody>
    </table>
    <p v-else class="empty">{{ keys ? 'No SDK keys yet. An application needs one for each environment.' : 'Loading…' }}</p>
  </div>
  <section class="panel">
    <div class="tabs" role="tablist"><button v-for="(s, k) in samples" :key="k" role="tab" :aria-selected="sample === k" @click="sample = String(k)">{{ s.label }}</button></div>
    <pre>{{ samples[sample].code }}</pre>
  </section>

  <ModalDialog v-if="creating" title="New SDK key" @close="creating = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">Name<input v-model="form.name" required autofocus placeholder="Application that uses it" /></label>
      <label class="field">Environment<select v-model="form.environment" required><option v-for="e in allowed" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      <label class="check"><input v-model="form.kind" type="radio" value="server" /><span>Server<br /><span class="hint">Evaluates all flags. Keep it secret.</span></span></label>
      <label class="check"><input v-model="form.kind" type="radio" value="client" /><span>Client<br /><span class="hint">Only flags that are available in browsers. May be published.</span></span></label>
      <div class="row"><button class="primary">Create key</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" title="SDK key" :secret="secret" @close="secret = ''" />
</template>
