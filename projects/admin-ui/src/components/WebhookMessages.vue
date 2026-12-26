<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue';
import { get } from '../api';
import type { Delivery } from '../api';
import { attempt } from '../state';
import { actionLabel, isMessage, t, time } from '../i18n';

const props = defineProps<{ webhook: string }>();
/** The webhook can be turned off by the result of a message, or be gone. */
const emit = defineEmits<{ loaded: [] }>();
const messages = ref<Delivery[]>();

async function load() {
  messages.value = await get<Delivery[]>(`/webhooks/${props.webhook}/deliveries`);
}
let timer: ReturnType<typeof setTimeout> | undefined;
let closed = false;
/** The next request waits for the answer to this one, so that none is overtaken. */
async function poll() {
  await load().catch(() => {});
  next();
}
function next() {
  if (closed) return;
  emit('loaded');
  timer = setTimeout(poll, 3000);
}
onMounted(() => attempt(load).then(next));
onUnmounted(() => {
  closed = true;
  clearTimeout(timer);
});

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
