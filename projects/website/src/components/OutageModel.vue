<script setup lang="ts">
import { computed, reactive } from 'vue';
import { useSite } from '../i18n';

const { t } = useSite();

const running = reactive({ database: true, control: true, edge1: true, edge2: true });
const management = computed(() => running.database && running.control);
const edges = computed(() => Number(running.edge1) + Number(running.edge2));
const status = computed(() => {
  if (!edges.value) return t('outage.noEdge');
  if (!management.value) return t('outage.noManagement');
  if (edges.value === 1) return t('outage.oneEdge');
  return t('outage.running');
});
const parts = [
  { key: 'control', label: t('outage.controlPlane'), note: t('outage.controlPlaneNote') },
  { key: 'database', label: 'PostgreSQL', note: t('outage.databaseNote') },
] as const;
const replicas = [
  { key: 'edge1', label: t('outage.edge1'), note: t('outage.edgeNote') },
  { key: 'edge2', label: t('outage.edge2'), note: t('outage.edgeNote') },
] as const;
</script>

<template>
  <div class="model">
    <section>
      <h3>{{ t('outage.management') }}</h3>
      <label v-for="p in parts" :key="p.key" :class="{ down: !running[p.key] }">
        <input v-model="running[p.key]" type="checkbox" role="switch" /><span><b>{{ p.label }}</b><small>{{ running[p.key] ? p.note : t('outage.down') }}</small></span>
      </label>
    </section>
    <div class="link" :class="{ cut: !management }" aria-hidden="true"><span>{{ management ? t('outage.changes') : t('outage.cut') }}</span></div>
    <section>
      <h3>{{ t('outage.production') }}</h3>
      <label v-for="p in replicas" :key="p.key" :class="{ down: !running[p.key] }">
        <input v-model="running[p.key]" type="checkbox" role="switch" /><span><b>{{ p.label }}</b><small>{{ running[p.key] ? p.note : t('outage.down') }}</small></span>
      </label>
    </section>
    <div class="link" :class="{ cut: !edges }" aria-hidden="true"><span>{{ edges ? t('outage.values') : t('outage.cut') }}</span></div>
    <section class="application">
      <h3>{{ t('outage.application') }}</h3>
      <div class="screen"><code>new-checkout</code><strong :class="{ fallback: !edges }">{{ edges ? t('outage.on') : t('outage.default') }}</strong></div>
    </section>
    <p role="status">{{ status }}</p>
  </div>
</template>

<style scoped>
.model { display: grid; grid-template-columns: 1fr 92px 1fr 92px 1fr; gap: 0; align-items: center; border: 1px solid var(--deep-line); border-radius: 14px; padding: 26px; background: #222e09; }
section { display: grid; gap: 10px; align-self: stretch; align-content: start; }
h3 { font-size: 0.95rem; font-weight: 500; color: #b9c69c; letter-spacing: 0; }
label { display: flex; gap: 14px; align-items: center; padding: 13px 15px; border: 1px solid var(--deep-line); border-radius: 9px; background: var(--deep); cursor: pointer; }
label:hover { border-color: #6d8040; }
label.down { border-style: dashed; color: #a9b68c; background: none; }
b { display: block; font-weight: 600; line-height: 1.3; }
small { color: #b9c69c; }
.down small { color: var(--amber); }
input { appearance: none; flex: none; width: 42px; height: 24px; margin: 0; border-radius: 12px; background: none; border: 1.5px solid #93a273; position: relative; cursor: pointer; }
input::after { content: ''; position: absolute; width: 14px; height: 14px; top: 3.5px; inset-inline-start: 4px; border-radius: 50%; background: #93a273; transition: transform 0.15s; }
input:checked { background: var(--tint); border-color: var(--tint); }
input:checked::after { transform: translateX(17px); background: var(--deep); }
[dir='rtl'] input:checked::after { transform: translateX(-17px); }
.link { text-align: center; font-size: 0.8rem; color: #b9c69c; position: relative; padding-top: 26px; }
.link::before { content: ''; position: absolute; left: 10px; right: 10px; top: 18px; border-top: 2px solid var(--tint); }
.link.cut::before { border-top: 2px dashed var(--amber); }
.link.cut { color: var(--amber); }
.screen { flex: 1; border: 1px solid var(--deep-line); border-radius: 9px; padding: 18px; display: grid; gap: 4px; align-content: center; min-height: 128px; }
.screen code { color: #b9c69c; }
strong { font-size: 2.5rem; line-height: 1.1; color: var(--tint); font-weight: 650; }
strong.fallback { color: var(--amber); }
p { grid-column: 1 / -1; margin-top: 22px; min-height: 3.2em; color: #e4ecd3; max-width: 68ch; }
@media (max-width: 860px) {
  .model { grid-template-columns: minmax(0, 1fr); padding: 18px; }
  .link { padding-block: 8px; padding-inline: 34px 0; text-align: start; }
  .link::before { inset-inline: 20px auto; top: 0; bottom: 0; border-top: 0 !important; border-inline-start: 2px solid var(--tint); }
  .link.cut::before { border-inline-start: 2px dashed var(--amber); }
  .screen { min-height: 0; }
}
@media (prefers-reduced-motion: reduce) { input::after { transition: none; } }
</style>
