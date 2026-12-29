<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue';
import { get, request } from '../api';
import { attempt } from '../state';
import { languages, t, language as current } from '../i18n';

interface Template { kind: string; language: string; subject: string; body: string; custom: boolean; ignored: boolean }
interface Templates { enabled: boolean; placeholders: Record<string, string[]>; templates: Template[]; restricted: boolean; max_body: number }
interface Preview { subject: string; text: string; html: string }

const data = ref<Templates>();
const kind = ref('invitation');
const lang = ref<string>(current.value);
const form = reactive({ subject: '', body: '' });
const preview = ref<Preview>();

const selected = computed(() => data.value?.templates.find((x) => x.kind === kind.value && x.language === lang.value));
const kinds = computed(() => Object.keys(data.value?.placeholders ?? {}));
// What the form was filled with, to see whether it was changed.
const saved = reactive({ subject: '', body: '' });
const dirty = computed(() => saved.subject !== form.subject || saved.body !== form.body);
const path = computed(() => `/mail-templates/${kind.value}/${lang.value}`);

function fill() {
  form.subject = selected.value?.subject ?? '';
  form.body = selected.value?.body ?? '';
  [saved.subject, saved.body] = [form.subject, form.body];
  preview.value = undefined;
}
async function load() {
  data.value = await get<Templates>('/mail-templates');
  fill();
}
onMounted(() => attempt(load));
// Switching with unsaved changes asks first.
let shown = { kind: kind.value, lang: lang.value };
watch([kind, lang], () => {
  if (kind.value === shown.kind && lang.value === shown.lang) return;
  if (dirty.value && !confirm(t('mail.confirmDiscard'))) {
    [kind.value, lang.value] = [shown.kind, shown.lang];
    return;
  }
  shown = { kind: kind.value, lang: lang.value };
  fill();
});

const save = () => attempt(async () => { await request('PUT', path.value, form); await load(); }, t('mail.saved'));
const reset = () => {
  if (confirm(t('mail.confirmReset'))) void attempt(async () => { await request('DELETE', path.value); await load(); }, t('mail.resetDone'));
};
const show = () => attempt(async () => { preview.value = await request<Preview>('POST', `${path.value}/preview`, form); });
</script>

<template>
  <h1>{{ t('mail.title') }}</h1>
  <p class="hint">{{ t('mail.hint') }}</p>
  <p v-if="data && !data.enabled" class="note warn" role="status">{{ t('mail.notEnabled') }}</p>
  <section v-if="data" class="panel pad stack">
    <div class="row">
      <label v-if="kinds.length > 1" class="field">{{ t('mail.kind') }}
        <select v-model="kind"><option v-for="k in kinds" :key="k" :value="k">{{ k === 'invitation' ? t('mail.kind.invitation') : k }}</option></select>
      </label>
      <label class="field">{{ t('common.language') }}
        <select v-model="lang"><option v-for="(name, code) in languages" :key="code" :value="code">{{ name }}</option></select>
      </label>
      <span v-if="selected?.custom" class="badge">{{ t('mail.custom') }}</span>
    </div>
    <p v-if="selected?.ignored" class="note warn" role="status">{{ t('mail.ignored') }}</p>
    <form class="stack" @submit.prevent="save">
      <label class="field">{{ t('mail.subject') }}<input v-model="form.subject" required maxlength="200" /></label>
      <label class="field">{{ t('mail.body') }}<textarea v-model="form.body" rows="12" required></textarea></label>
      <p class="hint">{{ t('mail.placeholders') }} <code v-for="p in data.placeholders[kind]" :key="p">{{ '{' + p + '}' }} </code></p>
      <p v-if="data.restricted" class="hint">{{ t('mail.restricted', { max: data.max_body }) }}</p>
      <div class="row">
        <button class="primary" :disabled="!dirty">{{ t('mail.save') }}</button>
        <button type="button" @click="show">{{ t('mail.preview') }}</button>
        <button v-if="selected?.custom" type="button" class="quiet" @click="reset">{{ t('mail.reset') }}</button>
      </div>
    </form>
    <div v-if="preview" class="stack">
      <h2>{{ t('mail.preview') }}</h2>
      <p><strong>{{ preview.subject }}</strong></p>
      <pre class="muted">{{ preview.text }}</pre>
    </div>
  </section>
</template>
