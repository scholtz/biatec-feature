<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Binding, Invitation, Role, Token, User } from '../api';
import { attempt, getNew, isOperator, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';
import { t, time } from '../i18n';

const users = ref<User[]>([]);
const bindings = ref<Binding[]>([]);
const tokens = ref<Token[]>([]);
const dialog = ref<'user' | 'binding' | 'token' | 'invitation' | null>(null);
const secret = ref('');
const invitations = ref<Invitation[]>([]);
const invitationLink = ref('');
/** Others join with an invitation, the operator of a company installation creates accounts. */
const invites = computed(() => !isOperator.value || !!state.methods?.github);
const roles = computed((): { value: Role; label: string }[] => [
  { value: 'viewer', label: t('role.viewerHelp') },
  { value: 'editor', label: t('role.editorHelp') },
  { value: 'approver', label: t('role.approverHelp') },
  { value: 'admin', label: t('role.adminHelp') },
]);
const user = reactive({ username: '', display_name: '', password: '' });
const scope = { role: 'editor' as Role, project: null as string | null, environment: null as string | null };
const binding = reactive({ kind: isOperator.value ? 'group' : 'user', group_name: '', user_id: '', ...scope });
const invitation = reactive({ role: 'editor' as Role, project: null as string | null });
const token = reactive({ name: '', expires_in_days: 90 as number | null, ...scope });

async function load() {
  [users.value, bindings.value, tokens.value, invitations.value] = await Promise.all([
    get<User[]>('/users'), get<Binding[]>('/role-bindings'), get<Token[]>('/tokens'), getNew<Invitation>('/invitations'),
  ]);
}
onMounted(() => attempt(load));

async function run(action: () => Promise<unknown>, message: string) {
  if (await attempt(action, message)) dialog.value = null;
  await attempt(load);
}
const createUser = () => run(() => request('POST', '/users', user), t('access.userCreated'));
function createBinding() {
  const { kind, group_name, user_id, ...rest } = binding;
  return run(() => request('POST', '/role-bindings', { ...rest, ...(kind === 'group' ? { group_name } : { user_id }) }), t('access.roleAssigned'));
}
const createInvitation = () =>
  run(async () => {
    const created = await request<{ invitation: string }>('POST', '/invitations', invitation);
    // Browsers do not send the part after # to servers, so it is in no log.
    invitationLink.value = `${location.origin}/invitation#${created.invitation}`;
  }, t('action.invitation.create'));
const createToken = () =>
  run(async () => {
    const body = { ...token, expires_in_days: token.expires_in_days || null };
    secret.value = (await request<{ token: string }>('POST', '/tokens', body)).token;
  }, t('access.tokenCreated'));
const toggle = (u: User) => run(() => request('PATCH', `/users/${u.id}`, { disabled: !u.disabled }), u.disabled ? t('access.userEnabled') : t('access.userDisabled'));
function remove(path: string, text: string) {
  if (confirm(text)) void run(() => request('DELETE', path), t('common.removed'));
}
const where = (x: { project: string | null; environment: string | null }) => `${x.project ?? t('common.allProjects')} / ${x.environment ?? t('common.allEnvironments')}`;
</script>

<template>
  <h1>{{ t('access.title') }}</h1>
  <section class="panel">
    <div class="pad spread"><div><h2>{{ t('access.roles') }}</h2><p v-if="isOperator" class="hint">{{ t('access.rolesHint') }}</p></div><button class="primary" @click="dialog = 'binding'">{{ t('access.assign') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('common.who') }}</th><th>{{ t('common.role') }}</th><th>{{ t('common.where') }}</th><th /></tr></thead>
      <tbody><tr v-for="b in bindings" :key="b.id"><td><span v-if="b.group_name" class="tag">{{ t('access.group') }}</span> {{ b.group_name ?? b.username }}</td><td>{{ t(`role.${b.role}`) }}</td><td>{{ where(b) }}</td><td class="actions"><button class="quiet" @click="remove(`/role-bindings/${b.id}`, t('access.confirmRemoveRole'))">{{ t('common.remove') }}</button></td></tr></tbody>
    </table></div>
  </section>
  <section class="panel">
    <div class="pad spread"><div><h2>{{ t('access.users') }}</h2><p class="hint">{{ isOperator ? t('access.usersHint') : t('access.membersHint') }}</p></div><button v-if="isOperator" @click="dialog = 'user'">{{ t('access.newUser') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('access.user') }}</th><th>{{ t('access.source') }}</th><template v-if="isOperator"><th>{{ t('access.groups') }}</th><th>{{ t('access.lastSignIn') }}</th><th /></template></tr></thead>
      <tbody><tr v-for="u in users" :key="u.id"><td>{{ u.display_name || u.username }}<div class="hint">{{ u.username }}</div></td><td>{{ { local: t('provider.local'), ldap: 'Active Directory', oidc: t('provider.oidc'), github: 'GitHub' }[u.provider] }}<div v-if="u.provisioned" class="hint">{{ t('access.provisioned') }}</div></td><template v-if="isOperator"><td>{{ u.groups.join(', ') || '–' }}</td><td>{{ time(u.last_login_at ?? null) }}</td><td class="actions"><span v-if="u.disabled" class="tag bad">{{ t('access.disabled') }}</span> <button class="quiet" :disabled="state.me?.id === `user:${u.id}`" @click="toggle(u)">{{ u.disabled ? t('access.enable') : t('access.disable') }}</button></td></template></tr></tbody>
    </table></div>
  </section>
  <section v-if="invites" class="panel">
    <div class="pad spread"><div><h2>{{ t('invitation.title') }}</h2><p class="hint">{{ t('invitation.hint') }}</p></div><button :class="{ primary: !isOperator }" @click="dialog = 'invitation'">{{ t('invitation.new') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('common.role') }}</th><th>{{ t('common.project') }}</th><th>{{ t('common.who') }}</th><th>{{ t('access.expires') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="i in invitations" :key="i.id"><td>{{ t(`role.${i.role}`) }}</td><td>{{ i.project ?? t('common.allProjects') }}</td><td>{{ i.created_by }}</td><td>{{ time(i.expires_at) }}</td><td class="actions"><button class="quiet" @click="remove(`/invitations/${i.id}`, t('invitation.confirmRevoke'))">{{ t('common.revoke') }}</button></td></tr>
        <tr v-if="!invitations.length"><td colspan="5" class="muted">{{ t('invitation.empty') }}</td></tr>
      </tbody>
    </table></div>
  </section>
  <section class="panel">
    <div class="pad spread"><div><h2>{{ t('access.tokens') }}</h2><p class="hint">{{ t('access.tokensHint') }}</p></div><button @click="dialog = 'token'">{{ t('access.newToken') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('common.name') }}</th><th>{{ t('access.token') }}</th><th>{{ t('common.role') }}</th><th>{{ t('common.where') }}</th><th>{{ t('access.expires') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="x in tokens" :key="x.id"><td>{{ x.name }}<div class="hint">{{ x.created_by }}</div></td><td class="mono">{{ x.hint }}</td><td>{{ t(`role.${x.role}`) }}</td><td>{{ where(x) }}</td><td>{{ x.expires_at ? time(x.expires_at) : t('common.never') }}</td><td class="actions"><button class="quiet" @click="remove(`/tokens/${x.id}`, t('access.confirmRevoke', { name: x.name }))">{{ t('common.revoke') }}</button></td></tr>
        <tr v-if="!tokens.length"><td colspan="6" class="muted">{{ t('access.noTokens') }}</td></tr>
      </tbody>
    </table></div>
  </section>

  <ModalDialog v-if="dialog === 'user'" :title="t('access.newUser')" @close="dialog = null">
    <form class="stack" @submit.prevent="createUser">
      <label class="field">{{ t('signIn.userName') }}<input v-model="user.username" required autofocus autocomplete="off" /></label>
      <label class="field">{{ t('access.fullName') }}<input v-model="user.display_name" /></label>
      <label class="field">{{ t('signIn.password') }}<input v-model="user.password" type="password" minlength="12" required autocomplete="new-password" /><small>{{ t('access.passwordHint') }}</small></label>
      <div class="row"><button class="primary">{{ t('access.createUser') }}</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="dialog === 'binding'" :title="t('access.assign')" @close="dialog = null">
    <form class="stack" @submit.prevent="createBinding">
      <div v-if="isOperator" class="row"><label class="check"><input v-model="binding.kind" type="radio" value="group" /> {{ t('access.directoryGroup') }}</label><label class="check"><input v-model="binding.kind" type="radio" value="user" /> {{ t('access.user') }}</label></div>
      <label v-if="binding.kind === 'group'" class="field">{{ t('access.groupName') }}<input v-model="binding.group_name" required /><small>{{ t('access.groupHint') }}</small></label>
      <label v-else class="field">{{ t('access.user') }}<select v-model="binding.user_id" required><option v-for="u in users" :key="u.id" :value="u.id">{{ u.username }} ({{ u.provider }})</option></select></label>
      <label class="field">{{ t('common.role') }}<select v-model="binding.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option></select></label>
      <div class="grid-2">
        <label class="field">{{ t('common.project') }}<select v-model="binding.project"><option :value="null">{{ t('common.allProjects') }}</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
        <label class="field">{{ t('common.environment') }}<select v-model="binding.environment"><option :value="null">{{ t('common.allEnvironments') }}</option><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      </div>
      <div class="row"><button class="primary">{{ t('access.assign') }}</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="dialog === 'invitation'" :title="t('invitation.new')" @close="dialog = null">
    <form class="stack" @submit.prevent="createInvitation">
      <label class="field">{{ t('common.role') }}<select v-model="invitation.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option></select></label>
      <label class="field">{{ t('common.project') }}<select v-model="invitation.project"><option :value="null">{{ t('common.allProjects') }}</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
      <div class="row"><button class="primary">{{ t('invitation.create') }}</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="dialog === 'token'" :title="t('access.newApiToken')" @close="dialog = null">
    <form class="stack" @submit.prevent="createToken">
      <label class="field">{{ t('common.name') }}<input v-model="token.name" required autofocus /></label>
      <label class="field">{{ t('common.role') }}<select v-model="token.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option></select></label>
      <div class="grid-2">
        <label class="field">{{ t('common.project') }}<select v-model="token.project"><option :value="null">{{ t('common.allProjects') }}</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
        <label class="field">{{ t('common.environment') }}<select v-model="token.environment"><option :value="null">{{ t('common.allEnvironments') }}</option><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      </div>
      <label class="field">{{ t('access.days') }}<input v-model.number="token.expires_in_days" type="number" min="1" max="3650" /><small>{{ t('access.daysHint') }}</small></label>
      <div class="row"><button class="primary">{{ t('access.createToken') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="invitationLink" :title="t('invitation.link')" :secret="invitationLink" @close="invitationLink = ''"><p class="hint">{{ t('invitation.linkHint') }}</p></SecretDialog>
  <SecretDialog v-if="secret" :title="t('access.apiToken')" :secret="secret" @close="secret = ''" />
</template>
