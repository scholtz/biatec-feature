<script setup lang="ts">
import { useSite } from '../i18n';

const { t, link } = useSite();
</script>

<template>
  <div class="wrap"><h1>{{ t('notFound.heading') }}</h1><p class="lead">{{ t('notFound.text') }}</p><p><a class="button" :href="link('/')">{{ t('notFound.link') }}</a></p></div>
</template>

<style scoped>
.wrap { padding-block: 90px 140px; display: grid; gap: 20px; justify-items: start; }
</style>
