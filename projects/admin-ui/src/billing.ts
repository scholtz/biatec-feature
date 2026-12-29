import { computed, ref } from 'vue';
import { ApiError, get } from './api';
import { can, getNew, isOperator, permits, state } from './state';

export interface Account {
  company: string;
  street: string;
  city: string;
  postal_code: string;
  country: string;
  registration_id: string;
  tax_id: string;
  vat_id: string;
  email: string;
  accepted_on: string;
  accepted_by: string;
}

export interface Line {
  from: number;
  to: number;
  requests: number;
  cents_per_million: number;
  amount_cents: number;
}

export interface Invoice {
  id: string;
  number: number;
  organization: string;
  period: string;
  issued_on: string;
  due_on: string;
  requests: number;
  /** Negative on a credit note. */
  amount_cents: number;
  /** The number of the invoice that a credit note corrects, or 0. */
  corrects: number;
  /** Empty while it is not paid. */
  paid_on: string;
  /** Seller, buyer and lines as they were when it was issued. */
  document: {
    seller: Record<'name' | 'address' | 'registration_id' | 'tax_id' | 'vat_id' | 'register' | 'iban' | 'swift', string>;
    buyer: Omit<Account, 'accepted_on' | 'accepted_by'>;
    period_start: string;
    period_end: string;
    billed_from: string;
    free_requests: number;
    lines: Line[];
    notes: string[];
    reason?: string;
  };
}

export type Overview =
  | { offered: false }
  | {
      offered: true;
      stopped: boolean;
      free_used_percent: number | null;
      currency: string;
      prices: { free: number; tiers: { up_to: number | null; cents_per_million: number }[]; minimum_cents: number };
      countries: string[];
      account: Account | null;
      month: { period: string; from: string; requests: number; amount_cents: number };
      invoices: Invoice[];
    };

export const overview = ref<Overview>({ offered: false });
/** For the operator: the invoices of all organizations. */
export const all = ref<Invoice[]>([]);

let asked = 0;
let shown = 0;
/** Only administrators of an organization see any of this. */
export async function loadBilling() {
  const turn = ++asked;
  // In the whole organization: the server refuses whoever manages one project only.
  const may = !!state.me && permits('organization_manage');
  const operator = isOperator.value;
  const [own, others] = await Promise.all([
    // A server of the previous version, during an upgrade, does not know it.
    may && !operator
      ? get<Overview>('/billing').catch((error): Overview => {
          // Any other problem is said, and what is shown stays.
          if (error instanceof ApiError && error.status === 404) return { offered: false };
          throw error;
        })
      : ({ offered: false } as Overview),
    operator && can('admin') ? getNew<Invoice>('/all-invoices') : [],
  ]);
  // A slower answer must not bring back the data of an earlier state.
  if (turn < shown) return;
  shown = turn;
  overview.value = own;
  all.value = others;
}

export type Status = 'creditNote' | 'corrected' | 'paid' | 'overdue' | 'open';

const today = () => new Date().toISOString().slice(0, 10);

export function status(invoice: Invoice, among: Invoice[]): Status {
  if (invoice.corrects) return 'creditNote';
  if (among.some((i) => i.corrects === invoice.number)) return 'corrected';
  if (invoice.paid_on) return 'paid';
  return invoice.due_on < today() ? 'overdue' : 'open';
}

export type Warning = 'stopped' | 'used' | 'nearly' | 'overdue';

export const warning = computed((): Warning | null => {
  const o = overview.value;
  if (!o.offered) return null;
  // With billing details the stop ends by itself, so nothing is asked for.
  if (o.stopped && !o.account) return 'stopped';
  // Nothing free: the server has no percent to give.
  const none = o.prices.free === 0 && !o.account && o.month.requests > 0;
  if (none || (o.free_used_percent ?? 0) >= 100) return 'used';
  if (o.invoices.some((i) => status(i, o.invoices) === 'overdue')) return 'overdue';
  if ((o.free_used_percent ?? 0) >= 80) return 'nearly';
  return null;
});
