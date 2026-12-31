<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue';
import { request } from '../api';
import type { Environment, GitSource } from '../api';
import { attempt, notify } from '../state';
import { t, time } from '../i18n';
import type { MessageKey } from '../i18n';

const props = defineProps<{ project: string; environment: Environment; source?: GitSource; manages: boolean; reload: () => Promise<unknown> }>();

const form = reactive({ url: '', token: '', noToken: false });
const reset = () => Object.assign(form, { url: props.source?.url ?? '', token: '', noToken: false });
// Only when what is stored changes, so that saving another environment keeps what is typed.
watch(() => props.source?.url, reset, { immediate: true });
const busy = ref(false);
const path = computed(() => `/projects/${encodeURIComponent(props.project)}/git-sources/${encodeURIComponent(props.environment.key)}`);

const problems: Record<string, MessageKey> = {
  address: 'git.address',
  connection: 'git.connection',
  timeout: 'git.timeout',
  too_large: 'git.tooLarge',
  format: 'git.format',
  protected: 'git.protected',
  author: 'git.author',
  limit: 'git.limit',
  rejected: 'git.rejected',
  internal: 'git.internal',
};
const flagProblems: Record<string, MessageKey> = {
  key: 'git.flagKey',
  invalid: 'git.flagInvalid',
  variants: 'git.flagVariants',
  archived: 'git.flagArchived',
  experiment: 'git.flagExperiment',
  too_large: 'git.flagTooLarge',
  create_right: 'git.flagCreateRight',
};
const problem = computed(() => {
  const code = props.source?.problem;
  if (!code) return '';
  if (code.startsWith('status_')) return t('git.status', { status: code.slice('status_'.length) });
  const known = problems[code];
  return known ? t(known) : code;
});

async function run(action: () => Promise<unknown>, message?: string) {
  if (busy.value) return;
  busy.value = true;
  await attempt(action, message);
  busy.value = false;
}
const save = () =>
  run(async () => {
    // Left out, the stored token stays.
    const token = form.noToken ? '' : form.token || undefined;
    await request('PUT', path.value, { url: form.url.trim(), token });
    await props.reload();
    reset();
  }, t('common.saved'));
const sync = () =>
  run(async () => {
    const after = await request<GitSource>('POST', `${path.value}/sync`);
    await props.reload();
    // Otherwise the panel tells what is wrong.
    if (!after.problem) notify(t('git.read'));
  });
function remove() {
  if (!confirm(t('git.confirmStop'))) return;
  void run(async () => {
    await request('DELETE', path.value);
    await props.reload();
  }, t('common.removed'));
}
</script>

<template>
  <form class="panel pad stack" :data-environment="environment.key" @submit.prevent="save">
    <h2>{{ environment.name }}</h2>
    <p v-if="environment.needs_approval && !source" class="hint">{{ t('git.protected') }}</p>
    <template v-else>
      <p v-if="source" class="hint">{{ t('git.setBy', { name: source.created_by }) }}</p>
      <p v-if="source?.applied_at" role="status">{{ t('git.applied', { time: time(source.applied_at) }) }}</p>
      <p v-if="source?.checked_at" class="hint">{{ t('git.checked', { time: time(source.checked_at) }) }}</p>
      <p v-if="problem" class="note bad" role="status">{{ problem }}</p>
      <div v-if="source?.flag_problems.length" class="note bad" role="status">
        <p>{{ t('git.skipped') }}</p>
        <ul>
          <li v-for="p in source.flag_problems" :key="`${p.flag}/${p.code}`"><span v-if="p.flag" class="mono">{{ p.flag }}: </span>{{ flagProblems[p.code] ? t(flagProblems[p.code]!) : p.code }}</li>
        </ul>
      </div>
      <label class="field">{{ t('git.url') }}
        <input v-model="form.url" type="url" required maxlength="2000" :disabled="!manages" placeholder="https://raw.githubusercontent.com/acme/flags/main/flags.json" />
        <small>{{ t('git.urlHint') }}</small>
      </label>
      <label class="field">{{ t('git.token') }}
        <input v-model="form.token" type="password" maxlength="2000" autocomplete="new-password" :disabled="!manages || form.noToken" :placeholder="source?.has_token ? t('export.unchanged') : ''" />
        <small>{{ t('git.tokenHint') }}</small>
      </label>
      <label v-if="source?.has_token && manages" class="check"><input v-model="form.noToken" type="checkbox" />{{ t('git.removeToken') }}</label>
      <div class="spread">
        <button v-if="manages" type="submit" :disabled="busy">{{ t('common.save') }}</button>
        <span v-if="source">
          <button type="button" :disabled="busy" @click="sync">{{ t('git.sync') }}</button>
          <button v-if="manages" type="button" class="quiet" :disabled="busy" @click="remove">{{ t('git.stop') }}</button>
        </span>
      </div>
    </template>
  </form>
</template>
