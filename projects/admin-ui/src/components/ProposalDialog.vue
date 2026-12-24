<script setup lang="ts">
import { ref, watch } from 'vue';
import { attempt, proposal, propose } from '../state';
import ModalDialog from './ModalDialog.vue';
import { t } from '../i18n';

const title = ref('');
const busy = ref(false);
watch(proposal, (p) => (title.value = p?.title ?? ''));

function close(ok: boolean) {
  proposal.value?.done(ok);
  proposal.value = null;
}

async function send() {
  const p = proposal.value!;
  busy.value = true;
  const ok = await attempt(() => propose(p.project, title.value, p.changes), t('requests.created'));
  busy.value = false;
  if (ok) close(true);
}
</script>

<template>
  <ModalDialog v-if="proposal" :title="t('proposal.title')" @close="close(false)">
    <p>{{ t('proposal.explanation') }}</p>
    <form class="stack" @submit.prevent="send">
      <label class="field">{{ t('proposal.question') }}
        <input v-model="title" required maxlength="200" autofocus />
      </label>
      <div class="row">
        <button class="primary" :disabled="busy">{{ t('proposal.create') }}</button>
        <button type="button" @click="close(false)">{{ t('common.discard') }}</button>
      </div>
    </form>
  </ModalDialog>
</template>
