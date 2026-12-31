<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { get, request } from '../api';
import type { AuditEntry } from '../api';
import { attempt, getNew, state } from '../state';
import PersonBadge from '../components/PersonBadge.vue';
import { actionLabel, isMessage, language, number, t, time } from '../i18n';

interface Usage { requests: number; free: number; billable: number; unbilled: number }
interface Row extends Usage {
  key: string; name: string; deleted: boolean; blocked: boolean; stopped: boolean;
  created_at: string | null; created_by: string | null;
  projects: number; members: number; admins: number; estimate_cents: number;
}
interface Month { period: string; invoices: number; billed_cents: number; paid_cents: number; outstanding_cents: number; overdue_cents: number }
interface Overview {
  period: string; billing: boolean; totals: Usage; estimate_cents: number;
  organizations: Row[]; invoiced: Month[];
}
interface Access {
  members: { id: string; username: string; display_name: string; disabled: boolean }[];
  role_bindings: { id: string; username: string | null; group_name: string | null; role: string; project: string | null; environment: string | null }[];
  tokens: { id: string; name: string; role: string; project: string | null; environment: string | null; created_by: string }[];
  invitations: { id: string; role: string; project: string | null; created_by: string; expires_at: string }[];
}
type Activity = AuditEntry & { organization: string };

const period = ref(new Date().toISOString().slice(0, 7));
const overview = ref<Overview>();
function load() {
  const asked = period.value;
  // A year that is still being typed, such as 0002.
  if (asked < '2000') return;
  void attempt(async () => {
    const answer = await get<Overview>(`/operator/overview?period=${asked}`);
    // A slower answer must not replace the one for the month chosen since.
    if (asked === period.value) overview.value = answer;
  });
}

const opened = ref<{ key: string; access: Access; log: AuditEntry[]; more: boolean }>();
async function open(key: string) {
  if (opened.value?.key === key) {
    opened.value = undefined;
    return;
  }
  await attempt(async () => {
    const path = `/all-organizations/${encodeURIComponent(key)}`;
    const [access, log] = await Promise.all([get<Access>(path), get<AuditEntry[]>(`${path}/audit`)]);
    opened.value = { key, access, log, more: log.length > 0 };
  });
}
const busy = ref(false);
/** One page at a time, so that none is added twice. */
async function once(action: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  await attempt(action);
  busy.value = false;
}
function olderLog() {
  const shown = opened.value;
  const last = shown?.log.at(-1);
  if (!shown || !last) return;
  void once(async () => {
    const page = await get<AuditEntry[]>(`/all-organizations/${encodeURIComponent(shown.key)}/audit?before=${last.id}`);
    shown.log.push(...page);
    shown.more = page.length > 0;
  });
}

const activity = ref<Activity[]>([]);
const more = ref(true);
function older() {
  void once(async () => {
    const last = activity.value.at(-1);
    const page = await get<Activity[]>(`/operator/activity${last ? `?before=${last.id}` : ''}`);
    activity.value.push(...page);
    more.value = page.length > 0;
  });
}

interface Alert { id: string; kind: string; subject: string; period: string; amount: number; raised_at: string; acknowledged_at: string | null; acknowledged_by: string | null }
const alerts = ref<Alert[]>();
const loadAlerts = () => attempt(async () => (alerts.value = await get<Alert[]>('/operator/alerts')));
function acknowledge(alert: Alert) {
  void once(async () => {
    // Also when somebody else was first, the list is the present one afterwards.
    try {
      await request('POST', `/operator/alerts/${alert.id}/acknowledge`);
    } finally {
      await loadAlerts();
    }
  });
}
const kind = (name: string) => {
  const key = `alerts.${name}`;
  return isMessage(key) ? t(key) : name;
};
const about = (a: Alert) => {
  const amount = a.kind === 'invoice_overdue' ? money(a.amount) : a.amount ? number(a.amount) : '';
  return [a.subject, a.period, amount].filter(Boolean).join(' · ');
};

interface Told { id: string; organization: string; name: string; page: string; message: string; status: 'new' | 'done'; created_at: string }
const feedback = ref<Told[]>();
/** The server lists this many at first. */
const PAGE = 200;
const listed = ref(PAGE);
const feedbackUpTo = async (limit: number) => {
  feedback.value = await getNew<Told>(`/all-feedback?limit=${limit}`);
  listed.value = limit;
};
const loadFeedback = () => attempt(() => feedbackUpTo(listed.value));
const moreFeedback = () => once(() => feedbackUpTo(listed.value + PAGE));
function mark(told: Told) {
  void once(async () => {
    try {
      await request('PATCH', `/all-feedback/${told.id}`, { status: told.status === 'new' ? 'done' : 'new' });
    } finally {
      await loadFeedback();
    }
  });
}

onMounted(() => {
  void loadFeedback();
  void loadAlerts();
  load();
  older();
});

