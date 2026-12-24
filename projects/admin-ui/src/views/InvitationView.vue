<script setup lang="ts">
import { MailOpen } from '@lucide/vue';
import { ref } from 'vue';
import { request } from '../api';
import { t } from '../i18n';
import { attempt, keepInvitation, pendingInvitation, state } from '../state';

const busy = ref(false);

async function accept() {
  busy.value = true;
  const joined = await attempt(() => request('POST', '/invitations/accept', { invitation: pendingInvitation.value }));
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
    <p>{{ pendingInvitation ? t('invitation.question', { name: state.me?.name ?? '' }) : t('invitation.missing') }}</p>
    <div class="row">
      <button v-if="pendingInvitation" class="primary" :disabled="busy" @click="accept">{{ t('invitation.accept') }}</button>
      <button @click="leave">{{ pendingInvitation ? t('invitation.decline') : t('notFound.link') }}</button>
    </div>
  </div>
</template>
