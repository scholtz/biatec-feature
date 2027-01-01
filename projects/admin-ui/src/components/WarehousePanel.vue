<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue';
import { request } from '../api';
import { attempt } from '../state';
import { day, t } from '../i18n';
import type { Stored, Warehouse } from '../warehouses';

const props = defineProps<{ warehouse: Warehouse; stored?: Stored; reload: () => Promise<unknown> }>();

const form = reactive<Record<string, string>>({});
const reset = () => {
  for (const field of props.warehouse.fields) {
    form[field.name] = field.secret ? '' : (props.stored?.settings?.[field.name] ?? field.initial ?? '');
  }
};
// Only when what is stored changes, so that saving the other warehouse keeps what is typed.
watch(() => JSON.stringify(props.stored?.settings ?? null), reset, { immediate: true });
const busy = ref(false);
/** The test is of what is saved, so it waits until the form is that. */
const changed = computed(() =>
  props.warehouse.fields.some((f) => form[f.name] !== (f.secret ? '' : props.stored?.settings?.[f.name])),
);
const path = `/warehouses/${props.warehouse.kind}`;

async function run(action: () => Promise<unknown>, message: string) {
  if (busy.value) return;
  busy.value = true;
  await attempt(action, message);
  busy.value = false;
}
const save = () =>
  run(async () => {
    // A secret that is left empty stays as it is stored, and an optional field is left out.
    const body = Object.fromEntries(
      props.warehouse.fields
        .filter((f) => form[f.name] || (!f.optional && !(f.secret && props.stored)))
        .map((f) => [f.name, f.secret ? form[f.name] : form[f.name]!.trim()]),
    );
    // A field that a secret fills in (`key_project` for `project`): a value that came from the old
    // secret is left to the new one, and an emptied field goes back to it. What somebody chose stays.
    const settings = props.stored?.settings;
    const newSecret = props.warehouse.fields.some((f) => f.secret && form[f.name]);
    for (const field of props.warehouse.fields.filter((f) => f.optional)) {
      const own = settings?.[`key_${field.name}`];
      if (!own) continue;
      if (newSecret && body[field.name] === own && settings?.[field.name] === own) delete body[field.name];
      else if (!newSecret && !body[field.name]) body[field.name] = own;
    }
    await request('PUT', path, body);
    await props.reload();
    // Also when the server stored the same as before, only written another way.
    reset();
  }, t('common.saved'));
const test = () => run(async () => {
  await request('POST', `${path}/test`);
  // What failed before is no longer shown.
  await props.reload();
}, t('export.works'));
function remove() {
  if (!confirm(t('export.confirmStop'))) return;
  void run(async () => {
    await request('DELETE', path);
    await props.reload();
  }, t('common.removed'));
}
</script>

<template>
  <form class="panel pad stack" @submit.prevent="save">
    <h2>{{ warehouse.title }}</h2>
    <p class="hint">{{ t('export.tables') }} <span class="mono">biatec_exposures, biatec_events, biatec_evaluations</span></p>
    <p v-if="stored?.exported_through" role="status">{{ t('export.through', { date: day(stored.exported_through) }) }}</p>
    <p v-if="stored?.problem" class="note bad" role="status">{{ stored.problem }}</p>
    <label v-for="field in warehouse.fields" :key="field.name">
      {{ t(field.label) }}
      <textarea
        v-if="field.type === 'textarea'"
        v-model="form[field.name]"
        rows="4"
        maxlength="10000"
        spellcheck="false"
        autocomplete="off"
        :required="!stored"
        :placeholder="stored ? t('export.unchanged') : ''"
      />
      <input
        v-else
        v-model="form[field.name]"
        @change="form[field.name] = field.secret ? form[field.name]! : form[field.name]!.trim()"
        :type="field.type"
        :required="!field.optional && !(field.secret && stored)"
        :pattern="field.pattern"
        :maxlength="field.secret ? 1000 : 2000"
        :placeholder="field.secret && stored ? t('export.unchanged') : field.example"
        :autocomplete="field.secret ? 'new-password' : 'off'"
      />
    </label>
    <div class="spread">
      <button type="submit" :disabled="busy">{{ t('common.save') }}</button>
      <span v-if="stored">
        <button type="button" :disabled="busy || changed" @click="test">{{ t('export.test') }}</button>
        <button type="button" class="quiet" :disabled="busy" @click="remove">{{ t('export.stop') }}</button>
      </span>
    </div>
  </form>
</template>
