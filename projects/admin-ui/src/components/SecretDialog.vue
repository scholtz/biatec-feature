<script setup lang="ts">
import { ref } from 'vue';
import { notify } from '../state';
import ModalDialog from './ModalDialog.vue';
import { t } from '../i18n';

const props = defineProps<{
  secret: string;
  title: string;
  /** Why it has to be copied now. By default because only a hash is stored. */
  once?: string;
}>();
defineEmits<{ close: [] }>();
const input = ref<HTMLInputElement>();

async function copy() {
  try {
    await navigator.clipboard.writeText(props.secret);
    notify(t('secret.copied'));
  } catch {
    // The clipboard needs HTTPS. Selecting the text always works.
    input.value?.select();
  }
}
</script>

<template>
  <ModalDialog :title="title" @close="$emit('close')">
    <p class="note warn">{{ once ?? t('secret.once') }}</p>
    <div class="line">
      <input ref="input" class="mono" readonly :value="secret" :aria-label="t('secret.label')" @focus="input?.select()" />
      <button class="primary" @click="copy">{{ t('secret.copy') }}</button>
    </div>
    <slot />
  </ModalDialog>
</template>

<style scoped>
.line { display: flex; gap: 8px; }
</style>
