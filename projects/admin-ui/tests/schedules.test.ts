import { expect, test } from 'vitest';
import type { Schedule } from '../src/api';
import { environments, groups, scopes } from '../src/schedules';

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
  // A change that names no environment needs the role in the whole project as well.
  const mixed = schedule('m', '2027-01-02T09:00:00+00:00', { changes: [{ kind: 'delete_segment', segment: 'a' }, ...step(1).changes] });
  expect(scopes(mixed)).toEqual([undefined, 'production']);
  expect(scopes(schedule('e', '2027-01-02T09:00:00+00:00'))).toEqual([undefined]);
  // A single scheduled step of a rollout is not a rollout, and a share has to be a number.
  const [lone] = groups([{ ...step(1), series: null }]);
  expect(lone).toMatchObject({ share: null, title: 'Rollout of banner (1/3)' });
  const [odd] = groups([{ ...step(1), changes: [{ kind: 'rollout' }] as never }]);
  expect(odd.share).toBeNull();
});

test('a rollout that watches metrics says what it watches', () => {
  const guard = { metrics: [{ event: 'error', kind: 'conversion', lower_is_better: true }], action: 'pause', min_units: 100 } as const;
  const guarded = { ...step(2), changes: [{ ...step(2).changes[0], kind: 'guarded_rollout', guard }] as never };
  const [group] = groups([guarded]);
  expect(group).toMatchObject({ title: 'Rollout of banner', share: 12.5, guard });
  expect(environments(guarded)).toEqual(['production']);
  expect(groups([step(2)])[0].guard).toBeNull();
});
