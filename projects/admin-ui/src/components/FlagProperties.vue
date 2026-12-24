<script setup lang="ts">
import { computed, reactive } from 'vue';
import { flagPath, request } from '../api';
import type { Flag } from '../api';
import { parseTags } from '../format';
import { attempt, can, submit } from '../state';
import { parseJson, t } from '../i18n';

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
// An API of the previous version does not send metadata during an upgrade.
const originalMetadata = JSON.stringify(props.flag.metadata ?? {}, null, 2);
const metadata = reactive({ text: originalMetadata });

async function send(update: Record<string, unknown>, title: string) {
  const done = await submit(props.project, { kind: 'flag', flag: props.flag.key, update, version: props.flag.version }, title);
  if (done !== undefined) emit('changed');
}
function save() {
  // Tags from the API can have commas in them, so they are only sent after a change.
  const update: Record<string, unknown> = { ...form, tags: form.tags === props.flag.tags.join(', ') ? undefined : parseTags(form.tags, props.flag.tags) };
  void attempt(async () => {
    if (variants.text !== original) update.variants = parseJson(variants.text);
    if (metadata.text !== originalMetadata) update.metadata = parseJson(metadata.text);
    await send(update, t('proposal.changeProperties', { flag: props.flag.key }));
  });
}
async function remove() {
  if (!confirm(t('flag.confirmDelete', { flag: props.flag.key }))) return;
  if (await attempt(() => request('DELETE', flagPath(props.project, props.flag.key)), t('flag.deleted'))) emit('deleted');
}
</script>

<template>
  <form class="panel pad stack" @submit.prevent="save">
    <label class="field">{{ t('flag.variants') }}
      <textarea v-model="variants.text" class="mono" :rows="Math.min(18, original.split('\n').length + 2)" spellcheck="false" :disabled="!editable" />
      <small>{{ t('flag.variantsHint', { type: flag.type }) }}</small>
    </label>
    <label class="field">{{ t('common.description') }}<input v-model="form.description" :disabled="!editable" /></label>
    <div class="grid-2">
      <label class="field">{{ t('flag.purpose') }}<select v-model="form.kind" :disabled="!editable"><option value="release">{{ t('kind.release') }}</option><option value="experiment">{{ t('kind.experiment') }}</option><option value="ops">{{ t('kind.ops') }}</option><option value="permission">{{ t('kind.permission') }}</option></select></label>
      <label class="field">{{ t('flag.owner') }}<input v-model="form.owner" :disabled="!editable" /></label>
      <label class="field">{{ t('flag.tags') }}<input v-model="form.tags" :disabled="!editable" /></label>
    </div>
    <label class="field">{{ t('flag.metadata') }}
      <textarea v-model="metadata.text" class="mono" :rows="Math.min(12, originalMetadata.split('\n').length + 1)" spellcheck="false" :disabled="!editable" />
      <small>{{ t('flag.metadataHint') }}</small>
    </label>
    <label class="check"><input v-model="form.client_visible" type="checkbox" :disabled="!editable" /> {{ t('flag.clientVisible') }}</label>
    <div v-if="can('editor', project)" class="spread">
      <button v-if="editable" class="primary">{{ t('common.save') }}</button>
      <div class="row">
        <template v-if="flag.archived">
          <button type="button" @click="send({ archived: false }, t('proposal.restore', { flag: flag.key }))">{{ t('flag.restore') }}</button>
          <button type="button" class="danger" @click="remove">{{ t('common.delete') }}</button>
        </template>
        <button v-else type="button" class="danger" @click="send({ archived: true }, t('proposal.archive', { flag: flag.key }))">{{ t('flag.archive') }}</button>
      </div>
    </div>
    <p class="hint">{{ t('flag.archiveHint') }}</p>
  </form>
</template>
