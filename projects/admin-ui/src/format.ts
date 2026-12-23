import type { Condition, Matcher, Serve } from './api';

export const operators: Record<string, string> = {
  one_of: 'is one of',
  not_one_of: 'is none of',
  contains: 'contains',
  not_contains: 'does not contain',
  starts_with: 'starts with',
  ends_with: 'ends with',
  greater_than: 'is greater than',
  greater_or_equal: 'is at least',
  less_than: 'is less than',
  less_or_equal: 'is at most',
  semver_equal: 'version is',
  semver_greater: 'version is after',
  semver_greater_or_equal: 'version is at least',
  semver_less: 'version is before',
  semver_less_or_equal: 'version is at most',
  exists: 'is present',
  not_exists: 'is missing',
  in_segment: 'is in segment',
  not_in_segment: 'is not in segment',
};
export const isSegmentOperator = (operator: string) => operator.endsWith('in_segment');
export const needsValue = (operator: string) => !operator.endsWith('exists');

export const percent = (weight: number) =>
  `${(weight / 1000).toLocaleString('en', { maximumFractionDigits: 3 })}%`;

export function describeServe(serve: Serve): string {
  if ('split' in serve) return serve.split.map((s) => `${s.variant} ${percent(s.weight)}`).join(', ');
  return serve.variant ?? 'application default';
}

export function describeCondition(c: Condition): string {
  const values = needsValue(c.operator) ? ` ${c.values.join(', ')}` : '';
  const subject = isSegmentOperator(c.operator) ? 'user' : c.attribute;
  return `${subject} ${operators[c.operator] ?? c.operator}${values}`;
}

export const describeMatcher = (m: Matcher) =>
  m.conditions.map(describeCondition).join(m.match === 'any' ? ' or ' : ' and ');

export const time = (iso: string | null) =>
  iso ? new Date(iso).toLocaleString('en-GB', { dateStyle: 'medium', timeStyle: 'short' }) : '–';

export const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value));
export const keyPattern = '[a-z0-9][a-z0-9\\-]*';
export const toKey = (name: string) =>
  name.toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
