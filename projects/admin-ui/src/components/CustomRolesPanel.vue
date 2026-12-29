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
/** A second click while the first is on its way would find the role that the first creates. */
const saving = ref(false);
/** Counts the openings, so that a save notices that its dialog was closed. */
let opening = 0;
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
  editing.value = role?.name ?? '';
  Object.assign(form, { name: role?.name ?? '', description: role?.description ?? '', permissions: [...(role?.permissions ?? [])] });
  dialog.value = true;
}
async function save() {
  if (saving.value) return;
  saving.value = true;
  try {
    await write();
  } finally {
    saving.value = false;
  }
}
async function write() {
  const own = opening;
  const left = () => !dialog.value || own !== opening;
  const { name, ...body } = form;
  // The server changes a role that exists, for everybody who has it. Somebody else may have
  // created one since the list was loaded.
  if (!editing.value) {
    if (!(await attempt(load))) return;
    if (left()) return;
    const taken = roles.value.find((r) => r.name === name);
    if (taken) return notify([t('roles.exists'), ...(beyond(taken) ? [t('roles.beyond')] : [])].join(' '), true);
  }
  if (await attempt(() => request('PUT', `/custom-roles/${name}`, body), t('roles.saved')) && !left()) dialog.value = false;
  await attempt(load);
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
