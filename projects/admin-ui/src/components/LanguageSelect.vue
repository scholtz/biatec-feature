<script setup lang="ts">
import { chooseLanguage, language, languages, t } from '../i18n';
import type { Language } from '../i18n';
import { attempt } from '../state';

async function choose(event: Event) {
  const select = event.target as HTMLSelectElement;
  // Without its file the language does not change, and Vue would leave the select as it is.
  if (!(await attempt(() => chooseLanguage(select.value as Language)))) select.value = language.value;
}
</script>

<template>
  <select :value="language" :aria-label="t('common.language')" @change="choose">
    <option v-for="(name, code) in languages" :key="code" :value="code" :lang="code">{{ name }}</option>
  </select>
</template>
