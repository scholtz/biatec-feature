<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue';
import { get, permissions, request } from '../api';
import type { CustomRole, Permission } from '../api';
import { attempt, notify, permits } from '../state';
import ModalDialog from './ModalDialog.vue';
import { t } from '../i18n';

const emit = defineEmits<{ changed: [roles: CustomRole[]] }>();
const roles = ref<CustomRole[]>([]);
const dialog = ref(false);
/** The name of the role that is changed, empty for a new one. */
const editing = ref('');
const saving = ref(false);
/** Counts the openings, so that a save closes only the dialog that it came from. */
let opening = 0;
/** The role as it was opened: the server refuses when it is no longer like this. */
let opened: Pick<CustomRole, 'description' | 'permissions'> | undefined;
const form = reactive({ name: '', description: '', permissions: [] as Permission[] });
/** The server refuses more than the person has, so only those are offered. */
const mine = computed(() => permissions.filter((p) => permits(p)));
// Approving goes with proposing, as for the built-in approver.
watch(() => [...form.permissions], (list) => {
  if (list.includes('changes_approve') && !list.includes('flags_write') && mine.value.includes('flags_write')) form.permissions.push('flags_write');
});
/** A role that has permissions beyond the person's own cannot be changed by them. */
const beyond = (role: CustomRole) => role.permissions.some((p) => !permits(p));

async function load() {
  roles.value = await get<CustomRole[]>('/custom-roles');
  emit('changed', roles.value);
}
onMounted(() => attempt(load));

function open(role?: CustomRole) {
  opening += 1;
  opened = role && { description: role.description, permissions: [...role.permissions] };
  editing.value = role?.name ?? '';
  Object.assign(form, { name: role?.name ?? '', description: role?.description ?? '', permissions: [...(role?.permissions ?? [])] });
  dialog.value = true;
}
async function save() {
  saving.value = true;
  const own = opening;
  const { name, ...body } = form;
  const expected = editing.value ? { replaces: opened } : { new: true };
  const saved = await attempt(() => request('PUT', `/custom-roles/${name}`, { ...body, ...expected }), t('roles.saved'));
  // Opened again before the list is read again, it shows what was saved.
  const row = saved && roles.value.find((r) => r.name === name);
  // As the server stores them: trimmed, and in its order.
  if (row) Object.assign(row, { description: body.description.trim(), permissions: permissions.filter((p) => body.permissions.includes(p)) });
  if (saved && own === opening) dialog.value = false;
  await attempt(load);
  saving.value = false;
  if (!saved && own === opening && dialog.value && editing.value) showNewer(name);
}
/** After a refusal because somebody else was quicker: what is there now, to change that. */
function showNewer(name: string) {
  const now = roles.value.find((r) => r.name === name);
  if (!now) dialog.value = false;
  else if (beyond(now)) {
    // It was given permissions that the person does not have, so they cannot change it.
    dialog.value = false;
    notify(t('roles.beyond'), true);
  }
  else if (now.description !== opened?.description || String(now.permissions) !== String(opened?.permissions)) open(now);
}
async function remove(role: CustomRole) {
  if (!confirm(t('roles.confirmDelete'))) return;
  await attempt(() => request('DELETE', `/custom-roles/${role.name}`), t('common.removed'));
  await attempt(load);
}
</script>

<template>
  <section class="panel">
    <div class="pad spread"><div><h2>{{ t('roles.title') }}</h2><p class="hint">{{ t('roles.hint') }}</p></div><button @click="open()">{{ t('roles.new') }}</button></div>
    <div class="scroll"><table>
      <thead><tr><th>{{ t('roles.name') }}</th><th>{{ t('roles.permissions') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="r in roles" :key="r.name"><td>{{ r.name }}<div class="hint">{{ r.description }}</div></td><td>{{ r.permissions.map((p) => t(`permission.${p}`)).join(', ') }}</td><td class="actions"><button class="quiet" :disabled="beyond(r)" :title="beyond(r) ? t('roles.beyond') : ''" @click="open(r)">{{ t('roles.edit') }}</button> <button class="quiet" :disabled="beyond(r)" :title="beyond(r) ? t('roles.beyond') : ''" @click="remove(r)">{{ t('common.remove') }}</button></td></tr>
        <tr v-if="!roles.length"><td colspan="3" class="muted">{{ t('roles.empty') }}</td></tr>
      </tbody>
    </table></div>
  </section>
  <ModalDialog v-if="dialog" :title="editing ? t('roles.edit') : t('roles.new')" @close="dialog = false">
    <form class="stack" @submit.prevent="save">
      <fieldset class="passive" :disabled="saving">
      <label class="field">{{ t('roles.name') }}<input v-model="form.name" required :disabled="!!editing" maxlength="18" pattern="[a-z][a-z0-9\-]*" autocomplete="off" /><small>{{ t('roles.nameHint') }}</small></label>
      <label class="field">{{ t('roles.description') }}<input v-model="form.description" maxlength="300" autocomplete="off" /></label>
      <fieldset class="field"><legend>{{ t('roles.permissions') }}</legend>
        <label v-for="p in mine" :key="p" class="check"><input v-model="form.permissions" type="checkbox" :value="p" /> {{ t(`permission.${p}`) }}</label>
        <small>{{ t('roles.permissionsHint') }}</small>
      </fieldset>
      <div class="row"><button class="primary" :disabled="saving || !form.permissions.length">{{ t('roles.save') }}</button></div>
      </fieldset>
    </form>
  </ModalDialog>
</template>
