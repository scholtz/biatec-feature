<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue';
import { get, request } from '../api';
import type { Binding, Role, Token, User } from '../api';
import { time } from '../format';
import { attempt, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import SecretDialog from '../components/SecretDialog.vue';

const users = ref<User[]>([]);
const bindings = ref<Binding[]>([]);
const tokens = ref<Token[]>([]);
const dialog = ref<'user' | 'binding' | 'token' | null>(null);
const secret = ref('');
const roles: { value: Role; label: string }[] = [
  { value: 'viewer', label: 'Viewer: read' },
  { value: 'editor', label: 'Editor: change flags' },
  { value: 'approver', label: 'Approver: change, approve, emergency off' },
  { value: 'admin', label: 'Admin: everything' },
];
const user = reactive({ username: '', display_name: '', password: '' });
const scope = { role: 'editor' as Role, project: null as string | null, environment: null as string | null };
const binding = reactive({ kind: 'group', group_name: '', user_id: '', ...scope });
const token = reactive({ name: '', expires_in_days: 90 as number | null, ...scope });

async function load() {
  [users.value, bindings.value, tokens.value] = await Promise.all([get<User[]>('/users'), get<Binding[]>('/role-bindings'), get<Token[]>('/tokens')]);
}
onMounted(() => attempt(load));

async function run(action: () => Promise<unknown>, message: string) {
  if (await attempt(action, message)) dialog.value = null;
  await attempt(load);
}
const createUser = () => run(() => request('POST', '/users', user), 'User created. Give them a role next.');
function createBinding() {
  const { kind, group_name, user_id, ...rest } = binding;
  return run(() => request('POST', '/role-bindings', { ...rest, ...(kind === 'group' ? { group_name } : { user_id }) }), 'Role assigned');
}
const createToken = () =>
  run(async () => {
    const body = { ...token, expires_in_days: token.expires_in_days || null };
    secret.value = (await request<{ token: string }>('POST', '/tokens', body)).token;
  }, 'Token created');
const toggle = (u: User) => run(() => request('PATCH', `/users/${u.id}`, { disabled: !u.disabled }), u.disabled ? 'User enabled' : 'User disabled');
function remove(path: string, text: string) {
  if (confirm(text)) void run(() => request('DELETE', path), 'Removed');
}
const where = (x: { project: string | null; environment: string | null }) => `${x.project ?? 'all projects'} / ${x.environment ?? 'all environments'}`;
</script>

<template>
  <h1>Access</h1>
  <section class="panel">
    <div class="pad spread"><div><h2>Roles</h2><p class="hint">Assign roles to directory groups, so that access follows your Active Directory.</p></div><button class="primary" @click="dialog = 'binding'">Assign role</button></div>
    <div class="scroll"><table>
      <thead><tr><th>Who</th><th>Role</th><th>Where</th><th /></tr></thead>
      <tbody><tr v-for="b in bindings" :key="b.id"><td><span v-if="b.group_name" class="tag">group</span> {{ b.group_name ?? b.username }}</td><td>{{ b.role }}</td><td>{{ where(b) }}</td><td class="actions"><button class="quiet" @click="remove(`/role-bindings/${b.id}`, 'Remove this role?')">Remove</button></td></tr></tbody>
    </table></div>
  </section>
  <section class="panel">
    <div class="pad spread"><div><h2>Users</h2><p class="hint">People from your directory appear after their first sign-in.</p></div><button @click="dialog = 'user'">New local user</button></div>
    <div class="scroll"><table>
      <thead><tr><th>User</th><th>Source</th><th>Groups</th><th>Last sign-in</th><th /></tr></thead>
      <tbody><tr v-for="u in users" :key="u.id"><td>{{ u.display_name || u.username }}<div class="hint">{{ u.username }}</div></td><td>{{ { local: 'Local', ldap: 'Active Directory', oidc: 'Single sign-on' }[u.provider] }}</td><td>{{ u.groups.join(', ') || '–' }}</td><td>{{ time(u.last_login_at) }}</td><td class="actions"><span v-if="u.disabled" class="tag bad">disabled</span> <button class="quiet" :disabled="state.me?.id === `user:${u.id}`" @click="toggle(u)">{{ u.disabled ? 'Enable' : 'Disable' }}</button></td></tr></tbody>
    </table></div>
  </section>
  <section class="panel">
    <div class="pad spread"><div><h2>API tokens</h2><p class="hint">For pipelines and scripts.</p></div><button @click="dialog = 'token'">New token</button></div>
    <div class="scroll"><table>
      <thead><tr><th>Name</th><th>Token</th><th>Role</th><th>Where</th><th>Expires</th><th /></tr></thead>
      <tbody>
        <tr v-for="t in tokens" :key="t.id"><td>{{ t.name }}<div class="hint">{{ t.created_by }}</div></td><td class="mono">{{ t.hint }}</td><td>{{ t.role }}</td><td>{{ where(t) }}</td><td>{{ t.expires_at ? time(t.expires_at) : 'never' }}</td><td class="actions"><button class="quiet" @click="remove(`/tokens/${t.id}`, `Revoke ${t.name}?`)">Revoke</button></td></tr>
        <tr v-if="!tokens.length"><td colspan="6" class="muted">No tokens.</td></tr>
      </tbody>
    </table></div>
  </section>

  <ModalDialog v-if="dialog === 'user'" title="New local user" @close="dialog = null">
    <form class="stack" @submit.prevent="createUser">
      <label class="field">User name<input v-model="user.username" required autofocus autocomplete="off" /></label>
      <label class="field">Full name<input v-model="user.display_name" /></label>
      <label class="field">Password<input v-model="user.password" type="password" minlength="12" required autocomplete="new-password" /><small>At least 12 characters.</small></label>
      <div class="row"><button class="primary">Create user</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="dialog === 'binding'" title="Assign role" @close="dialog = null">
    <form class="stack" @submit.prevent="createBinding">
      <div class="row"><label class="check"><input v-model="binding.kind" type="radio" value="group" /> Directory group</label><label class="check"><input v-model="binding.kind" type="radio" value="user" /> User</label></div>
      <label v-if="binding.kind === 'group'" class="field">Group name<input v-model="binding.group_name" required /><small>The sAMAccountName, or the value that your identity provider sends.</small></label>
      <label v-else class="field">User<select v-model="binding.user_id" required><option v-for="u in users" :key="u.id" :value="u.id">{{ u.username }} ({{ u.provider }})</option></select></label>
      <label class="field">Role<select v-model="binding.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option></select></label>
      <div class="grid-2">
        <label class="field">Project<select v-model="binding.project"><option :value="null">All projects</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
        <label class="field">Environment<select v-model="binding.environment"><option :value="null">All environments</option><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      </div>
      <div class="row"><button class="primary">Assign role</button></div>
    </form>
  </ModalDialog>
  <ModalDialog v-if="dialog === 'token'" title="New API token" @close="dialog = null">
    <form class="stack" @submit.prevent="createToken">
      <label class="field">Name<input v-model="token.name" required autofocus /></label>
      <label class="field">Role<select v-model="token.role"><option v-for="r in roles" :key="r.value" :value="r.value">{{ r.label }}</option></select></label>
      <div class="grid-2">
        <label class="field">Project<select v-model="token.project"><option :value="null">All projects</option><option v-for="p in state.projects" :key="p.key" :value="p.key">{{ p.name }}</option></select></label>
        <label class="field">Environment<select v-model="token.environment"><option :value="null">All environments</option><option v-for="e in state.environments" :key="e.key" :value="e.key">{{ e.name }}</option></select></label>
      </div>
      <label class="field">Days until it expires<input v-model.number="token.expires_in_days" type="number" min="1" max="3650" /><small>Leave empty for a token that does not expire.</small></label>
      <div class="row"><button class="primary">Create token</button></div>
    </form>
  </ModalDialog>
  <SecretDialog v-if="secret" title="API token" :secret="secret" @close="secret = ''" />
</template>
