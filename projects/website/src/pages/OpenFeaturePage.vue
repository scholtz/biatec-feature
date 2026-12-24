<script setup lang="ts">
import StatusTable from '../components/StatusTable.vue';
import { useSite } from '../i18n';
import type { TextKey } from '../i18n';
import { product, standard } from '../status';
import { RichText } from '../text';

const { t } = useSite();
const topics = ['storage', 'rules', 'permissions', 'outage', 'experiments'];
const cell = (id: string, part: string) => t(`openfeature.${id}.${part}` as TextKey);
</script>

<template>
  <div class="wrap page">
    <h1>{{ t('openfeature.heading') }}</h1>
    <p class="lead"><RichText :text="t('openfeature.lead')" /></p>

    <h2 id="scope">{{ t('openfeature.scope') }}</h2>
    <p><RichText :text="t('openfeature.scopeText')" /></p>
    <div class="scroll">
      <table>
        <thead><tr><th>{{ t('openfeature.topic') }}</th><th>OpenFeature</th><th>Biatec Feature</th></tr></thead>
        <tbody><tr v-for="id in topics" :key="id"><th>{{ cell(id, 'name') }}</th><td>{{ cell(id, 'standard') }}</td><td>{{ cell(id, 'biatec') }}</td></tr></tbody>
      </table>
    </div>

    <h2 id="standard">{{ t('openfeature.table') }}</h2>
    <p><RichText :text="t('openfeature.tableText')" /></p>
    <StatusTable :groups="standard" :first="t('openfeature.part')" :notes="t('openfeature.inBiatec')" />

    <h2 id="providers">{{ t('openfeature.providers') }}</h2>
    <p><RichText :text="t('openfeature.providersText')" /></p>

    <h2 id="product">{{ t('openfeature.product') }}</h2>
    <p><RichText :text="t('openfeature.productText')" /></p>
    <StatusTable :groups="product" :first="t('openfeature.capability')" :notes="t('openfeature.details')" />
  </div>
</template>

<style scoped>
.page { padding-block: 56px 88px; display: grid; gap: 20px; }
.page > * { min-width: 0; }
h1 { font-size: clamp(2.1rem, 4.5vw, 3rem); }
h2 { font-size: 1.6rem; margin-top: 36px; scroll-margin-top: 24px; }
.page > p { max-width: 70ch; }
.page > .scroll > table { min-width: 640px; }
.page > .scroll thead th { border-bottom: 2px solid var(--ink); }
.page > .scroll tbody th { font-weight: 550; }
.page > .scroll td:nth-child(2) { color: var(--muted); }
</style>
