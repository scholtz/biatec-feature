<script setup lang="ts">
import { onMounted, ref } from 'vue';

defineProps<{ title: string }>();
const emit = defineEmits<{ close: [] }>();
const dialog = ref<HTMLDialogElement>();
onMounted(() => dialog.value?.showModal());
</script>

<template>
  <dialog ref="dialog" :aria-label="title" @close="emit('close')" @cancel.prevent="emit('close')">
    <div class="spread">
      <h2>{{ title }}</h2>
      <button type="button" class="quiet" aria-label="Close" @click="emit('close')">✕</button>
    </div>
    <slot />
  </dialog>
</template>

<style scoped>
dialog { border: 1px solid var(--line); border-radius: 10px; background: var(--surface); color: inherit; padding: 22px; width: min(560px, calc(100vw - 24px)); max-height: calc(100vh - 40px); }
dialog[open] { display: grid; gap: 16px; align-content: start; }
dialog::backdrop { background: #06110dad; }
</style>
