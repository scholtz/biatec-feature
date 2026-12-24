import type { Condition, Matcher, Serve } from './api';
import { number, t } from './i18n';

export const operators = [
  'one_of',
  'not_one_of',
  'contains',
  'not_contains',
  'starts_with',
  'ends_with',
  'greater_than',
  'greater_or_equal',
  'less_than',
  'less_or_equal',
  'semver_equal',
  'semver_greater',
  'semver_greater_or_equal',
  'semver_less',
  'semver_less_or_equal',
  'before',
  'after',
  'exists',
  'not_exists',
  'in_segment',
  'not_in_segment',
] as const;
export const operatorLabel = (operator: string) => t(`operator.${operator as (typeof operators)[number]}`);
export const isSegmentOperator = (operator: string) => operator.endsWith('in_segment');
export const needsValue = (operator: string) => !operator.endsWith('exists');

export const percent = (weight: number) =>
  number(weight / 100_000, { style: 'percent', maximumFractionDigits: 3 });

export function describeServe(serve: Serve): string {
  if ('split' in serve) return serve.split.map((s) => `${s.variant} ${percent(s.weight)}`).join(', ');
  return serve.variant ?? t('common.applicationDefault');
}

export function describeCondition(c: Condition): string {
  const parameters = {
    attribute: isSegmentOperator(c.operator) ? t('condition.user') : c.attribute,
    operator: operatorLabel(c.operator),
  };
  if (!needsValue(c.operator)) return t('condition.withoutValue', parameters);
  return t('condition.withValue', { ...parameters, values: c.values.join(', ') });
}

export const describeMatcher = (m: Matcher) =>
  m.conditions
    .map(describeCondition)
    .reduce((first, second) => t(m.match === 'any' ? 'condition.or' : 'condition.and', { first, second }));

export const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value));
export const keyPattern = '[a-z0-9][a-z0-9\\-]*';
/** Letters that Unicode does not split into a base letter and an accent. */
const letters: Record<string, string> = { ı: 'i', ł: 'l', ß: 'ss', đ: 'd', ø: 'o', æ: 'ae', œ: 'oe' };
/** Without case and accents: "izin" for "İzin". */
export const plain = (text: string) =>
  text.toLowerCase().normalize('NFKD').replace(/[\u0300-\u036f]/g, '').replace(/[ıłßđøæœ]/g, (c) => letters[c]);
export const toKey = (name: string) => plain(name).replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
/** The items between commas, also the Arabic, Chinese and Japanese ones, unless they are a part of a known tag. */
export const parseTags = (text: string, known: string[] = []) =>
  text
    .split(',')
    .flatMap((part) => (known.includes(part.trim()) ? part : part.split(/[،、，]/)))
    .map((tag) => tag.trim())
    .filter(Boolean);
