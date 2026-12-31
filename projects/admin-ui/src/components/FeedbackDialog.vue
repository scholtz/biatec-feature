<script setup lang="ts">
import { ref } from 'vue';
import { useRoute } from 'vue-router';
import { request } from '../api';
import { attempt } from '../state';
import ModalDialog from './ModalDialog.vue';
import { t } from '../i18n';

const emit = defineEmits<{ close: [] }>();
const route = useRoute();
const message = ref('');
const busy = ref(false);
async function send() {
  if (busy.value) return;
  busy.value = true;
  const sent = await attempt(() => request('POST', '/feedback', { message: message.value, page: route.path }), t('feedback.thanks'));
  busy.value = false;
  if (sent) emit('close');
}
</script>

<template>
  <ModalDialog :title="t('feedback.title')" @close="emit('close')">
    <form class="stack" @submit.prevent="send">
      <label>{{ t('feedback.message') }}<textarea v-model="message" rows="6" maxlength="2000" required /></label>
      <p class="hint">{{ t('feedback.hint') }}</p>
      <div><button type="submit" :disabled="busy">{{ t('feedback.send') }}</button></div>
    </form>
  </ModalDialog>
</template>
