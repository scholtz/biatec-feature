import type { Change, Schedule } from './api';

/** What waits or is paused: the steps of one rollout together, or a change on its own. */
export interface Group {
  key: string;
  title: string;
  /** By time. The actions of any of them are those of all that wait. */
  steps: Schedule[];
  paused: boolean;
  /** For a rollout: the share in percent that the flag has before the next step. */
  share: number | null;
}

export const unfinished = (s: Schedule) => s.status === 'waiting' || s.status === 'paused';

// Stored changes are not always what this version writes: another one can have made them.
const listed = (changes: unknown): Change[] =>
  Array.isArray(changes) ? changes.filter((c): c is Change => typeof c === 'object' && c !== null) : [];

/** Where a role is needed to change it: `undefined` stands for the whole project. */
export function scopes(s: Schedule): (string | undefined)[] {
  const found = new Set(listed(s.changes).map((c) => ('environment' in c ? c.environment : undefined)));
  return found.size ? [...found] : [undefined];
}

export const environments = (s: Schedule) =>
  [...new Set(listed(s.changes).map((c) => ('environment' in c ? c.environment : '')))].filter(Boolean);

export function groups(schedules: Schedule[]): Group[] {
  const found = new Map<string, Schedule[]>();
  const waiting = schedules.filter(unfinished).sort((a, b) => Date.parse(a.due_at) - Date.parse(b.due_at));
  for (const s of waiting) {
    const key = s.series ?? s.id;
    found.set(key, [...(found.get(key) ?? []), s]);
  }
  return [...found].map(([key, steps]) => {
    const next = listed(steps[0].changes)[0];
    // Only the steps of a series are a rollout, and another version can have written anything.
    const share = steps[0].series && next?.kind === 'rollout' && Number.isFinite(next.previous) ? next.previous / 1000 : null;
    // The number of a step is not the name of its rollout.
    const title = share === null ? steps[0].title : steps[0].title.replace(/ \(\d+\/\d+\)$/, '');
    return { key, title, steps, paused: steps.some((s) => s.status === 'paused'), share };
  });
}
