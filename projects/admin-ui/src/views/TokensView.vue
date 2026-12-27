<script setup lang="ts">
import TokensPanel from '../components/TokensPanel.vue';
import { t } from '../i18n';
</script>

<template>
  <h1>{{ t('access.tokens') }}</h1>
  <p class="hint">{{ t('access.ownTokensHint') }}</p>
  <TokensPanel />
</template>
