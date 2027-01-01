import type { Schedule } from './api';

/**
 * When a waiting change is tried again, `null` when nothing holds it. A later step of a rollout
 * whose time has come waits for the step that is held back, and shows the same.
 */
export function heldUntil(step: Schedule, waiting: Schedule[], now = new Date()): string | null {
  // A time that has passed says nothing: it is about to be tried, or its organization is blocked.
  const held = (s: Schedule) => !!s.retry_at && new Date(s.retry_at) > now;
  if (held(step)) return step.retry_at;
  if (!step.series || new Date(step.due_at) > now) return null;
  const earlier = waiting.find((s) => s.series === step.series && new Date(s.due_at) < new Date(step.due_at) && held(s));
  return earlier?.retry_at ?? null;
}
