<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue';
import { get } from '../api';
import type { Delivery } from '../api';
import { attempt } from '../state';
import { actionLabel, isMessage, t, time } from '../i18n';

const props = defineProps<{ webhook: string }>();
/** Something was sent, which can also have turned the webhook off. */
const emit = defineEmits<{ progress: [] }>();
const messages = ref<Delivery[]>();
let seen: string | undefined;

async function load() {
  messages.value = await get<Delivery[]>(`/webhooks/${props.webhook}/deliveries`);
  const state = JSON.stringify(messages.value);
  if (seen !== undefined && seen !== state) emit('progress');
  seen = state;
}
onMounted(() => attempt(load));
const timer = setInterval(() => load().catch(() => {}), 3000);
onUnmounted(() => clearInterval(timer));

/** While a message is being sent, the server still has the time of this attempt. */
const waits = ({ next_at }: Delivery) => !!next_at && Date.parse(next_at) > Date.now();
/** Why the last attempt failed. */
function reason({ status, problem }: Delivery) {
  if (status) return `HTTP ${status}`;
  const key = `webhooks.problem.${problem}`;
  return isMessage(key) ? t(key) : problem;
}
</script>

<template>
  <p class="hint">{{ t('webhooks.messagesHint') }}</p>
  <table v-if="messages?.length">
    <thead><tr><th>{{ t('common.time') }}</th><th>{{ t('audit.what') }}</th><th>{{ t('webhooks.result') }}</th></tr></thead>
    <tbody>
      <tr v-for="m in messages" :key="m.id">
        <td>{{ time(m.created_at) }}</td>
        <td><span class="tag" :title="m.event">{{ actionLabel(m.event) }}</span> <span class="mono">{{ m.data.target }}</span></td>
        <td>
          <span v-if="m.delivered" class="tag on">{{ t('webhooks.delivered') }}</span>
          <span v-else-if="m.next_at" class="tag warn">{{ t('webhooks.waiting') }}</span>
          <span v-else class="tag bad">{{ t('webhooks.failed') }}</span>
          <div v-if="m.attempts" class="hint">{{ [m.delivered ? null : reason(m), t('webhooks.attempts', { count: m.attempts })].filter(Boolean).join(' · ') }}</div>
          <div v-if="m.attempts && waits(m)" class="hint">{{ t('webhooks.next', { time: time(m.next_at) }) }}</div>
        </td>
      </tr>
    </tbody>
  </table>
  <p v-else-if="messages" class="muted">{{ t('webhooks.noMessages') }}</p>
</template>
