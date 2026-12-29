<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { all, loadBilling, overview, status } from '../billing';
import { attempt } from '../state';
import { t } from '../i18n';

const props = defineProps<{ id: string }>();
const among = computed(() => (overview.value.offered ? overview.value.invoices : all.value));
const invoice = computed(() => among.value.find((i) => i.id === props.id));
/** An invoice that must not be paid says so, also on paper. */
const closed = computed(() => {
  const now = invoice.value && status(invoice.value, among.value);
  return now === 'corrected' || now === 'paid' ? now : null;
});
const loaded = ref(false);
onMounted(async () => (loaded.value = await attempt(loadBilling)));

// The document is in Slovak and English for everybody, as it was issued. It is not a part of the GUI.
const money = (cents: number) => (cents / 100).toLocaleString('sk-SK', { style: 'currency', currency: 'EUR' });
const date = (iso: string) => new Date(iso).toLocaleDateString('sk-SK', { timeZone: 'UTC' });
const count = (value: number) => value.toLocaleString('sk-SK');
const print = () => window.print();
</script>

<template>
  <div class="row no-print">
    <RouterLink to="/billing" class="button">{{ t('billing.back') }}</RouterLink>
    <button v-if="invoice" class="primary" @click="print">{{ t('billing.print') }}</button>
  </div>
  <p v-if="loaded && !invoice" class="note" role="status">{{ t('notFound.title') }}</p>
  <article v-if="invoice" class="panel pad stack invoice" lang="sk" dir="ltr">
    <h1>{{ invoice.corrects ? `Dobropis / Credit note ${invoice.number}` : `Faktúra / Invoice ${invoice.number}` }}</h1>
    <p v-if="closed" class="closed">{{ closed === 'paid' ? 'Zaplatená, neplaťte znova / Paid, do not pay again' : 'Opravená dobropisom, neplaťte / Corrected by a credit note, do not pay' }}</p>
    <p v-if="invoice.corrects">Opravuje faktúru / Corrects invoice {{ invoice.corrects }}<template v-if="invoice.document.reason">: {{ invoice.document.reason }}</template></p>
    <div class="grid-2">
      <div>
        <h2>Dodávateľ / Supplier</h2>
        <p><strong>{{ invoice.document.seller.name }}</strong></p>
        <p>{{ invoice.document.seller.address }}</p>
        <p>IČO: {{ invoice.document.seller.registration_id }}</p>
        <p v-if="invoice.document.seller.tax_id">DIČ: {{ invoice.document.seller.tax_id }}</p>
        <p v-if="invoice.document.seller.vat_id">IČ DPH: {{ invoice.document.seller.vat_id }}</p>
        <p>{{ invoice.document.seller.register }}</p>
      </div>
      <div>
        <h2>Odberateľ / Customer</h2>
        <p><strong>{{ invoice.document.buyer.company }}</strong></p>
        <p>{{ invoice.document.buyer.street }}</p>
        <p>{{ invoice.document.buyer.postal_code }} {{ invoice.document.buyer.city }}, {{ invoice.document.buyer.country }}</p>
        <p>IČO: {{ invoice.document.buyer.registration_id }}</p>
        <p v-if="invoice.document.buyer.tax_id">DIČ: {{ invoice.document.buyer.tax_id }}</p>
        <p v-if="invoice.document.buyer.vat_id">IČ DPH: {{ invoice.document.buyer.vat_id }}</p>
      </div>
    </div>
    <div class="grid-2">
      <div>
        <p>Dátum vystavenia / Issued: {{ date(invoice.issued_on) }}</p>
        <p>Dátum dodania / Date of supply: {{ date(invoice.document.period_end) }}</p>
        <p v-if="!invoice.corrects">Dátum splatnosti / Due: {{ date(invoice.due_on) }}</p>
      </div>
      <div v-if="!invoice.corrects">
        <p>Bankový prevod / Bank transfer</p>
        <p>IBAN: {{ invoice.document.seller.iban }}</p>
        <p v-if="invoice.document.seller.swift">SWIFT: {{ invoice.document.seller.swift }}</p>
        <p>Variabilný symbol / Reference: {{ invoice.number }}</p>
      </div>
    </div>
    <p>API požiadavky / API requests {{ date(invoice.document.billed_from) }} – {{ date(invoice.document.period_end) }}: {{ count(invoice.requests) }}, z toho zadarmo / of which free: {{ count(Math.min(invoice.requests, invoice.document.free_requests)) }}</p>
    <div class="scroll">
      <table>
        <thead><tr><th>Požiadavky / Requests</th><th class="number">Počet / Quantity</th><th class="number">Cena za milión / Per million</th><th class="number">Suma / Amount</th></tr></thead>
        <tbody>
          <tr v-for="line in invoice.document.lines" :key="line.from">
            <td>{{ count(line.from) }} – {{ count(line.to) }}</td>
            <td class="number">{{ count(line.requests) }}</td>
            <td class="number">{{ money(line.cents_per_million) }}</td>
            <td class="number">{{ money(invoice.corrects ? 0 - line.amount_cents : line.amount_cents) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <p class="total">Spolu / Total: <strong>{{ money(invoice.amount_cents) }}</strong></p>
    <p v-for="note in invoice.document.notes" :key="note">{{ note }}</p>
  </article>
</template>

<style scoped>
.invoice h2 { font-size: 0.95rem; margin-bottom: 4px; }
.total { text-align: end; font-size: 1.1rem; }
.closed { font-weight: 700; border: 2px solid currentColor; padding: 6px 12px; justify-self: start; }
</style>
