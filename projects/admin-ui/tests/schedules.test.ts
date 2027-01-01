import { expect, test } from 'vitest';
import type { Schedule } from '../src/api';
import { heldUntil } from '../src/schedules';

const step = (due_at: string, retry_at: string | null = null, series: string | null = 'a') => ({ due_at, retry_at, series }) as Schedule;
const now = new Date('2027-01-01T12:00:00Z');

test('a step that is held back says until when', () => {
  const held = step('2027-01-01T10:00:00Z', '2027-01-01T12:15:00Z');
  expect(heldUntil(held, [held], now)).toBe(held.retry_at);
});

test('a later step whose time has come waits with it, and the others do not', () => {
  const first = step('2027-01-01T10:00:00Z', '2027-01-01T12:15:00Z');
  const overdue = step('2027-01-01T11:00:00Z');
  const future = step('2027-01-02T11:00:00Z');
  const other = step('2027-01-01T11:00:00Z', null, 'b');
  const alone = step('2027-01-01T11:00:00Z', null, null);
  const waiting = [first, overdue, future, other, alone];
  expect(heldUntil(overdue, waiting, now)).toBe(first.retry_at);
  for (const s of [future, other, alone]) expect(heldUntil(s, waiting, now)).toBeNull();
});

test('nothing holds a step back after it worked for the earlier one', () => {
  const overdue = step('2027-01-01T11:00:00Z');
  expect(heldUntil(overdue, [overdue], now)).toBeNull();
  // A pause that is over is not announced.
  const past = step('2027-01-01T10:00:00Z', '2027-01-01T11:59:00Z');
  expect(heldUntil(past, [past], now)).toBeNull();
});
