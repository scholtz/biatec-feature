<script setup lang="ts">
import { Boxes } from '@lucide/vue';
import { computed, onMounted, ref } from 'vue';
import { get } from '../api';
import type { Segment } from '../api';
import { clone, describeMatcher, keyPattern, toKey } from '../format';
import { attempt, can, environmentsOf, state, submit } from '../state';
import ConditionsEditor from '../components/ConditionsEditor.vue';
import ModalDialog from '../components/ModalDialog.vue';
import { t } from '../i18n';

const props = defineProps<{ project: string }>();
// Whoever sees only some environments cannot know that a segment is unused.
const seesAll = computed(() => environmentsOf(props.project).length === state.environments.length);
const segments = ref<Segment[] | null>(null);
const editing = ref<Segment | null>(null);

const load = () => attempt(async () => (segments.value = await get<Segment[]>(`/projects/${props.project}/segments`)));
onMounted(load);

function create() {
  editing.value = { key: '', name: '', description: '', version: 0, used_by: [], rule: { match: 'all', conditions: [{ attribute: '', operator: 'one_of', values: [] }] } };
}
async function save() {
  const { key, name, description, rule, version } = editing.value!;
  const segment = { key: key || toKey(name), name, description, rule };
  const saved = await submit(props.project, { kind: 'segment', segment, version }, t('proposal.changeSegment', { segment: name }));
  if (saved) editing.value = null;
  await load();
}
async function remove(segment: Segment) {
  if (!confirm(t('segments.confirmDelete', { segment: segment.name }))) return;
  await submit(props.project, { kind: 'delete_segment', segment: segment.key }, t('proposal.deleteSegment', { segment: segment.name }));
  await load();
}
</script>

<template>
  <div class="spread">
    <div><h1>{{ t('segments.title') }}</h1><p class="muted">{{ t('segments.subtitle') }}</p></div>
    <button v-if="can('editor', project)" class="primary" @click="create">{{ t('segments.new') }}</button>
  </div>
  <div class="panel scroll">
    <table v-if="segments?.length">
      <thead><tr><th>{{ t('common.segment') }}</th><th>{{ t('common.who') }}</th><th>{{ t('segments.usedBy') }}</th><th /></tr></thead>
      <tbody>
        <tr v-for="s in segments" :key="s.key">
          <td><b>{{ s.name }}</b><div class="mono hint">{{ s.key }}</div></td>
          <td>{{ describeMatcher(s.rule) }}<p v-if="s.description" class="hint">{{ s.description }}</p></td>
          <td><RouterLink v-for="f in s.used_by" :key="f" class="mono used" :to="`/projects/${project}/flags/${encodeURIComponent(f)}`">{{ f }}</RouterLink><span v-if="!s.used_by.length" class="muted">{{ seesAll ? t('segments.unused') : '—' }}</span></td>
          <td class="actions">
            <template v-if="can('editor', project)">
              <button class="quiet" @click="editing = clone(s)">{{ t('segments.edit') }}</button>
              <button class="quiet" :disabled="s.used_by.length > 0" @click="remove(s)">{{ t('common.delete') }}</button>
            </template>
          </td>
        </tr>
      </tbody>
    </table>
    <p v-else class="empty"><Boxes v-if="segments" />{{ segments ? t('segments.empty') : t('common.loading') }}</p>
  </div>

  <ModalDialog v-if="editing" class="wide" :title="editing.version ? t('segments.editTitle', { segment: editing.name }) : t('segments.new')" @close="editing = null">
    <form class="stack" @submit.prevent="save">
      <label class="field">{{ t('common.name') }}<input v-model="editing.name" required autofocus /></label>
      <label v-if="!editing.version" class="field">{{ t('common.key') }}<input v-model="editing.key" class="mono" :placeholder="toKey(editing.name)" :required="!toKey(editing.name)" :pattern="keyPattern" /></label>
      <label class="field">{{ t('common.description') }}<input v-model="editing.description" /></label>
      <h3>{{ t('segments.if') }}</h3>
      <ConditionsEditor v-model="editing.rule" />
      <div class="row"><button class="primary">{{ t('segments.save') }}</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
.used { display: block; }
.wide { width: min(860px, calc(100vw - 24px)); }
</style>
