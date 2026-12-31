<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { request } from '../api';
import { attempt, getNew } from '../state';
import { day, t } from '../i18n';

interface Stored { kind: string; settings: Record<string, string> | null; exported_through: string; problem: string }

const stored = ref<Stored[]>([]);
const clickhouse = computed(() => stored.value.find((w) => w.kind === 'clickhouse'));
const form = reactive({ url: '', database: 'default', username: '', password: '' });
const busy = ref(false);
/** The test is of what is saved, so it waits until the form is that. */
const changed = computed(() => {
  const settings = clickhouse.value?.settings ?? {};
  return !!form.password || (['url', 'database', 'username'] as const).some((k) => form[k] !== settings[k]);
});

async function load() {
  await attempt(async () => {
    stored.value = await getNew<Stored>('/warehouses');
    const settings = clickhouse.value?.settings;
    if (settings) Object.assign(form, { url: settings.url, database: settings.database, username: settings.username });
  });
}
async function run(action: () => Promise<unknown>, message: string) {
  if (busy.value) return;
  busy.value = true;
  await attempt(action, message);
  busy.value = false;
}
const save = () =>
  run(async () => {
    const { password, ...rest } = form;
    // Left empty, the stored one stays.
    await request('PUT', '/warehouses/clickhouse', password || !clickhouse.value ? form : rest);
    form.password = '';
    await load();
  }, t('common.saved'));
const test = () => run(() => request('POST', '/warehouses/clickhouse/test'), t('export.works'));
function remove() {
  if (!confirm(t('export.confirmStop'))) return;
  void run(async () => {
    await request('DELETE', '/warehouses/clickhouse');
    // Saving again must not enter it without a password.
    Object.assign(form, { url: '', database: 'default', username: '', password: '' });
    await load();
  }, t('common.removed'));
}
onMounted(load);
</script>

<template>
  <div><h1>{{ t('export.title') }}</h1><p class="muted">{{ t('export.hint') }}</p></div>
  <form class="panel pad stack" @submit.prevent="save">
    <h2>ClickHouse</h2>
    <p class="hint">{{ t('export.tables') }} <span class="mono">biatec_exposures, biatec_events, biatec_evaluations</span></p>
    <p v-if="clickhouse?.exported_through" role="status">{{ t('export.through', { date: day(clickhouse.exported_through) }) }}</p>
    <p v-if="clickhouse?.problem" class="note bad" role="status">{{ clickhouse.problem }}</p>
    <label>{{ t('webhooks.address') }}<input v-model.trim="form.url" type="url" required placeholder="https://clickhouse.example.com:8443" /></label>
    <label>{{ t('export.database') }}<input v-model.trim="form.database" required pattern="[A-Za-z0-9_\-]+" maxlength="100" /></label>
    <label>{{ t('signIn.userName') }}<input v-model.trim="form.username" required pattern="[A-Za-z0-9_\-]+" maxlength="100" autocomplete="off" /></label>
    <label>{{ t('signIn.password') }}<input v-model="form.password" type="password" :required="!clickhouse" maxlength="1000" autocomplete="new-password" :placeholder="clickhouse ? t('export.unchanged') : ''" /></label>
    <div class="spread">
      <button type="submit" :disabled="busy">{{ t('common.save') }}</button>
      <span v-if="clickhouse">
        <button type="button" :disabled="busy || changed" @click="test">{{ t('export.test') }}</button>
        <button type="button" class="quiet" :disabled="busy" @click="remove">{{ t('export.stop') }}</button>
      </span>
    </div>
  </form>
</template>
