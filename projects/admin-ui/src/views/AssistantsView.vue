<script setup lang="ts">
import { Check, Copy } from '@lucide/vue';
import { computed, ref } from 'vue';
import { t } from '../i18n';
import { notify } from '../state';

/** The address of this installation, which is where the assistants connect. */
const address = `${location.origin}/api/v1/mcp`;
const client = ref('claude-code');
const copied = ref('');

const header = 'Authorization: Bearer <YOUR_TOKEN>';
const clients = computed((): Record<string, { label: string; where: string; code: string }> => ({
  'claude-code': {
    label: 'Claude Code',
    where: t('assistants.claudeCode'),
    code: `claude mcp add --transport http biatec-feature ${address} \\\n  --header "${header}"`,
  },
  'claude-desktop': {
    label: 'Claude Desktop',
    where: t('assistants.claudeDesktop'),
    code: JSON.stringify({ mcpServers: { 'biatec-feature': { command: 'npx', args: ['-y', 'mcp-remote', address, '--header', 'Authorization:${AUTH}'], env: { AUTH: 'Bearer <YOUR_TOKEN>' } } } }, null, 2),
  },
  cursor: {
    label: 'Cursor',
    where: t('assistants.cursor'),
    // Both keep the token out of the file, which may be committed with the project.
    code: JSON.stringify({ mcpServers: { 'biatec-feature': { url: address, headers: { Authorization: 'Bearer ${env:BIATEC_FEATURE_MCP_TOKEN}' } } } }, null, 2),
  },
  vscode: {
    label: 'VS Code',
    where: t('assistants.vscode'),
    code: JSON.stringify({ inputs: [{ type: 'promptString', id: 'biatec-feature-token', description: 'Biatec Feature API token', password: true }], servers: { 'biatec-feature': { type: 'http', url: address, headers: { Authorization: 'Bearer ${input:biatec-feature-token}' } } } }, null, 2),
  },
  other: {
    label: t('assistants.other'),
    where: t('assistants.otherWhere'),
    code: `curl -X POST ${address} \\\n  -H "${header}" -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \\\n  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'`,
  },
}));

let timer: ReturnType<typeof setTimeout> | undefined;
async function copy(text: string, id: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Not on HTTPS, or not allowed: the text is shown, and can be selected.
    notify(t('assistants.copyFailed'), true);
    return;
  }
  copied.value = id;
  clearTimeout(timer);
  timer = setTimeout(() => (copied.value = ''), 1500);
}
</script>

<template>
  <h1>{{ t('assistants.title') }}</h1>
  <p class="hint">{{ t('assistants.intro') }}</p>

  <section class="panel pad stack">
    <h2>1. {{ t('assistants.step1') }}</h2>
    <p>{{ t('assistants.step1Text') }} <RouterLink to="/tokens">{{ t('access.tokens') }}</RouterLink></p>
    <h2>2. {{ t('assistants.step2') }}</h2>
    <p>{{ t('assistants.address') }}</p>
    <div class="row"><code class="mono">{{ address }}</code><button class="quiet" :aria-label="t('assistants.copy')" @click="copy(address, 'address')"><Check v-if="copied === 'address'" :size="15" /><Copy v-else :size="15" /></button></div>
    <div class="tabs" role="tablist"><button v-for="(c, k) in clients" :key="k" role="tab" :aria-selected="client === k" @click="client = String(k)">{{ c.label }}</button></div>
    <p class="hint">{{ clients[client].where }}</p>
    <div class="row"><pre style="flex: 1; min-width: 0; overflow-x: auto">{{ clients[client].code }}</pre><button class="quiet" :aria-label="t('assistants.copy')" @click="copy(clients[client].code, 'code')"><Check v-if="copied === 'code'" :size="15" /><Copy v-else :size="15" /></button></div>
    <h2>3. {{ t('assistants.step3') }}</h2>
    <p>{{ t('assistants.step3Text') }}</p>
    <pre>{{ t('assistants.prompt') }}</pre>
  </section>

  <section class="panel pad stack">
    <h2>{{ t('assistants.rulesTitle') }}</h2>
    <ul>
      <li>{{ t('assistants.rule1') }}</li>
      <li>{{ t('assistants.rule2') }}</li>
      <li>{{ t('assistants.rule3') }}</li>
    </ul>
  </section>
</template>
