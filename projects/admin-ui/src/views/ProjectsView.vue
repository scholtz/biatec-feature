<script setup lang="ts">
import { FolderKanban } from '@lucide/vue';
import { onMounted, reactive, ref } from 'vue';
import { useRouter } from 'vue-router';
import { request } from '../api';
import { keyPattern, toKey } from '../format';
import { attempt, can, isOperator, loadShared, state } from '../state';
import PersonBadge from '../components/PersonBadge.vue';
import ModalDialog from '../components/ModalDialog.vue';
import NewOrganization from '../components/NewOrganization.vue';
import { t } from '../i18n';

const router = useRouter();
const creating = ref(false);
const form = reactive({ name: '', key: '', description: '' });
onMounted(() => attempt(loadShared));

async function create() {
  await attempt(async () => {
    const body = { ...form, key: form.key || toKey(form.name) };
    // The server puts the organization in front of the key.
    const { key } = await request<{ key: string }>('POST', '/projects', body);
    await loadShared();
    await router.push(`/projects/${key}/flags`);
  }, t('projects.created'));
}
</script>

<template>
  <section v-if="!state.organizations.length && state.methods?.sign_up" class="panel pad welcome">
    <h1>{{ t('organization.welcome') }}</h1>
    <p>{{ t('organization.welcomeHint') }}</p>
    <NewOrganization />
  </section>
  <template v-else>
  <div class="spread">
    <h1>{{ t('projects.title') }}</h1>
    <button v-if="can('admin')" class="primary" @click="creating = true">{{ t('projects.new') }}</button>
  </div>
  <div v-if="state.projects.length" class="projects">
    <RouterLink v-for="p in state.projects" :key="p.key" :to="`/projects/${p.key}/flags`" class="panel pad">
      <PersonBadge :name="p.name" square />
      <h2>{{ p.name }}</h2>
      <p class="muted">{{ p.description || p.key }}</p>
      <div class="row">
        <span class="tag">{{ t('projects.flags', { count: p.flags }) }}</span>
        <span v-if="p.running_experiments" class="tag on">{{ t('projects.experiments', { count: p.running_experiments }) }}</span>
        <span v-if="p.open_change_requests" class="tag warn">{{ t('projects.requests', { count: p.open_change_requests }) }}</span>
      </div>
    </RouterLink>
  </div>
  <div v-else class="panel empty">
    <FolderKanban />
    <p>{{ can('admin') ? t('projects.first') : t('projects.none') }}</p>
    <button v-if="can('admin')" class="primary" @click="creating = true">{{ t('projects.new') }}</button>
  </div>
  </template>

  <ModalDialog v-if="creating" :title="t('projects.new')" @close="creating = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.name') }}<input v-model="form.name" required autofocus /></label>
      <label class="field">{{ t('common.key') }}<input v-model="form.key" class="mono" :placeholder="toKey(form.name)" :required="!toKey(form.name)" :pattern="keyPattern" /><small>{{ t('projects.keyHint') }}<template v-if="!isOperator"> <span class="mono">{{ state.me?.organization }}.{{ form.key || toKey(form.name) || '…' }}</span></template></small></label>
      <label class="field">{{ t('common.description') }}<input v-model="form.description" /></label>
      <div class="row"><button class="primary">{{ t('projects.create') }}</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
.welcome { display: grid; gap: 16px; max-width: 620px; }
.projects { display: grid; gap: 14px; grid-template-columns: repeat(auto-fill, minmax(min(300px, 100%), 1fr)); }
.projects a { color: inherit; text-decoration: none; display: grid; gap: 8px; align-content: start; transition: border-color 0.15s, box-shadow 0.15s; }
.projects a:hover { border-color: var(--on); box-shadow: 0 8px 24px -12px #0005; }
</style>
