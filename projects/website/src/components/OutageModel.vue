<script setup lang="ts">
import { computed, reactive } from 'vue';

const running = reactive({ database: true, control: true, edge1: true, edge2: true });
const management = computed(() => running.database && running.control);
const edges = computed(() => Number(running.edge1) + Number(running.edge2));
const status = computed(() => {
  if (!edges.value) return 'No edge is left. The OpenFeature provider uses its cache, or the default value in your code.';
  if (!management.value) return 'Nobody can change flags now. Your applications do not notice: every edge has all flags, in memory and on disk.';
  if (edges.value === 1) return 'One edge is gone. The other one answers all requests.';
  return 'Everything runs. Switch something off.';
});
const parts = [
  { key: 'control', label: 'Control plane', note: 'GUI and API' },
  { key: 'database', label: 'PostgreSQL', note: 'all configuration' },
] as const;
const replicas = [
  { key: 'edge1', label: 'Edge 1', note: 'flags on disk' },
  { key: 'edge2', label: 'Edge 2', note: 'flags on disk' },
] as const;
</script>

<template>
  <div class="model">
    <section>
      <h3>Management</h3>
      <label v-for="p in parts" :key="p.key" :class="{ down: !running[p.key] }">
        <input v-model="running[p.key]" type="checkbox" role="switch" /><span><b>{{ p.label }}</b><small>{{ running[p.key] ? p.note : 'down' }}</small></span>
      </label>
    </section>
    <div class="link" :class="{ cut: !management }" aria-hidden="true"><span>{{ management ? 'changes' : 'cut off' }}</span></div>
    <section>
      <h3>Your production</h3>
      <label v-for="p in replicas" :key="p.key" :class="{ down: !running[p.key] }">
        <input v-model="running[p.key]" type="checkbox" role="switch" /><span><b>{{ p.label }}</b><small>{{ running[p.key] ? p.note : 'down' }}</small></span>
      </label>
    </section>
    <div class="link" :class="{ cut: !edges }" aria-hidden="true"><span>{{ edges ? 'flag values' : 'cut off' }}</span></div>
    <section class="application">
      <h3>Your application</h3>
      <div class="screen"><code>new-checkout</code><strong :class="{ fallback: !edges }">{{ edges ? 'on' : 'default' }}</strong></div>
    </section>
    <p role="status">{{ status }}</p>
  </div>
</template>

<style scoped>
.model { display: grid; grid-template-columns: 1fr 92px 1fr 92px 1fr; gap: 0; align-items: center; border: 1px solid var(--deep-line); border-radius: 14px; padding: 26px; background: #102822; }
section { display: grid; gap: 10px; align-self: stretch; align-content: start; }
h3 { font-size: 0.95rem; font-weight: 500; color: #9db8ad; letter-spacing: 0; }
label { display: flex; gap: 14px; align-items: center; padding: 13px 15px; border: 1px solid var(--deep-line); border-radius: 9px; background: var(--deep); cursor: pointer; }
label:hover { border-color: #4c7565; }
label.down { border-style: dashed; color: #8ba69b; background: none; }
b { display: block; font-weight: 600; line-height: 1.3; }
small { color: #9db8ad; }
.down small { color: var(--amber); }
input { appearance: none; flex: none; width: 42px; height: 24px; margin: 0; border-radius: 12px; background: none; border: 1.5px solid #7d9a91; position: relative; cursor: pointer; }
input::after { content: ''; position: absolute; width: 14px; height: 14px; top: 3.5px; left: 4px; border-radius: 50%; background: #7d9a91; transition: transform 0.15s; }
input:checked { background: var(--mint); border-color: var(--mint); }
input:checked::after { transform: translateX(17px); background: var(--deep); }
.link { text-align: center; font-size: 0.8rem; color: #9db8ad; position: relative; padding-top: 26px; }
.link::before { content: ''; position: absolute; left: 10px; right: 10px; top: 18px; border-top: 2px solid var(--mint); }
.link.cut::before { border-top: 2px dashed var(--amber); }
.link.cut { color: var(--amber); }
.screen { flex: 1; border: 1px solid var(--deep-line); border-radius: 9px; padding: 18px; display: grid; gap: 4px; align-content: center; min-height: 128px; }
.screen code { color: #9db8ad; }
strong { font-size: 2.5rem; line-height: 1.1; color: var(--mint); font-weight: 650; }
strong.fallback { color: var(--amber); }
p { grid-column: 1 / -1; margin-top: 22px; min-height: 3.2em; color: #dcebe4; max-width: 68ch; }
@media (max-width: 860px) {
  .model { grid-template-columns: minmax(0, 1fr); padding: 18px; }
  .link { padding: 8px 0 8px 34px; text-align: left; }
  .link::before { left: 20px; right: auto; top: 0; bottom: 0; border-top: 0 !important; border-left: 2px solid var(--mint); }
  .link.cut::before { border-left: 2px dashed var(--amber); }
  .screen { min-height: 0; }
}
@media (prefers-reduced-motion: reduce) { input::after { transition: none; } }
</style>
