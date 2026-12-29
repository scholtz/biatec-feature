<script setup lang="ts">
import { KeyRound } from '@lucide/vue';
import { computed, onMounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Key } from '../api';
import { t, time } from '../i18n';
import { attempt, can, environmentsOf, isOperator, state } from '../state';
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
  if (!confirm(t('connect.confirmRevoke', { name: key.name }))) return;
  await attempt(() => request('DELETE', `${path}/${key.id}`), t('key.revoked'));
  await load();
}

const edgeOf = (environment?: string) => state.methods?.links?.edge_url?.replace('{environment}', environment ?? '');
/** The examples fit to the newest key. */
const edge = computed(() => {
  const newest = [...(keys.value ?? [])].sort((a, b) => a.created_at.localeCompare(b.created_at)).at(-1);
  return edgeOf(newest?.environment ?? environmentsOf(props.project).at(-1)?.key);
});
const samples = computed((): Record<string, { label: string; code: string }> => ({
  node: { label: 'Node.js', code: `import { OpenFeature } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: ${edge.value ? `'${edge.value}'` : 'process.env.FEATURE_EDGE_URL'},
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));

const client = OpenFeature.getClient();
const enabled = await client.getBooleanValue('my-flag', false, { targetingKey: user.id });` },
  web: { label: t('connect.browser'), code: `import { OpenFeature } from '@openfeature/web-sdk';
import { OFREPWebProvider } from '@openfeature/ofrep-web-provider';

await OpenFeature.setContext({ targetingKey: user.id });
OpenFeature.setProvider(new OFREPWebProvider({
  baseUrl: '${edge.value ?? 'https://flags.example.com'}',
  headers: [['Authorization', 'Bearer <client key>']],
}));

const enabled = OpenFeature.getClient().getBooleanValue('my-flag', false);` },
  // Reaches the edges only from inside the cluster.
  ...(isOperator.value ? { inprocess: { label: t('connect.inProcess'), code: `import { OpenFeature } from '@openfeature/server-sdk';
import { FlagdProvider } from '@openfeature/flagd-provider';

// Evaluates inside your process, without a request per flag.
await OpenFeature.setProviderAndWait(new FlagdProvider({
  resolverType: 'in-process',
  host: 'biatec-feature-edge',
  port: 8015,
  selector: 'flagSetId=${props.project}',
}));` } } : {}),
  curl: { label: 'curl', code: `curl -X POST "${edge.value ?? '$FEATURE_EDGE_URL'}/ofrep/v1/evaluate/flags/my-flag" \\
  -H "Authorization: Bearer $FEATURE_KEY" -H 'Content-Type: application/json' \\
  -d '{"context": {"targetingKey": "user-1"}}'` },
}));
const sample = ref('node');
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('connect.title') }}</h1><p class="muted">{{ t('connect.subtitle') }}</p></div>
    <button v-if="allowed.length" class="primary" @click="creating = true">{{ t('connect.new') }}</button>
  </div>
  <div class="panel scroll">
    <table v-if="keys?.length">
      <thead><tr><th>{{ t('common.name') }}</th><th>{{ t('common.environment') }}</th><th>{{ t('connect.kind') }}</th><th>{{ t('common.key') }}</th><th>{{ t('connect.created') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="k in keys" :key="k.id"><td>{{ k.name }}</td><td>{{ k.environment }}</td><td><span class="tag">{{ t(`key.${k.kind ?? 'server'}`) }}</span></td><td class="mono">{{ k.hint }}</td><td class="hint">{{ time(k.created_at) }}<br />{{ k.created_by }}</td><td class="actions"><button v-if="can('admin', project, k.environment)" class="quiet" @click="revoke(k)">{{ t('common.revoke') }}</button></td></tr>
      </tbody>
    </table>
    <p v-else class="empty"><KeyRound v-if="keys" />{{ keys ? t('connect.empty') : t('common.loading') }}</p>
  </div>
  <section class="panel">
    <div class="tabs" role="tablist"><button v-for="(s, k) in samples" :key="k" role="tab" :aria-selected="sample === k" @click="sample = String(k)">{{ s.label }}</button></div>
    <pre>{{ samples[sample].code }}</pre>
  </section>

  <ModalDialog v-if="creating" :title="t('connect.new')" @close="creating = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" required autofocus :placeholder="t('connect.nameExample')" /></label>
      <label class="field">{{ t('common.environment') }}<select v-model="form.environment" required><option v-for="e in allowed" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      <label class="check"><input v-model="form.kind" type="radio" value="server" /><span>{{ t('key.server') }}<br /><span class="hint">{{ t('key.serverHint') }}</span></span></label>
      <label class="check"><input v-model="form.kind" type="radio" value="client" /><span>{{ t('key.client') }}<br /><span class="hint">{{ t('key.clientHint') }}</span></span></label>
      <div class="row"><button class="primary">{{ t('key.create') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" :title="t('connect.sdkKey')" :secret="secret" @close="secret = ''"><p v-if="edgeOf()" class="hint">{{ t('connect.address') }}<br /><span class="mono">{{ edgeOf(form.environment) }}</span></p></SecretDialog>
</template>
