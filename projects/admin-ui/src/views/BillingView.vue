<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue';
import { request } from '../api';
import { all, loadBilling, overview, status } from '../billing';
import type { Invoice } from '../billing';
import { attempt, can, isOperator, state } from '../state';
import ModalDialog from '../components/ModalDialog.vue';
import { Rich, day, language, number, t } from '../i18n';

// What the server asks of the operator.
const operator = computed(() => isOperator.value && can('admin'));
const offered = computed(() => (overview.value.offered ? overview.value : null));
const invoices = computed(() => (operator.value ? all.value : (offered.value?.invoices ?? [])));
const money = (cents: number) => number(cents / 100, { style: 'currency', currency: 'EUR' });
const countryName = (code: string) => new Intl.DisplayNames(language.value, { type: 'region' }).of(code) ?? code;
const tiers = computed(() => {
  let from = (offered.value?.prices.free ?? 0) + 1;
  return (offered.value?.prices.tiers ?? []).flatMap((tier) => {
    // A tier can lie below the free requests.
    if (tier.up_to !== null && tier.up_to < from) return [];
    const row = { from, to: tier.up_to, price: money(tier.cents_per_million) };
    if (tier.up_to !== null) from = tier.up_to + 1;
    return [row];
  });
});

const required = ['company', 'street', 'city', 'postal_code', 'registration_id', 'email'] as const;
const form = reactive({ company: '', street: '', city: '', postal_code: '', country: '', registration_id: '', tax_id: '', vat_id: '', email: '', accept_terms: false });
const fields = [
  { key: 'company', label: 'billing.company', max: 200, autocomplete: 'organization' },
  { key: 'street', label: 'billing.street', max: 200, autocomplete: 'street-address' },
  { key: 'city', label: 'billing.city', max: 100, autocomplete: 'address-level2' },
  { key: 'postal_code', label: 'billing.postalCode', max: 20, autocomplete: 'postal-code' },
  { key: 'registration_id', label: 'billing.registrationId', max: 30, autocomplete: 'off' },
  { key: 'tax_id', label: 'billing.taxId', max: 30, autocomplete: 'off' },
  { key: 'vat_id', label: 'billing.vatId', max: 30, autocomplete: 'off' },
  { key: 'email', label: 'billing.email', max: 254, autocomplete: 'email' },
] as const;

function fill() {
  const o = offered.value;
  if (!o) return;
  // Only what can be sent: the server refuses a request with anything else.
  const known = fields.map((f) => [f.key, o.account?.[f.key] ?? '']);
  Object.assign(form, Object.fromEntries(known), { country: o.account?.country ?? o.countries[0] ?? '', accept_terms: false });
}
// Not again when the same is loaded anew, so that nothing typed is lost.
watch(() => JSON.stringify(offered.value?.account ?? null) + !!offered.value, fill, { immediate: true });
onMounted(() => attempt(loadBilling));

const busy = ref(false);
async function run(action: () => Promise<unknown>, message: string) {
  if (busy.value) return false;
  busy.value = true;
  const done = await attempt(action, message);
  await attempt(loadBilling);
  busy.value = false;
  return done;
}
const save = () => run(() => request('PUT', '/billing/account', form), t('common.saved'));
async function paid(invoice: Invoice) {
  // There is no way back.
  if (!confirm(t('billing.confirmPaid', { number: String(invoice.number), amount: money(invoice.amount_cents) }))) return;
  await run(() => request('POST', `/all-invoices/${invoice.id}/paid`), t('common.saved'));
}
const correcting = ref<Invoice | null>(null);
const reason = ref('');
async function credit() {
  const invoice = correcting.value;
  if (!invoice) return;
  if (await run(() => request('POST', `/all-invoices/${invoice.id}/credit`, { reason: reason.value }), t('common.saved'))) correcting.value = null;
}
function correct(invoice: Invoice) {
  reason.value = '';
  correcting.value = invoice;
}
const tone = { creditNote: '', corrected: '', paid: 'on', overdue: 'bad', open: 'warn' };
</script>

