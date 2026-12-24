<script setup lang="ts">
import { t } from '../i18n';
</script>

<template>
  <p class="sponsor">
    {{ t('sponsor.title') }}
    <a href="https://github.com/sponsors/scholtz" target="_blank" rel="noopener noreferrer"><svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path fill="currentColor" d="M8 14.3 6.9 13.3C3.1 9.9 1 7.9 1 5.3 1 3.3 2.6 1.7 4.6 1.7c1.3 0 2.6.6 3.4 1.7.8-1.1 2.1-1.7 3.4-1.7 2 0 3.6 1.6 3.6 3.6 0 2.6-2.1 4.6-5.9 8z" /></svg> {{ t('sponsor.button') }}</a>
  </p>
</template>

<style scoped>
.sponsor { font-size: 0.85rem; display: grid; gap: 2px; }
a { display: inline-flex; align-items: center; gap: 6px; }
svg { flex: none; color: #e0567f; }
</style>
