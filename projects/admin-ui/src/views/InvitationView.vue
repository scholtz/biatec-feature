<script setup lang="ts">
import { MailOpen } from '@lucide/vue';
import { ref } from 'vue';
import { request } from '../api';
import { t } from '../i18n';
import { attempt, keepInvitation, openInvitation, state } from '../state';

const invitation = openInvitation();
const busy = ref(false);

async function accept() {
  busy.value = true;
  const joined = await attempt(() => request('POST', '/invitations/accept', { invitation }));
  busy.value = false;
  if (joined) leave();
}
function leave() {
  keepInvitation('');
  // A full load shows the data of the new organization.
  location.href = '/';
}
</script>

<template>
  <div class="panel empty">
    <MailOpen />
    <h1>{{ t('invitation.join') }}</h1>
    <p>{{ invitation ? t('invitation.question', { name: state.me?.name ?? '' }) : t('invitation.missing') }}</p>
    <div class="row">
      <button v-if="invitation" class="primary" :disabled="busy" @click="accept">{{ t('invitation.accept') }}</button>
      <button @click="leave">{{ invitation ? t('invitation.decline') : t('notFound.link') }}</button>
    </div>
  </div>
</template>
