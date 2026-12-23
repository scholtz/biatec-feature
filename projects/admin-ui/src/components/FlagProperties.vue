<script setup lang="ts">
import { computed, reactive } from 'vue';
import { flagPath, request } from '../api';
import type { Flag } from '../api';
import { attempt, can, submit } from '../state';

const props = defineProps<{ project: string; flag: Flag }>();
const emit = defineEmits<{ changed: []; deleted: [] }>();
const editable = computed(() => can('editor', props.project) && !props.flag.archived);
const form = reactive({
  kind: props.flag.kind,
  description: props.flag.description,
  owner: props.flag.owner,
  tags: props.flag.tags.join(', '),
  client_visible: props.flag.client_visible,
});
const original = JSON.stringify(props.flag.variants, null, 2);
const variants = reactive({ text: original });

async function send(update: Record<string, unknown>, title: string) {
  await submit(props.project, { kind: 'flag', flag: props.flag.key, update, version: props.flag.version }, title);
  emit('changed');
}
function save() {
  const update: Record<string, unknown> = {
    ...form,
    tags: form.tags.split(',').map((t) => t.trim()).filter(Boolean),
  };
  void attempt(async () => {
    if (variants.text !== original) update.variants = JSON.parse(variants.text);
    await send(update, `Change variants or settings of ${props.flag.key}`);
  });
}
async function remove() {
  if (!confirm(`Delete ${props.flag.key} and its configuration for good?`)) return;
  if (await attempt(() => request('DELETE', flagPath(props.project, props.flag.key)), 'Flag deleted')) emit('deleted');
}
</script>

<template>
  <form class="panel pad stack" @submit.prevent="save">
    <label class="field">Variants
      <textarea v-model="variants.text" class="mono" :rows="Math.min(18, original.split('\n').length + 2)" spellcheck="false" :disabled="!editable" />
      <small>Names and values as JSON. Values must be of type {{ flag.type }}. They apply to all environments.</small>
    </label>
    <label class="field">Description<input v-model="form.description" :disabled="!editable" /></label>
    <div class="grid-2">
      <label class="field">Purpose<select v-model="form.kind" :disabled="!editable"><option value="release">Release</option><option value="experiment">Experiment</option><option value="ops">Operations</option><option value="permission">Permission</option></select></label>
      <label class="field">Owner<input v-model="form.owner" :disabled="!editable" /></label>
      <label class="field">Tags<input v-model="form.tags" :disabled="!editable" /></label>
    </div>
    <label class="check"><input v-model="form.client_visible" type="checkbox" :disabled="!editable" /> Available in browsers and mobile apps</label>
    <div v-if="can('editor', project)" class="spread">
      <button v-if="editable" class="primary">Save</button>
      <div class="row">
        <template v-if="flag.archived">
          <button type="button" @click="send({ archived: false }, `Restore ${flag.key}`)">Restore</button>
          <button type="button" class="danger" @click="remove">Delete</button>
        </template>
        <button v-else type="button" class="danger" @click="send({ archived: true }, `Archive ${flag.key}`)">Archive</button>
      </div>
    </div>
    <p class="hint">Applications use their own default for archived flags. Remove the flag from the code first.</p>
  </form>
</template>
