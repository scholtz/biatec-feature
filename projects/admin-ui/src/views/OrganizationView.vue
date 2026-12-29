<script setup lang="ts">
import { reactive, ref } from 'vue';
import { request } from '../api';
import { t } from '../i18n';
import { overview } from '../billing';
import { attempt, can, isOperator, loadShared, organization, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import NewOrganization from '../components/NewOrganization.vue';

const creating = ref(false);
const current = () => ({ name: organization.value?.name ?? '', approvals: organization.value?.approvals ?? true });
let shown = current();
const form = reactive({ ...shown });

async function load() {
  await loadShared();
  shown = current();
  Object.assign(form, shown);
}

async function save() {
  // Only what was edited here, because somebody else can have changed the rest.
  const { name, approvals } = shown;
  const update = {
    name: form.name === name ? undefined : form.name,
    approvals: form.approvals === approvals ? undefined : form.approvals,
  };
  await attempt(() => request('PATCH', '/organization', update), t('common.saved'));
  await attempt(load);
}
async function remove() {
  const key = organization.value?.key;
  if (!key || prompt(t('organization.confirmDelete', { key })) !== key) return;
  if (await attempt(() => request('DELETE', '/organization', { organization: key }))) location.href = '/';
}
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('organization.title') }}</h1><p class="mono muted">{{ organization?.key }}</p></div>
    <button v-if="state.methods?.sign_up" @click="creating = true">{{ t('organization.new') }}</button>
  </div>
  <template v-if="can('admin')">
    <form class="panel pad stack" @submit.prevent="save">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" maxlength="100" required /></label>
      <label class="check"><input v-model="form.approvals" type="checkbox" /><span>{{ t('organization.approvals') }}<br /><span class="hint">{{ t('organization.approvalsHint') }}</span></span></label>
      <div class="row"><button class="primary">{{ t('common.save') }}</button></div>
    </form>
    <section v-if="!isOperator" class="panel pad stack">
      <h2>{{ t('organization.delete') }}</h2>
      <p>{{ t('organization.deleteHint') }}</p>
      <p v-if="overview.offered">{{ t('billing.deleteNote') }}</p>
      <div class="row"><button class="danger" @click="remove">{{ t('organization.delete') }}</button></div>
    </section>
  </template>
  <ModalDialog v-if="creating" :title="t('organization.new')" @close="creating = false"><NewOrganization /></ModalDialog>
</template>
