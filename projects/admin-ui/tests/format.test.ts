import { expect, test } from 'vitest';
import type { Condition } from '../src/api';
import { clone, describeCondition, describeMatcher, describeServe, needsValue, parseTags, percent, plain, toKey } from '../src/format';

const condition = (operator: string, values: unknown[] = []): Condition => ({ attribute: 'country', operator, values });

test('weights are shown as percentages with up to three decimals', () => {
  expect(percent(50_000)).toBe('50%');
  expect(percent(12_345)).toBe('12.345%');
  expect(percent(1)).toBe('0.001%');
  expect(percent(100_000)).toBe('100%');
});

test('what a rule serves', () => {
  expect(describeServe({ variant: 'on' })).toBe('on');
  expect(describeServe({ variant: null })).toBe('application default');
  expect(describeServe({ split: [{ variant: 'a', weight: 25_000 }, { variant: 'b', weight: 75_000 }] })).toBe('a 25%, b 75%');
});

test('conditions in words', () => {
  expect(describeCondition(condition('one_of', ['SK', 'CZ']))).toBe('country is one of SK, CZ');
  expect(needsValue('exists')).toBe(false);
  expect(needsValue('not_exists')).toBe(false);
  expect(describeCondition(condition('exists'))).not.toContain('undefined');
  // A segment is not about an attribute.
  expect(describeCondition(condition('in_segment', ['staff']))).toMatch(/^user .*staff$/);
  const both = [condition('one_of', ['SK']), condition('one_of', ['CZ'])];
  expect(describeMatcher({ match: 'all', conditions: both })).toBe('country is one of SK and country is one of CZ');
  expect(describeMatcher({ match: 'any', conditions: both })).toBe('country is one of SK or country is one of CZ');
});

test('a key is made of a name, without case and accents', () => {
  expect(plain('İzin Łódź straße')).toBe('izin lodz strasse');
  expect(toKey('  Nový Košík (beta)! ')).toBe('novy-kosik-beta');
  expect(toKey('---')).toBe('');
});

test('tags are split at the commas of several scripts, but not inside a known tag', () => {
  expect(parseTags('a, b ,,c')).toEqual(['a', 'b', 'c']);
  expect(parseTags('a،b、c，d')).toEqual(['a', 'b', 'c', 'd']);
  expect(parseTags('支払、決済, web', ['支払、決済'])).toEqual(['支払、決済', 'web']);
});

test('a copy shares nothing', () => {
  const original = { rules: [{ values: [1] }] };
  const copy = clone(original);
  copy.rules[0].values.push(2);
  expect(original.rules[0].values).toEqual([1]);
});
