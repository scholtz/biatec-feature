<script setup lang="ts">
// The initials of a person or a project, always in the same colour.
import { computed } from 'vue';

const props = defineProps<{ name: string; square?: boolean }>();
const colors = ['#41600e', '#774400', '#1f5f5b', '#5a3d7a', '#8a3324', '#2f5180'];
const initials = computed(() =>
  // "admin (local)" is one word.
  props.name.replace(/\(.*?\)/g, '').trim().split(/[\s._@-]+/).slice(0, 2).map((word) => [...word][0] ?? '').join('').toUpperCase());
const color = computed(() => colors[[...props.name].reduce((sum, c) => (sum * 31 + c.codePointAt(0)!) % 9973, 7) % colors.length]);
</script>

<template><span class="badge" :class="{ square }" :style="{ background: color }" aria-hidden="true">{{ initials }}</span></template>

<style scoped>
.badge { flex: none; display: inline-grid; place-items: center; width: 30px; height: 30px; border-radius: 50%; color: #fff; font-size: 0.75rem; font-weight: 650; line-height: 1; user-select: none; }
.square { width: 40px; height: 40px; border-radius: 10px; font-size: 0.95rem; }
</style>
