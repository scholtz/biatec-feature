<script setup lang="ts">
import { chooseLanguage, language, languages, t } from '../i18n';
import type { Language } from '../i18n';
import { attempt } from '../state';

const choose = (event: Event) => attempt(() => chooseLanguage((event.target as HTMLSelectElement).value as Language));
</script>

<template>
  <select :value="language" :aria-label="t('common.language')" @change="choose">
    <option v-for="(name, code) in languages" :key="code" :value="code" :lang="code">{{ name }}</option>
  </select>
</template>