const money = (cents: number) => number(cents / 100, { style: 'currency', currency: 'EUR' });
const month = (text: string) => new Date(`${text}-01`).toLocaleDateString(language.value, { month: 'long', year: 'numeric', timeZone: 'UTC' });
const scope = (x: { project: string | null; environment?: string | null }) =>
  [x.project, x.environment].filter(Boolean).join(' / ') || t('common.allProjects');
const tiles = computed(() => {
  const o = overview.value;
  if (!o) return [];
  return [
    { label: t('billing.requests'), value: number(o.totals.requests) },
    { label: t('oversight.free'), value: number(o.totals.free) },
    ...(o.billing
      ? [
          { label: t('oversight.billable'), value: number(o.totals.billable) },
          { label: t('oversight.unbilled'), value: number(o.totals.unbilled) },
          { label: t('billing.amount'), value: money(o.estimate_cents) },
        ]
      : []),
  ];
});
</script>

<template>
  <div><h1>{{ t('oversight.title') }}</h1><p class="muted">{{ t('oversight.hint') }}</p></div>
  <section v-if="alerts" class="panel pad stack" :aria-label="t('alerts.title')">
    <h2>{{ t('alerts.title') }}</h2>
    <p v-if="!alerts.length" class="muted">{{ t('alerts.none') }}</p>
    <ul class="alerts">
      <li v-for="a in alerts" :key="a.id" :class="{ muted: a.acknowledged_at }">
        <span><strong>{{ kind(a.kind) }}</strong> <span class="mono">{{ about(a) }}</span> <span class="muted small">{{ time(a.raised_at) }}</span></span>
        <span v-if="a.acknowledged_at" class="small">{{ t('alerts.acknowledged') }}: {{ a.acknowledged_by }}</span>
        <button v-else :disabled="busy" @click="acknowledge(a)">{{ t('alerts.acknowledge') }}</button>
      </li>
    </ul>
  </section>
  <section v-if="feedback && (feedback.length || state.methods?.sign_up)" class="panel pad stack" :aria-label="t('feedback.title')">
    <h2>{{ t('feedback.title') }}</h2>
    <p v-if="!feedback.length" class="muted">{{ t('feedback.none') }}</p>
    <ul class="alerts">
      <li v-for="x in feedback" :key="x.id" :class="{ muted: x.status === 'done' }">
        <div class="told">
          <span class="small muted">{{ time(x.created_at) }} · {{ x.name }} · <span class="mono">{{ x.organization || '–' }}</span> · <span class="mono">{{ x.page }}</span></span>
          <p dir="auto">{{ x.message }}</p>
        </div>
        <button :disabled="busy" @click="mark(x)">{{ x.status === 'new' ? t('feedback.done') : t('feedback.reopen') }}</button>
      </li>
    </ul>
    <div v-if="feedback.length >= listed"><button :disabled="busy" @click="moreFeedback">{{ t('feedback.older') }}</button></div>
  </section>
  <label class="month">{{ t('billing.period') }}<input v-model="period" type="month" min="2000-01" required @change="load" /></label>
  <template v-if="overview">
    <dl class="tiles">
      <div v-for="x in tiles" :key="x.label" class="panel pad"><dt class="muted">{{ x.label }}</dt><dd>{{ x.value }}</dd></div>
    </dl>
    <p v-if="overview.billing" class="hint">{{ t('oversight.unbilledHint') }}</p>

    <h2>{{ t('oversight.organizations') }}</h2>
    <div class="panel scroll">
      <table>
        <thead>
          <tr>
            <th>{{ t('organization.title') }}</th><th>{{ t('usage.members') }}</th><th>{{ t('oversight.admins') }}</th><th>{{ t('usage.projects') }}</th>
            <th>{{ t('billing.requests') }}</th><th>{{ t('oversight.free') }}</th>
            <template v-if="overview.billing"><th>{{ t('oversight.billable') }}</th><th>{{ t('oversight.unbilled') }}</th><th>{{ t('billing.amount') }}</th></template>
            <th />
          </tr>
        </thead>
        <tbody>
          <tr v-for="(o, i) in overview.organizations" :key="i">
            <td>
              <strong>{{ o.name || t('common.deleted') }}</strong> <span class="mono muted">{{ o.key }}</span>
              <span v-if="o.deleted" class="tag">{{ t('common.deleted') }}</span>
              <span v-if="o.blocked" class="tag bad">{{ t('oversight.blocked') }}</span>
              <span v-if="o.stopped" class="tag bad">{{ t('oversight.stopped') }}</span>
              <div v-if="o.created_at" class="muted small">{{ time(o.created_at) }} · {{ o.created_by }}</div>
            </td>
            <td>{{ number(o.members) }}</td><td>{{ number(o.admins) }}</td><td>{{ number(o.projects) }}</td>
            <td>{{ number(o.requests) }}</td><td>{{ number(o.free) }}</td>
            <template v-if="overview.billing"><td>{{ number(o.billable) }}</td><td>{{ number(o.unbilled) }}</td><td>{{ money(o.estimate_cents) }}</td></template>
            <td class="actions"><button v-if="!o.deleted" class="quiet" :aria-expanded="opened?.key === o.key" @click="open(o.key)">{{ t('audit.details') }}</button></td>
          </tr>
        </tbody>
      </table>
    </div>

    <section v-if="opened" class="panel pad stack" aria-live="polite">
      <h2>{{ opened.key }}</h2>
      <h3>{{ t('access.roles') }}</h3>
      <ul>
        <li v-for="b in opened.access.role_bindings" :key="b.id">
          <span class="mono">{{ b.username ?? b.group_name }}</span> <span v-if="!b.username" class="tag">{{ t('access.group') }}</span> — {{ b.role }} ({{ scope(b) }})
        </li>
      </ul>
      <h3>{{ t('usage.members') }}</h3>
      <ul>
        <li v-for="m in opened.access.members" :key="m.id">{{ m.display_name }} <span class="mono muted">{{ m.username }}</span> <span v-if="m.disabled" class="tag">{{ t('access.disabled') }}</span></li>
      </ul>
      <template v-if="opened.access.tokens.length">
        <h3>{{ t('usage.tokens') }}</h3>
        <ul><li v-for="x in opened.access.tokens" :key="x.id"><span class="mono">{{ x.name }}</span> — {{ x.role }} ({{ scope(x) }}) · {{ x.created_by }}</li></ul>
      </template>
      <template v-if="opened.access.invitations.length">
        <h3>{{ t('usage.invitations') }}</h3>
        <ul><li v-for="x in opened.access.invitations" :key="x.id">{{ x.role }} ({{ scope(x) }}) · {{ x.created_by }} · {{ time(x.expires_at) }}</li></ul>
      </template>
      <h3>{{ t('audit.title') }}</h3>
      <div class="scroll">
        <table>
          <thead><tr><th>{{ t('common.time') }}</th><th>{{ t('common.who') }}</th><th>{{ t('audit.what') }}</th></tr></thead>
          <tbody>
            <tr v-for="x in opened.log" :key="x.id"><td>{{ time(x.at) }}</td><td>{{ x.actor }}</td><td><span class="tag" :title="x.action">{{ actionLabel(x.action) }}</span> <span class="mono">{{ x.target }}</span></td></tr>
          </tbody>
        </table>
      </div>
      <div v-if="opened.more"><button :disabled="busy" @click="olderLog">{{ t('audit.older') }}</button></div>
    </section>

    <template v-if="overview.invoiced.length">
      <h2>{{ t('billing.invoices') }}</h2>
      <div class="panel scroll">
        <table>
          <thead>
            <tr><th>{{ t('billing.period') }}</th><th>{{ t('billing.invoices') }}</th><th>{{ t('oversight.billed') }}</th><th>{{ t('billing.paid') }}</th><th>{{ t('oversight.outstanding') }}</th><th>{{ t('billing.overdue') }}</th></tr>
          </thead>
          <tbody>
            <tr v-for="m in overview.invoiced" :key="m.period">
              <td>{{ month(m.period) }}</td><td>{{ number(m.invoices) }}</td><td>{{ money(m.billed_cents) }}</td><td>{{ money(m.paid_cents) }}</td><td>{{ money(m.outstanding_cents) }}</td><td>{{ money(m.overdue_cents) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </template>
  </template>

  <h2>{{ t('oversight.activity') }}</h2>
  <div class="panel scroll">
    <table>
      <thead><tr><th>{{ t('common.time') }}</th><th>{{ t('organization.title') }}</th><th>{{ t('common.who') }}</th><th>{{ t('audit.what') }}</th><th>{{ t('common.where') }}</th></tr></thead>
      <tbody>
        <tr v-for="x in activity" :key="x.id">
          <td>{{ time(x.at) }}</td><td class="mono">{{ x.organization }}</td>
          <td><span class="actor"><PersonBadge :name="x.actor" />{{ x.actor }}</span></td>
          <td><span class="tag" :title="x.action">{{ actionLabel(x.action) }}</span> <span class="mono">{{ x.target }}</span></td>
          <td>{{ [x.project, x.environment].filter(Boolean).join(' / ') }}</td>
        </tr>
      </tbody>
    </table>
    <p v-if="!activity.length && !more" class="empty">{{ t('audit.empty') }}</p>
  </div>
  <div v-if="more && activity.length"><button :disabled="busy" @click="older">{{ t('audit.older') }}</button></div>
</template>

<style scoped>
.month { display: grid; gap: 4px; justify-self: start; max-width: 220px; }
.tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 12px; margin: 0; }
.tiles dd { margin: 0; font-size: 1.6rem; font-weight: 700; }
.small { font-size: 0.8rem; }
.alerts { list-style: none; padding: 0; margin: 0; display: grid; gap: 6px; max-height: 320px; overflow-y: auto; }
.told { min-width: 0; flex: 1; }
.told p { margin: 2px 0 0; white-space: pre-wrap; overflow-wrap: anywhere; }
.alerts li { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; }
.actor { display: flex; align-items: center; gap: 9px; }
.actor .badge { width: 22px; height: 22px; font-size: 0.6rem; }
</style>
