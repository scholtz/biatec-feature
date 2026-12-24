<script setup lang="ts">
import { flags } from '../flags';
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
  <span class="language"><img :src="flags[language]" alt="" width="24" height="18" /><select :value="language" :aria-label="t('common.language')" @change="choose">
    <option v-for="(name, code) in languages" :key="code" :value="code" :lang="code"><img :src="flags[code]" alt="" width="24" height="18" />{{ name }}</option>
  </select></span>
</template>

<style scoped>
.language { position: relative; display: block; width: 100%; }
img { border-radius: 3px; box-shadow: 0 0 0 1px #80808050; }
.language > img { position: absolute; inset-inline-start: 10px; top: calc(50% - 9px); pointer-events: none; }
select { display: block; padding-inline-start: 43px; margin: 0; }
/* Browsers that can style the list show the flags in it too, the others only the names. */
@supports (appearance: base-select) {
  select, select::picker(select) { appearance: base-select; }
  select { display: flex; align-items: center; justify-content: space-between; }
  select::picker(select) { border: 1px solid var(--line); border-radius: 10px; padding: 6px; background: var(--surface); color: var(--ink); box-shadow: 0 10px 30px #0005; }
  .language select option { display: flex; align-items: center; gap: 10px; padding: 7px 10px; border-radius: 6px; background: none; color: inherit; }
  .language select option:is(:hover, :focus-visible) { background: var(--sunken); }
  option::checkmark { order: 1; margin-inline-start: auto; }
}
</style>
