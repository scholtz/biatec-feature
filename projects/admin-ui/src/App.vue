<script setup lang="ts">
import { Bot, Boxes, Receipt, Braces, ChartColumnBig, Gauge, Mail, MessageSquare, DatabaseZap, KeyRound, Building2, FlaskConical, Flag, FolderKanban, GitBranch, GitPullRequest, History, CalendarClock, LogOut, Plug, ScrollText, Server, UsersRound, Webhook } from '@lucide/vue';
import { computed, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { request } from './api';
import { attempt, can, dismiss, isOperator, organization, permits, showOrganization, state, toasts } from './state';
import { own } from './own-flags';
import { all, loadBilling, overview, warning } from './billing';
import PersonBadge from './components/PersonBadge.vue';
import LanguageSelect from './components/LanguageSelect.vue';
import SponsorLink from './components/SponsorLink.vue';
import ProposalDialog from './components/ProposalDialog.vue';
import FeedbackDialog from './components/FeedbackDialog.vue';
import { t } from './i18n';

const route = useRoute();
const router = useRouter();
const open = ref(false);
const telling = ref(false);
watch(() => route.fullPath, () => (open.value = false));
// What cannot be loaded is tried again on the billing page, which says why.
// A load that failed is tried again on the next page.
let failed = false;
const billing = () => void loadBilling().then(() => (failed = false), () => (failed = true));
watch(() => state.me, billing, { immediate: true });
watch(() => route.path, () => failed && billing());
const warnings = { stopped: 'billing.stopped', used: 'billing.warn100', nearly: 'billing.warn80', overdue: 'billing.overdueNote' } as const;
const used = computed(() => (overview.value.offered ? (overview.value.free_used_percent ?? 0) : 0));

const project = computed(() => route.params.project as string | undefined);
const links = computed(() =>
  [
    { path: 'flags', label: t('flags.title'), icon: Flag },
    { path: 'segments', label: t('segments.title'), icon: Boxes },
    ...(own.experiments ? [{ path: 'experiments', label: t('experiments.title'), icon: FlaskConical }] : []),
    { path: 'change-requests', label: t('requests.title'), icon: GitPullRequest },
    { path: 'schedules', label: t('schedules.title'), icon: CalendarClock },
    ...(permits('project_manage', project.value) ? [{ path: 'git', label: t('git.title'), icon: GitBranch }] : []),
    { path: 'connect', label: t('connect.title'), icon: Plug },
    { path: 'audit', label: t('audit.history'), icon: History },
  ].map((link) => ({ ...link, to: `/projects/${project.value}/${link.path}` })),
);

function select(event: Event) {
  void router.push(`/projects/${(event.target as HTMLSelectElement).value}/flags`);
}

async function enter(event: Event) {
  const select = event.target as HTMLSelectElement;
  const key = select.value;
  // A full load clears data of the other organization from memory.
  if (await attempt(() => request('POST', '/auth/organization', { organization: key }))) location.href = '/';
  // The page still works in the old one, and must not show anything else.
  else select.value = organization.value?.key ?? '';
}

async function logout() {
  // A full load also clears data of the previous user from memory. Never show the
  // sign-in page while the session still works.
  if (await attempt(() => request('POST', '/auth/logout'))) location.href = '/login';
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
        <template v-if="showOrganization">
          <select v-if="state.organizations.length > 1" class="organization" :value="organization?.key" :aria-label="t('organization.current')" @change="enter">
            <option v-for="o in state.organizations" :key="o.key" :value="o.key">{{ o.name }}</option>
          </select>
          <strong v-else class="organization">{{ organization?.name }}</strong>
        </template>
        <template v-if="project">
          <select :value="project" :aria-label="t('common.project')" @change="select">
            <option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option>
          </select>
          <RouterLink v-for="link in links" :key="link.to" :to="link.to" :class="{ exact: route.path.startsWith(link.to) }"><component :is="link.icon" />{{ link.label }}</RouterLink>
          <hr />
        </template>
        <RouterLink to="/" :class="{ exact: route.path === '/' }" class="plain"><FolderKanban />{{ t('projects.title') }}</RouterLink>
        <RouterLink v-if="isOperator && state.me?.grants.length" to="/environments"><Server />{{ t('environments.title') }}</RouterLink>
        <RouterLink v-if="permits('members_manage', undefined, true)" to="/access"><UsersRound />{{ t('access.title') }}</RouterLink>
        <RouterLink v-else-if="state.me?.grants.length" to="/tokens"><KeyRound />{{ t('access.tokens') }}</RouterLink>
        <RouterLink v-if="state.me?.grants.length" to="/assistants"><Bot />{{ t('assistants.title') }}</RouterLink>
        <RouterLink v-if="permits('webhooks_manage')" to="/webhooks"><Webhook />{{ t('webhooks.title') }}</RouterLink>
        <RouterLink v-if="permits('organization_manage', undefined, true)" to="/mail"><Mail />{{ t('mail.title') }}</RouterLink>
        <RouterLink v-if="permits('organization_manage', undefined, true)" to="/export"><DatabaseZap />{{ t('export.title') }}</RouterLink>
        <RouterLink v-if="permits('audit_read')" to="/usage"><ChartColumnBig />{{ t('usage.page') }}</RouterLink>
        <RouterLink v-if="permits('audit_read')" to="/audit"><ScrollText />{{ t('audit.title') }}</RouterLink>
        <RouterLink v-if="isOperator && can('admin')" to="/oversight"><Gauge />{{ t('oversight.title') }}</RouterLink>
        <RouterLink v-if="overview.offered || all.length" to="/billing" :class="{ exact: route.path.startsWith('/billing') }"><Receipt />{{ t('billing.title') }}</RouterLink>
        <RouterLink v-if="showOrganization" to="/organization"><Building2 />{{ t('organization.title') }}</RouterLink>
        <a href="/api/v1/openapi.json" target="_blank" rel="noopener"><Braces />{{ t('nav.api') }}</a>
        <div class="me">
          <span class="person"><PersonBadge :name="state.me?.name ?? ''" />{{ state.me?.name }}</span>
          <LanguageSelect />
          <button v-if="state.methods?.sign_up" @click="telling = true"><MessageSquare :size="15" />{{ t('feedback.title') }}</button>
          <button @click="logout"><LogOut :size="15" />{{ t('nav.signOut') }}</button>
          <SponsorLink />
        </div>
      </nav>
    </header>
    <main>
      <p v-if="own.announcement" class="note warn" role="status">{{ own.announcement }}</p>
      <p v-if="warning" class="note" :class="warning === 'nearly' ? 'warn' : 'bad'" role="status">
        {{ t(warnings[warning], { percent: used }) }} <RouterLink v-if="!route.path.startsWith('/billing')" to="/billing">{{ t('billing.enter') }}</RouterLink>
      </p>
      <RouterView :key="route.path" />
    </main>
  </div>
  <ProposalDialog />
  <FeedbackDialog v-if="telling" @close="telling = false" />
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
nav a { color: inherit; text-decoration: none; padding: 7px 10px; border-radius: 6px; display: flex; align-items: center; gap: 10px; transition: background 0.12s; }
nav > a svg { flex: none; width: 17px; height: 17px; opacity: 0.75; }
nav > a:is(.router-link-active:not(.plain), .exact) svg { opacity: 1; color: #c3e87a; }
.person { display: flex; align-items: center; gap: 9px; }
nav a:hover { background: #ffffff10; }
nav a.router-link-active:not(.plain), nav a.exact { background: #7fb51c38; color: #fff; }
nav :deep(select) { background: #ffffff0f; border-color: #ffffff2b; color: #fff; }
nav > select, strong.organization { margin-bottom: 8px; }
strong.organization { padding-inline: 10px; overflow-wrap: anywhere; }
nav :deep(option) { color: #000; background: #fff; }
nav hr { border: 0; border-top: 1px solid #ffffff1f; width: 100%; margin: 10px 0; }
.me { margin-top: auto; padding: 14px 10px 0; font-size: 0.85rem; display: grid; gap: 8px; justify-items: start; overflow-wrap: anywhere; }
.me :deep(a) { padding: 0; }
.me button { background: none; color: inherit; border-color: #ffffff2b; padding: 4px 10px; }
main { padding: 28px clamp(16px, 4vw, 44px) 64px; max-width: 1240px; width: 100%; display: grid; gap: 18px; align-content: start; }
main > * { min-width: 0; }
@media (prefers-reduced-motion: no-preference) {
  main > :not(.note) { animation: enter 0.2s ease-out; }
  @keyframes enter { from { opacity: 0; translate: 0 6px; } }
  .toasts > div { animation: enter 0.2s ease-out; }
}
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
