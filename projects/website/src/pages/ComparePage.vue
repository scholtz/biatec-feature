<script setup lang="ts">
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { planned, text } from '../status';
import { RichText } from '../text';

const { t } = useSite();
const rows = ['projects', 'environments', 'sso', 'requests', 'edge'];
const others = ['launchdarkly', 'growthbook', 'flagd'];
const cell = (id: string, part: string) => t(`compare.${id}.${part}` as TextKey);
</script>

<template>
  <div class="wrap page">
    <h1>{{ t('compare.heading') }}</h1>
    <p class="lead">{{ t('compare.lead') }}</p>
    <div class="scroll">
      <table>
        <thead><tr><th /><th>Biatec Feature</th><th>Unleash Open Source</th></tr></thead>
        <tbody><tr v-for="id in rows" :key="id"><th>{{ cell(id, 'name') }}</th><td>{{ cell(id, 'biatec') }}</td><td>{{ cell(id, 'unleash') }}</td></tr></tbody>
      </table>
    </div>
    <p class="source"><RichText :text="t('compare.sources')" /></p>

    <h2>{{ t('compare.others') }}</h2>
    <dl><div v-for="id in others" :key="id"><dt>{{ cell(id, 'title') }}</dt><dd>{{ cell(id, 'text') }}</dd></div></dl>

    <h2>{{ t('compare.missing') }}</h2>
    <p>{{ t('compare.missingText') }}</p>
    <ul><li v-for="row in planned" :key="row.id">{{ t(text(row, 'name')) }}</li></ul>
    <p><RichText :text="t('compare.status')" /></p>
  </div>
</template>

<style scoped>
.page { padding-block: 56px 88px; display: grid; gap: 20px; }
.page > * { min-width: 0; }
h1 { font-size: clamp(2.1rem, 4.5vw, 3rem); }
h2 { font-size: 1.6rem; margin-top: 36px; }
table { min-width: 580px; margin-top: 12px; }
thead th { border-bottom: 2px solid var(--ink); }
tbody th { font-weight: 500; color: var(--muted); }
td:nth-child(2) { font-weight: 600; }
.source { font-size: 0.92rem; color: var(--muted); }
dl { margin: 0; display: grid; gap: 16px; max-width: 70ch; }
dt { font-weight: 650; }
dd { margin: 0; color: var(--muted); }
ul { margin: 0; padding-inline-start: 1.2em; }
</style>
