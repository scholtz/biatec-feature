<script setup lang="ts">
import { reactive } from 'vue';
import { request } from '../api';
import { keyPattern, toKey } from '../format';
import { t } from '../i18n';
import { attempt } from '../state';

const form = reactive({ name: '', key: '' });

async function create() {
  const body = { name: form.name, key: form.key || toKey(form.name) };
  // A full load clears data of the previous organization from memory.
  if (await attempt(() => request('POST', '/organizations', body))) location.href = '/';
}
</script>

<template>
  <form class="stack" @submit.prevent="create">
    <label class="field">{{ t('common.name') }}<input v-model="form.name" name="organization" maxlength="100" required autofocus autocomplete="organization" /></label>
    <label class="field">{{ t('common.key') }}<input v-model="form.key" class="mono" :placeholder="toKey(form.name)" :required="!toKey(form.name)" :pattern="keyPattern" /><small>{{ t('organization.keyHint', { example: `${form.key || toKey(form.name) || 'acme'}.web` }) }}</small></label>
    <div class="row"><button class="primary">{{ t('organization.create') }}</button></div>
  </form>
</template>
