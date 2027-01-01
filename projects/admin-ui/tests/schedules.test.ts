import { expect, test } from 'vitest';
import type { Schedule } from '../src/api';
import { environments, groups } from '../src/schedules';

const schedule = (id: string, due_at: string, more: Partial<Schedule> = {}) =>
  ({ id, due_at, title: id, series: null, status: 'waiting', changes: [], ...more }) as Schedule;
const step = (n: number, status: Schedule['status'] = 'waiting') =>
  schedule(`s${n}`, `2027-01-0${n}T10:00:00+00:00`, {
    title: `Rollout of banner (${n}/3)`,
    series: 'a',
    status,
    changes: [{ kind: 'rollout', flag: 'banner', environment: 'production', from: 'off', to: 'on', previous: (n - 1) * 12_500, percent: n * 12_500 }],
  });

test('the steps of a rollout are one group, with the share it has reached', () => {
  const alone = schedule('one', '2027-01-03T09:00:00+00:00', { title: 'Turn on (1/2)' });
  const found = groups([step(3), alone, step(1, 'applied'), step(2)]);
  expect(found.map((g) => g.key)).toEqual(['a', 'one']);
  expect(found[0].steps.map((s) => s.id)).toEqual(['s2', 's3']);
  expect(found[0]).toMatchObject({ title: 'Rollout of banner', share: 12.5, paused: false });
  // Only the steps of a rollout are numbered by the server.
  expect(found[1]).toMatchObject({ title: 'Turn on (1/2)', share: null });
});

test('a paused group is still listed', () => {
  const [group] = groups([step(2, 'paused'), step(3, 'paused')]);
  expect(group.paused).toBe(true);
  expect(groups([step(2, 'cancelled')])).toEqual([]);
});

test('changes that another version wrote do not break the list', () => {
  for (const changes of [{ changes: [] }, null, [null, 'x'], [{ kind: 'nope' }]]) {
    const odd = schedule('x', '2027-01-02T09:00:00+00:00', { changes: changes as never });
    expect(environments(odd)).toEqual([]);
    expect(groups([odd])[0].share).toBeNull();
  }
  expect(environments(step(1))).toEqual(['production']);
});
