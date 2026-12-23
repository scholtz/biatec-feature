<script setup lang="ts">
import { ref } from 'vue';
import { notify } from '../state';
import ModalDialog from './ModalDialog.vue';

const props = defineProps<{ secret: string; title: string }>();
defineEmits<{ close: [] }>();
const input = ref<HTMLInputElement>();

async function copy() {
  try {
    await navigator.clipboard.writeText(props.secret);
    notify('Copied');
  } catch {
    // The clipboard needs HTTPS. Selecting the text always works.
    input.value?.select();
  }
}
</script>

<template>
  <ModalDialog :title="title" @close="$emit('close')">
    <p class="note warn">Copy it now. Only a hash is stored, so it cannot be shown again.</p>
    <div class="line">
      <input ref="input" class="mono" readonly :value="secret" aria-label="Secret" @focus="input?.select()" />
      <button class="primary" @click="copy">Copy</button>
    </div>
    <slot />
  </ModalDialog>
</template>

<style scoped>
.line { display: flex; gap: 8px; }
</style>
