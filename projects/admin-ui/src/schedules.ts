import type { Schedule } from './api';

/**
 * When a waiting change is tried again, `null` when nothing holds it. A later step of a rollout
 * whose time has come waits for the step that is held back, and shows the same.
 */
export function heldUntil(step: Schedule, waiting: Schedule[], now = new Date()): string | null {
  // The API gives it only while the pause runs.
  if (step.retry_at) return step.retry_at;
  if (!step.series || new Date(step.due_at) > now) return null;
  const earlier = waiting.find((s) => s.series === step.series && new Date(s.due_at) < new Date(step.due_at) && s.retry_at);
  return earlier?.retry_at ?? null;
}
