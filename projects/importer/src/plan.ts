/** What every converter produces, in the shape that the API of Biatec Feature takes. */

export type FlagType = 'boolean' | 'string' | 'number' | 'object';
export type FlagKind = 'release' | 'experiment' | 'ops' | 'permission';

export interface Condition {
  attribute: string;
  operator: string;
  values: unknown[];
}

export interface Matcher {
  match: 'all' | 'any';
  conditions: Condition[];
}

export type Serve = { variant: string | null } | { split: { variant: string; weight: number }[]; bucket_by?: string };

export type Rule = Matcher & { name: string; serve: Serve };

export interface Config {
  enabled: boolean;
  off_variant?: string | null;
  rules: Rule[];
  fallthrough: Serve;
}

export interface PlannedFlag {
  key: string;
  type: FlagType;
  kind: FlagKind;
  description: string;
  tags: string[];
  /** Without it, a boolean flag has `on` and `off`. */
  variants?: Record<string, unknown>;
  /** By the name of the environment in the export. */
  environments: Record<string, Config>;
}

export interface PlannedSegment {
  key: string;
  name: string;
  description: string;
  rule: Matcher;
}

/**
 * `review`: imported, but switched off in that environment because something could
 * not be mapped faithfully. `warning`: imported, and behaves a little differently.
 * `skipped`: not imported at all. `info`: a note.
 */
export type Level = 'info' | 'warning' | 'review' | 'skipped';

export interface Remark {
  level: Level;
  flag?: string;
  environment?: string;
  message: string;
}

export interface Plan {
  source: 'unleash' | 'launchdarkly' | 'flagsmith';
  segments: PlannedSegment[];
  flags: PlannedFlag[];
  remarks: Remark[];
}

/** Raised by a converter for something that cannot be mapped without widening or changing the audience. */
export class Unmappable extends Error {}

/** A number as written in plain decimals, and nothing else. */
export function decimal(value: unknown): number | undefined {
  const text = typeof value === 'number' ? String(value) : typeof value === 'string' ? value : '';
  return /^-?\d+(\.\d+)?$/.test(text) && Number.isFinite(Number(text)) ? Number(text) : undefined;
}

/** A text and the number that it reads as, because an application may send either. Only plain decimals. */
export function withNumber(value: string): unknown[] {
  const number = Number(value);
  return /^-?\d+(\.\d+)?$/.test(value) && Number.isFinite(number) && String(number) === value ? [value, number] : [value];
}

/** A time as the control plane wants it. */
export function isoTime(value: unknown): string {
  // Only what says its time zone, so that the result does not depend on the computer.
  if (typeof value !== 'number' && !/^\d{4}-\d{2}-\d{2}(T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:?\d{2}))?$/.test(String(value))) {
    throw new Unmappable(`'${String(value)}' is not a date, or a time with its time zone`);
  }
  const date = typeof value === 'number' ? new Date(value) : new Date(String(value));
  if (Number.isNaN(date.getTime())) throw new Unmappable(`'${String(value)}' is not a time`);
  // 30 February is not rolled over to March, also when a time zone follows.
  if (typeof value === 'string') {
    const [y = 0, m = 0, d = 0] = value.slice(0, 10).split('-').map(Number);
    const day = new Date(Date.UTC(y, m - 1, d));
    if (day.getUTCFullYear() !== y || day.getUTCMonth() !== m - 1 || day.getUTCDate() !== d) throw new Unmappable(`'${value}' is not a day`);
  }
  return date.toISOString();
}

/** The plan without some environments of the export, for those that the project does not have. */
export function without(plan: Plan, skipped: string[]): Plan {
  if (skipped.length === 0) return plan;
  const drop = new Set(skipped);
  const flags = plan.flags.map((f) => ({ ...f, environments: Object.fromEntries(Object.entries(f.environments).filter(([name]) => !drop.has(name))) }));
  // Segments that only the skipped environments used are not needed.
  const used = new Set(flags.flatMap(segmentsUsedBy));
  return {
    ...plan,
    flags,
    segments: plan.segments.filter((s) => used.has(s.key)),
    remarks: plan.remarks.filter((r) => r.environment === undefined || !drop.has(r.environment)),
  };
}

/** Keys of the segments that a flag refers to. */
export function segmentsUsedBy(flag: PlannedFlag): string[] {
  const keys: string[] = [];
  for (const config of Object.values(flag.environments ?? {})) {
    for (const rule of config.rules ?? []) {
      for (const condition of rule.conditions) {
        if (condition.operator === 'in_segment' || condition.operator === 'not_in_segment') keys.push(...condition.values.map(String));
      }
    }
  }
  return keys;
}

const NEGATING = new Set(['not_one_of', 'not_contains', 'not_starts_with', 'not_ends_with']);

/**
 * In the other products a condition on an attribute that the user does not have never holds, also
 * a negated one. Here a negated one does, so the attribute has to exist as well. Among alternatives
 * that cannot be said, and only a single condition is like all of them.
 */
export function guarded(match: 'all' | 'any', conditions: Condition[]): Matcher {
  const negating = conditions.filter((c) => NEGATING.has(c.operator));
  if (negating.length === 0) return { match, conditions };
  if (match === 'any' && conditions.length > 1) {
    throw new Unmappable('it has alternatives with a negated condition, which also holds for people without that attribute');
  }
  const names = [...new Set(negating.map((c) => c.attribute))];
  return { match: 'all', conditions: [...conditions, ...names.map((attribute) => ({ attribute, operator: 'exists', values: [] }))] };
}

export const MAX_INPUT_BYTES = 8 * 1024 * 1024;

const SEGMENT_KEY = /^[a-z0-9][a-z0-9-]{0,99}$/;
const FLAG_KEY = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$/;

/** A key of a segment that the API accepts, from any name. */
export function slug(text: string, fallback: string): string {
  const key = text
    .normalize('NFKD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+/, '')
    .replace(/-+$/, '')
    .slice(0, 100);
  return SEGMENT_KEY.test(key) ? key : fallback;
}

/** Flag keys keep their name if the API takes it. */
export function flagKey(name: string): string | undefined {
  return FLAG_KEY.test(name) ? name : undefined;
}

export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

export function list(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/** A disabled configuration, which serves the variant that means "off". */
export function disabled(off: string): Config {
  return { enabled: false, off_variant: off, rules: [], fallthrough: { variant: off } };
}

export function weights(parts: { variant: string; share: number }[]): { variant: string; weight: number }[] {
  if (parts.some((p) => !Number.isFinite(p.share) || p.share < 0)) throw new Unmappable('a share is not a number from 0 to 100');
  if (parts.reduce((sum, p) => sum + Math.round(p.share * 1000), 0) > 100_000) throw new Unmappable('the shares add up to more than 100');
  // Thousandths of a percent that add up to 100000, the rest goes to the largest.
  const split = parts.map((p) => ({ variant: p.variant, weight: Math.max(0, Math.round(p.share * 1000)) }));
  const total = split.reduce((sum, p) => sum + p.weight, 0);
  const largest = split.reduce((best, p, i) => (p.weight > (split[best]?.weight ?? -1) ? i : best), 0);
  const target = split[largest];
  if (target) target.weight += 100_000 - total;
  return split;
}
