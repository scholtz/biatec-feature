<script setup lang="ts">
import { ref } from 'vue';
import { ApiError, request } from '../api';
import type { Change } from '../api';
import { notify, propose } from '../state';
import ModalDialog from './ModalDialog.vue';
import { t } from '../i18n';

const props = defineProps<{ project: string; changes: Change[]; title: string }>();
const emit = defineEmits<{ close: [done: boolean] }>();
const at = ref('');
const busy = ref(false);

/** Applied by the server at that time, or after the approval where one is needed. */
async function send() {
  busy.value = true;
  try {
    const when = new Date(at.value).toISOString();
    try {
      await request('POST', `/projects/${encodeURIComponent(props.project)}/schedules`, { title: props.title, at: when, changes: props.changes });
      notify(t('schedules.scheduled'));
    } catch (error) {
      if (!(error instanceof ApiError) || error.code !== 'approval_required') throw error;
      await propose(props.project, props.title, props.changes, when);
      notify(t('schedules.scheduleProposed'));
    }
    emit('close', true);
  } catch (error) {
    notify(error instanceof Error ? error.message : String(error), true);
  }
  busy.value = false;
}
</script>

<template>
  <ModalDialog :title="t('schedules.laterTitle')" @close="emit('close', false)">
    <p>{{ t('schedules.laterExplanation') }}</p>
    <form class="stack" @submit.prevent="send">
      <label class="field">{{ t('schedules.at') }}<input v-model="at" type="datetime-local" required autofocus /></label>
      <div class="row">
        <button class="primary" :disabled="busy || !at">{{ t('schedules.schedule') }}</button>
        <button type="button" @click="emit('close', false)">{{ t('common.discard') }}</button>
      </div>
    </form>
  </ModalDialog>
</template>
