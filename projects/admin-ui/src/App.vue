<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { request } from './api';
import { attempt, can, dismiss, state, toasts } from './state';
import { own } from './own-flags';
import LanguageSelect from './components/LanguageSelect.vue';
import SponsorLink from './components/SponsorLink.vue';
import ProposalDialog from './components/ProposalDialog.vue';
import { t } from './i18n';

const route = useRoute();
const router = useRouter();
const open = ref(false);
watch(() => route.fullPath, () => (open.value = false));

const project = computed(() => route.params.project as string | undefined);
const links = computed(() =>
  [
    ['flags', t('flags.title')],
    ['segments', t('segments.title')],
    ...(own.experiments ? [['experiments', t('experiments.title')]] : []),
    ['change-requests', t('requests.title')],
    ['connect', t('connect.title')],
    ['audit', t('audit.history')],
  ].map(([path, label]) => ({ to: `/projects/${project.value}/${path}`, label })),
);

function select(event: Event) {
  void router.push(`/projects/${(event.target as HTMLSelectElement).value}/flags`);
}

async function logout() {
  await attempt(() => request('POST', '/auth/logout'));
  // A full load also clears data of the previous user from memory.
  location.href = '/login';
}
</script>

<template>
  <RouterView v-if="route.meta.public" />
  <div v-else class="shell">
    <header class="rail">
      <div class="brand">
        <RouterLink to="/"><img src="/brand/feature-v2-color.svg" alt="Biatec Feature" width="181" height="42" /></RouterLink>
        <button class="menu" :aria-expanded="open" @click="open = !open">{{ t('nav.menu') }}</button>
      </div>
      <nav :class="{ open }" :aria-label="t('nav.main')">
        <template v-if="project">
          <select :value="project" :aria-label="t('common.project')" @change="select">
            <option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option>
          </select>
          <RouterLink v-for="link in links" :key="link.to" :to="link.to" :class="{ exact: route.path.startsWith(link.to) }">{{ link.label }}</RouterLink>
          <hr />
        </template>
        <RouterLink to="/" :class="{ exact: route.path === '/' }" class="plain">{{ t('projects.title') }}</RouterLink>
        <RouterLink to="/environments">{{ t('environments.title') }}</RouterLink>
        <template v-if="can('admin')">
          <RouterLink to="/access">{{ t('access.title') }}</RouterLink>
          <RouterLink to="/audit">{{ t('audit.title') }}</RouterLink>
        </template>
        <a href="/api/v1/openapi.json" target="_blank" rel="noopener">{{ t('nav.api') }}</a>
        <div class="me">
          <span>{{ state.me?.name }}</span>
          <LanguageSelect />
          <button @click="logout">{{ t('nav.signOut') }}</button>
          <SponsorLink />
        </div>
      </nav>
    </header>
    <main>
      <p v-if="own.announcement" class="note warn" role="status">{{ own.announcement }}</p>
      <RouterView :key="route.path" />
    </main>
  </div>
  <ProposalDialog />
  <div class="toasts" role="status">
    <div v-for="toast in toasts" :key="toast.id" :class="{ error: toast.error }">
      {{ toast.text }}
      <button class="quiet" :aria-label="t('common.close')" @click="dismiss(toast.id)">✕</button>
    </div>
  </div>
</template>

<style scoped>
.shell { display: grid; grid-template-columns: 224px minmax(0, 1fr); min-height: 100vh; }
.rail :deep(.sponsor a) { color: inherit; }
.rail { background: var(--rail); color: var(--rail-ink); padding: 18px 12px; position: sticky; top: 0; height: 100vh; display: flex; flex-direction: column; gap: 18px; }
.brand { display: flex; justify-content: space-between; align-items: center; }
.brand img { display: block; }
.menu { display: none; background: none; color: inherit; border-color: #4d5f2a80; }
nav { display: flex; flex-direction: column; gap: 2px; flex: 1; min-height: 0; overflow-y: auto; }
nav a { color: inherit; text-decoration: none; padding: 7px 10px; border-radius: 6px; }
nav a:hover { background: #ffffff10; }
nav a.router-link-active:not(.plain), nav a.exact { background: #7fb51c38; color: #fff; }
nav select { background: #ffffff0f; border-color: #ffffff2b; color: #fff; margin-bottom: 8px; }
nav :deep(option) { color: #000; background: #fff; }
nav hr { border: 0; border-top: 1px solid #ffffff1f; width: 100%; margin: 10px 0; }
.me { margin-top: auto; padding: 14px 10px 0; font-size: 0.85rem; display: grid; gap: 8px; justify-items: start; overflow-wrap: anywhere; }
.me :deep(a) { padding: 0; }
.me button { background: none; color: inherit; border-color: #ffffff2b; padding: 4px 10px; }
main { padding: 28px clamp(16px, 4vw, 44px) 64px; max-width: 1240px; width: 100%; display: grid; gap: 18px; align-content: start; }
main > * { min-width: 0; }
.toasts { position: fixed; inset-inline-end: 18px; bottom: 18px; display: grid; gap: 8px; z-index: 30; max-width: min(420px, calc(100vw - 36px)); }
.toasts > div { background: var(--rail); color: #fff; padding-block: 10px; padding-inline: 16px 8px; border-radius: var(--radius); display: flex; justify-content: space-between; gap: 10px; box-shadow: 0 6px 24px #0004; }
.toasts > div.error { background: #8f1f16; }
.toasts button { color: #ffffffb0; }
@media (max-width: 800px) {
  .shell { grid-template-columns: minmax(0, 1fr); }
  .rail { position: static; height: auto; padding: 12px; }
  .menu { display: inline-flex; }
  nav { display: none; }
  nav.open { display: flex; }
}
</style>
