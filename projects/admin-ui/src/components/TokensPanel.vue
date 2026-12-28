<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue';
import { get, permissions, request } from '../api';
import type { Permission, Role, Token } from '../api';
import { attempt, state } from '../state';
import ModalDialog from './ModalDialog.vue';
import SecretDialog from './SecretDialog.vue';
import { t, time } from '../i18n';

/** Administrators see all tokens of the organization, others only their own. */
const tokens = ref<Token[]>([]);
const dialog = ref(false);
const secret = ref('');
const ranks: Role[] = ['viewer', 'editor', 'approver', 'admin'];
/** The server refuses more than the person has: start with their best role and its scope. */
const best = [...(state.me?.grants ?? [])].sort((a, b) => b.permissions.length - a.permissions.length || ranks.indexOf(b.role) - ranks.indexOf(a.role))[0];
/** A role of the organization shows as the smallest role. Its permissions are chosen from the list, with the role that has all of them. */
const custom = best?.role === 'viewer' && best.permissions.length > 0;
const roles = ([
  { value: 'viewer', label: () => t('role.viewerHelp') },
  { value: 'editor', label: () => t('role.editorHelp') },
  { value: 'approver', label: () => t('role.approverHelp') },
  { value: 'admin', label: () => t('role.adminHelp') },
] as { value: Role; label: () => string }[]).filter((r) => !best || custom || ranks.indexOf(r.value) <= ranks.indexOf(best.role));
const token = reactive({ name: '', permissions: (custom ? [...best.permissions] : []) as Permission[], expires_in_days: 90 as number | null, role: (custom ? 'admin' : (best?.role ?? 'viewer')) as Role, project: best?.project ?? null, environment: best?.environment ?? null });

/** Those of the chosen role that the person has. */
const rolePermissions: Record<Role, Permission[]> = {
  viewer: [],
  editor: ['flags_write'],
  approver: ['flags_write', 'changes_approve'],
  admin: permissions,
};
const allowed = computed(() => permissions.filter((p) => rolePermissions[token.role].includes(p) && (best?.permissions ?? []).includes(p)));
watch(() => token.role, () => (token.permissions = token.permissions.filter((p) => allowed.value.includes(p))));

const load = async () => void (tokens.value = await get<Token[]>('/tokens'));
onMounted(() => attempt(load));

async function create() {
  const created = await attempt(async () => {
    const body = { ...token, permissions: token.permissions.length ? token.permissions : undefined, expires_in_days: token.expires_in_days || null };
    secret.value = (await request<{ token: string }>('POST', '/tokens', body)).token;
  }, t('access.tokenCreated'));
  if (created) dialog.value = false;
  await attempt(load);
}
async function revoke(x: Token) {
  if (!confirm(t('access.confirmRevoke', { name: x.name }))) return;
  await attempt(() => request('DELETE', `/tokens/${x.id}`), t('common.removed'));
  await attempt(load);
}
const where = (x: { project: string | null; environment: string | null }) => `${x.project ?? t('common.allProjects')} / ${x.environment ?? t('common.allEnvironments')}`;
</script>

<template>
  <section class="panel">
    <div class="pad spread"><div><h2>{{ t('access.tokens') }}</h2><p class="hint">{{ t('access.tokensHint') }}</p></div><button @click="dialog = true">{{ t('access.newToken') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('common.name') }}</th><th>{{ t('access.token') }}</th><th>{{ t('common.role') }}</th><th>{{ t('common.where') }}</th><th>{{ t('access.expires') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="x in tokens" :key="x.id"><td>{{ x.name }}<div class="hint">{{ x.created_by }}</div></td><td class="mono">{{ x.hint }}</td><td>{{ t(`role.${x.role}`) }}<div v-if="x.permissions" class="hint">{{ x.permissions.map((p) => t(`permission.${p}`)).join(', ') || '–' }}</div></td><td>{{ where(x) }}</td><td>{{ x.expires_at ? time(x.expires_at) : t('common.never') }}</td><td class="actions"><button class="quiet" @click="revoke(x)">{{ t('common.revoke') }}</button></td></tr>
        <tr v-if="!tokens.length"><td colspan="6" class="muted">{{ t('access.noTokens') }}</td></tr>
      </tbody>
    </table></div>
  </section>
  <ModalDialog v-if="dialog" :title="t('access.newApiToken')" @close="dialog = false">
    <form class="stack" @submit.prevent="create">
      <label class="field">{{ t('common.name') }}<input v-model="token.name" required autofocus /></label>
      <label class="field">{{ t('common.role') }}<select v-model="token.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label() }}</option></select></label>
      <fieldset class="field"><legend>{{ t('permission.title') }}</legend>
        <label v-for="p in allowed" :key="p" class="check"><input v-model="token.permissions" type="checkbox" :value="p" /> {{ t(`permission.${p}`) }}</label>
        <small>{{ t('permission.hint') }}</small>
      </fieldset>
      <div class="grid-2">
        <label class="field">{{ t('common.project') }}<select v-model="token.project"><option :value="null">{{ t('common.allProjects') }}</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
        <label class="field">{{ t('common.environment') }}<select v-model="token.environment"><option :value="null">{{ t('common.allEnvironments') }}</option><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      </div>
      <label class="field">{{ t('access.days') }}<input v-model.number="token.expires_in_days" type="number" min="1" max="3650" /><small>{{ t('access.daysHint') }}</small></label>
      <div class="row"><button class="primary" :disabled="custom && !token.permissions.length">{{ t('access.createToken') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" :title="t('access.apiToken')" :secret="secret" @close="secret = ''" />
</template>