<template>
  <h1>{{ t('billing.title') }}</h1>
  <template v-if="offered">
    <p class="hint">{{ t('billing.hint') }}</p>
    <section class="panel pad stack">
      <div class="spread"><h2>{{ t('billing.month') }}</h2><span class="muted mono">{{ offered.month.period }}</span></div>
      <!-- The month of the day on which the terms were accepted counts from that day. -->
      <p v-if="!offered.month.from.endsWith('-01')" class="hint">{{ t('billing.from', { date: day(offered.month.from) }) }}</p>
      <div class="spread"><span>{{ t('billing.requests') }}</span><strong>{{ number(offered.month.requests) }}</strong></div>
      <!-- Without billing details nothing is ever charged. -->
      <div v-if="offered.account" class="spread"><span>{{ t('billing.amount') }}</span><strong>{{ money(offered.month.amount_cents) }}</strong></div>
      <template v-if="offered.free_used_percent !== null">
        <progress :value="Math.min(offered.free_used_percent, 100)" max="100" :class="{ full: offered.free_used_percent >= 80 }" :aria-label="t('billing.requests')" />
        <p class="hint">{{ t('billing.freeUsed', { used: Math.min(offered.month.requests, offered.prices.free), free: offered.prices.free }) }}</p>
      </template>
    </section>
    <section class="panel pad stack">
      <h2>{{ t('billing.prices') }}</h2>
      <p>{{ t('billing.free', { count: offered.prices.free }) }}</p>
      <div v-for="tier in tiers" :key="tier.from" class="spread">
        <span>{{ tier.to === null ? t('billing.above', { from: tier.from - 1 }) : t('billing.upTo', { from: tier.from, to: tier.to }) }}</span>
        <span>{{ t('billing.perMillion', { price: tier.price }) }}</span>
      </div>
      <p v-if="offered.prices.minimum_cents > 0" class="hint">{{ t('billing.minimum', { amount: money(offered.prices.minimum_cents) }) }}</p>
    </section>
    <form class="panel pad stack" @submit.prevent="save">
      <h2>{{ t('billing.details') }}</h2>
      <p class="hint">{{ t('billing.detailsHint') }}</p>
      <div class="grid-2">
        <label v-for="f in fields" :key="f.key" class="field">{{ t(f.label) }}
          <input v-model="form[f.key]" :type="f.key === 'email' ? 'email' : 'text'" :maxlength="f.max" :autocomplete="f.autocomplete" :required="(required as readonly string[]).includes(f.key)" />
        </label>
        <label class="field">{{ t('billing.country') }}
          <select v-model="form.country" required>
            <option v-for="c in offered.countries" :key="c" :value="c">{{ countryName(c) }}</option>
          </select>
        </label>
      </div>
      <p v-if="offered.account" class="hint">{{ t('billing.accepted', { date: day(offered.account.accepted_on), name: offered.account.accepted_by }) }}</p>
      <label v-else class="check">
        <input v-model="form.accept_terms" type="checkbox" required />
        <Rich message="billing.accept">
          <template #terms><a :href="state.methods?.links.terms_url ?? '/terms'" target="_blank" rel="noopener">{{ t('signIn.terms') }}</a></template>
        </Rich>
      </label>
      <div><button class="primary" :disabled="busy">{{ t('common.save') }}</button></div>
    </form>
  </template>
  <section v-if="offered || operator" class="panel pad stack">
    <h2>{{ operator ? t('billing.allInvoices') : t('billing.invoices') }}</h2>
    <p v-if="!invoices.length" class="muted">{{ t('billing.noInvoices') }}</p>
    <div v-else class="scroll">
      <table>
        <thead>
          <tr>
            <th>{{ t('billing.number') }}</th>
            <th v-if="operator">{{ t('billing.customer') }}</th>
            <th>{{ t('billing.period') }}</th>
            <th>{{ t('billing.issued') }}</th>
            <th>{{ t('billing.due') }}</th>
            <th class="number">{{ t('billing.sum') }}</th>
            <th>{{ t('common.status') }}</th>
            <th v-if="operator" />
          </tr>
        </thead>
        <tbody>
          <tr v-for="i in invoices" :key="i.id">
            <td><RouterLink :to="`/billing/invoices/${i.id}`" class="mono">{{ i.number }}</RouterLink></td>
            <td v-if="operator">{{ i.document.buyer.company }}<br /><span class="muted mono">{{ i.organization }}</span></td>
            <td class="mono">{{ i.period }}</td>
            <td>{{ day(i.issued_on) }}</td>
            <td>{{ day(i.due_on) }}</td>
            <td class="number">{{ money(i.amount_cents) }}</td>
            <td><span class="tag" :class="tone[status(i, invoices)]">{{ t(`billing.${status(i, invoices)}`) }}</span></td>
            <td v-if="operator" class="actions">
              <button v-if="['open', 'overdue'].includes(status(i, invoices))" class="quiet" :disabled="busy" @click="paid(i)">{{ t('billing.markPaid') }}</button>
              <button v-if="!['creditNote', 'corrected'].includes(status(i, invoices))" class="quiet" :disabled="busy" @click="correct(i)">{{ t('billing.credit') }}</button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
  <ModalDialog v-if="correcting" :title="`${t('billing.credit')}: ${correcting.number}`" @close="correcting = null">
    <form class="stack" @submit.prevent="credit">
      <label class="field">{{ t('billing.reason') }}<!-- The server takes one line. --><input v-model="reason" maxlength="500" required /></label>
      <div><button class="primary" :disabled="busy">{{ t('billing.credit') }}</button></div>
    </form>
  </ModalDialog>
</template>

<style scoped>
progress { width: 100%; height: 8px; accent-color: var(--on); }
progress.full { accent-color: var(--warn); }
</style>
