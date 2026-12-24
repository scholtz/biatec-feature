<script setup lang="ts">
import { ref, watch } from 'vue';
import { request } from '../api';
import { parseJson, t } from '../i18n';

const props = defineProps<{ project: string; flag: string; environment: string; dirty: boolean }>();
const context = ref('{\n  "targetingKey": "user-1",\n  "email": "eva@example.com"\n}');
const result = ref<{ value: unknown; variant: string | null; reason: string } | null>(null);
const error = ref('');
watch(() => props.environment, () => (result.value = null));

async function run() {
  error.value = '';
  result.value = null;
  try {
    result.value = await request('POST', `/projects/${props.project}/evaluate`, {
      environment: props.environment,
      flag: props.flag,
      context: parseJson(context.value),
    });
  } catch (e) {
    error.value = (e as Error).message;
  }
}
</script>

<template>
  <section class="panel pad stack">
    <h2>{{ t('trial.title') }}</h2>
    <label class="field">{{ t('trial.context') }}<textarea v-model="context" class="mono" rows="5" spellcheck="false" /></label>
    <div class="row"><button type="button" @click="run">{{ t('trial.evaluate') }}</button><span v-if="dirty" class="hint">{{ t('trial.published') }}</span></div>
    <p v-if="error" class="note bad">{{ error }}</p>
    <dl v-if="result" role="status">
      <dt>{{ t('common.value') }}</dt><dd class="mono">{{ result.variant === null ? t('common.applicationDefault') : JSON.stringify(result.value) }}</dd>
      <dt>{{ t('common.variant') }}</dt><dd class="mono">{{ result.variant ?? '–' }}</dd>
      <dt>{{ t('trial.reason') }}</dt><dd class="mono">{{ result.reason }}</dd>
    </dl>
  </section>
</template>

<style scoped>
dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 4px 14px; margin: 0; }
dt { color: var(--muted); }
dd { margin: 0; overflow-wrap: anywhere; }
</style>
