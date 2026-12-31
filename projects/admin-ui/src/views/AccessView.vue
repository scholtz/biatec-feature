<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Binding, CustomRole, Invitation, Role, User } from '../api';
import { attempt, can, getNew, isOperator, notify, permits, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';
import TokensPanel from '../components/TokensPanel.vue';
import CustomRolesPanel from '../components/CustomRolesPanel.vue';
import { language as current, languages, t, time } from '../i18n';

const users = ref<User[]>([]);
const bindings = ref<Binding[]>([]);
const dialog = ref<'user' | 'binding' | 'invitation' | null>(null);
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
/** Those that the organization has defined. */
const defined = ref<CustomRole[]>([]);
/** Nobody removes a role that holds more than they have there. The server refuses it. */
function removable(binding: Binding) {
  const project = binding.project ?? undefined;
  const environment = binding.environment ?? undefined;
  if (!binding.role.startsWith('c:')) return can(binding.role as Role, project, environment);
  const wanted = defined.value.find((r) => r.name === binding.role.slice(2))?.permissions ?? [];
  return wanted.every((p) => state.me?.grants.some((g) => g.permissions.includes(p)
    && (g.project === null || g.project === project) && (g.environment === null || g.environment === environment)));
}
const roleName = (role: string) => (role.startsWith('c:') ? role.slice(2) : t(`role.${role as Role}`));
const user = reactive({ username: '', display_name: '', password: '' });
const scope = { role: 'editor' as Role | `c:${string}`, project: null as string | null, environment: null as string | null };
const binding = reactive({ kind: isOperator.value ? 'group' : 'user', group_name: '', user_id: '', ...scope });
const invitation = reactive({ role: 'editor' as Role, project: null as string | null, email: '', language: '' });
const mail = computed(() => !!state.methods?.mail);

async function load() {
  // Those who manage only a project do not see all accounts of the installation.
  const members = !isOperator.value || permits('members_manage');
  [users.value, bindings.value, invitations.value, defined.value] = await Promise.all([
    members ? get<User[]>('/users') : Promise.resolve([]), get<Binding[]>('/role-bindings'), getNew<Invitation>('/invitations'), get<CustomRole[]>('/custom-roles').catch(() => defined.value),
  ]);
}
onMounted(() => attempt(load));

async function run(action: () => Promise<unknown>, message: string) {
  if (await attempt(action, message)) dialog.value = null;
  await attempt(load);
}
const createUser = () => run(() => request('POST', '/users', user), t('access.userCreated'));
function createBinding() {
  const { kind, group_name, user_id, role, ...rest } = binding;
  // A role of the organization has the prefix.
  const given = role.startsWith('c:') ? { custom_role: role.slice(2) } : { role };
  return run(() => request('POST', '/role-bindings', { ...rest, ...given, ...(kind === 'group' ? { group_name } : { user_id }) }), t('access.roleAssigned'));
}
const createInvitation = () =>
  run(async () => {
    const { email: typed, language, ...rest } = invitation;
    const email = typed.trim();
    const created = await request<{ invitation: string; mail_sent?: boolean }>('POST', '/invitations', email ? { ...rest, email, language: language || current.value } : rest);
    if (email) notify(created.mail_sent ? t('invitation.mailSent') : t('invitation.mailFailed'), !created.mail_sent);
    invitation.email = '';
    invitation.language = '';
    // Browsers do not send the part after # to servers, so it is in no log.
    invitationLink.value = `${location.origin}/invitation#${created.invitation}`;
  }, t('action.invitation.create'));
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
      <tbody><tr v-for="b in bindings" :key="b.id"><td><span v-if="b.group_name" class="tag">{{ t('access.group') }}</span> {{ b.group_name ?? b.username }}</td><td>{{ roleName(b.role) }}</td><td>{{ where(b) }}</td><td class="actions"><button v-if="removable(b)" class="quiet" @click="remove(`/role-bindings/${b.id}`, t('access.confirmRemoveRole'))">{{ t('common.remove') }}</button></td></tr></tbody>
    </table></div>
  </section>
  <CustomRolesPanel v-if="permits('organization_manage')" @changed="defined = $event" />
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
        <tr v-for="i in invitations" :key="i.id"><td>{{ t(`role.${i.role}`) }}</td><td>{{ i.project ?? t('common.allProjects') }}</td><td>{{ i.created_by }}</td><td>{{ time(i.expires_at) }}</td><td class="actions"><button v-if="permits('members_manage', i.project ?? undefined) && can(i.role, i.project ?? undefined)" class="quiet" @click="remove(`/invitations/${i.id}`, t('invitation.confirmRevoke'))">{{ t('common.revoke') }}</button></td></tr>
        <tr v-if="!invitations.length"><td colspan="5" class="muted">{{ t('invitation.empty') }}</td></tr>
      </tbody>
    </table></div>
  </section>
  <TokensPanel />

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
      <label class="field">{{ t('common.role') }}<select v-model="binding.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option><option v-for="r in defined" :key="r.name" :value="`c:${r.name}`">{{ r.name }}</option></select></label>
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
      <label v-if="mail" class="field">{{ t('invitation.email') }}<input v-model="invitation.email" type="email" autocomplete="off" /></label>
      <label v-if="invitation.email" class="field">{{ t('common.language') }}<select v-model="invitation.language"><option value="">{{ languages[current] }}</option><option v-for="(name, code) in languages" :key="code" :value="code">{{ name }}</option></select></label>
      <p v-if="invitation.email" class="hint">{{ t('invitation.emailHint') }}</p>
      <div class="row"><button class="primary">{{ t('invitation.create') }}</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="invitationLink" :title="t('invitation.link')" :secret="invitationLink" @close="invitationLink = ''"><p class="hint">{{ t('invitation.linkHint') }}</p></SecretDialog>
</template>
