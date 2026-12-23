<script setup lang="ts">
import { t } from '../i18n';
</script>

<template>
  <div class="panel empty"><h1>{{ t('notFound.title') }}</h1><RouterLink to="/">{{ t('notFound.link') }}</RouterLink></div>
</template>
