<script setup lang="ts">
import { ref, watch } from 'vue';
import { attempt, proposal, propose } from '../state';
import ModalDialog from './ModalDialog.vue';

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
  const ok = await attempt(() => propose(p.project, title.value, p.changes), 'Change request created');
  busy.value = false;
  if (ok) close(true);
}
</script>

<template>
  <ModalDialog v-if="proposal" title="Approval required" @close="close(false)">
    <p>This change affects a protected environment. A second person with the approver role has to confirm it before it is published.</p>
    <form class="stack" @submit.prevent="send">
      <label class="field">What does this change do?
        <input v-model="title" required maxlength="200" autofocus />
      </label>
      <div class="row">
        <button class="primary" :disabled="busy">Create change request</button>
        <button type="button" @click="close(false)">Discard</button>
      </div>
    </form>
  </ModalDialog>
</template>
