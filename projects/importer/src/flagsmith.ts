import {
  type Condition,
  type Config,
  type FlagType,
  type Matcher,
  type Plan,
  type PlannedFlag,
  type PlannedSegment,
  type Remark,
  type Rule,
  Unmappable,
  decimal,
  disabled,
  guarded,
  flagKey,
  isObject,
  list,
  slug,
  text,
  weights,
} from './plan.js';

const SIMPLE: Record<string, string> = {
  NOT_EQUAL: 'not_one_of',
  GREATER_THAN: 'greater_than',
  GREATER_THAN_INCLUSIVE: 'greater_or_equal',
  LESS_THAN: 'less_than',
  LESS_THAN_INCLUSIVE: 'less_or_equal',
  CONTAINS: 'contains',
  NOT_CONTAINS: 'not_contains',
  IS_SET: 'exists',
  IS_NOT_SET: 'not_exists',
};

/** The server compares a text with a number as it is written, so the value is kept as it is. */
const numeric = (value: string): unknown[] => [value];

function condition(raw: unknown): Condition {
  if (!isObject(raw)) throw new Unmappable('a condition is not an object');
  const operator = text(raw.operator);
  const name = text(raw.property_) || text(raw.property);
  const value = typeof raw.value === 'string' ? raw.value : raw.value === null || raw.value === undefined ? '' : String(raw.value);
  if (operator === 'PERCENTAGE_SPLIT') throw new Unmappable('a condition takes a share of the users');
  if (operator === 'REGEX' || operator === 'MODULO') throw new Unmappable(`the operator ${operator} has no equivalent`);
  if (!name) throw new Unmappable('a condition has no property');
  if (value.includes(':semver') && (operator === 'EQUAL' || operator === 'NOT_EQUAL' || operator === 'IN')) {
    throw new Unmappable(`a version in '${value}' is compared as a version, which this importer does not do for ${operator}`);
  }
  if (operator === 'EQUAL') return { attribute: name, operator: 'one_of', values: numeric(value) };
  if (operator === 'IN') {
    let parts: string[];
    if (value.startsWith('[')) {
      let parsed: unknown;
      try {
        parsed = JSON.parse(value);
      } catch {
        throw new Unmappable(`the list '${value}' of a condition is not readable`);
      }
      if (!Array.isArray(parsed)) throw new Unmappable(`the list '${value}' of a condition is not a list`);
      parts = parsed.map(String);
    } else {
      parts = value.split(',').map((v) => v.trim());
    }
    return { attribute: name, operator: 'one_of', values: parts.flatMap((p) => numeric(p)) };
  }
  const mapped = SIMPLE[operator];
  if (!mapped) throw new Unmappable(`the operator ${operator || '(none)'} has no equivalent`);
  if (mapped === 'exists' || mapped === 'not_exists') return { attribute: name, operator: mapped, values: [] };
  if (mapped.includes('than') || mapped.includes('or_equal')) {
    const number = decimal(value);
    if (number === undefined) throw new Unmappable(`'${value}' is not a number`);
    return { attribute: name, operator: mapped, values: [number] };
  }
  if (mapped === 'not_one_of') return { attribute: name, operator: mapped, values: numeric(value) };
  return { attribute: name, operator: mapped, values: [value] };
}

/** A tree of rules as one level, if it is one. */
function flatten(raw: unknown): Matcher {
  const segmentRules = list(raw);
  const top = segmentRules.filter(isObject);
  // The rules at the top are all of ALL, because a segment holds when all hold.
  const parts: { type: string; conditions: Condition[] }[] = [];
  for (const rule of top) {
    if (text(rule.type) !== 'ALL') throw new Unmappable(`a top rule of type ${text(rule.type) || '(none)'} has no equivalent`);
    const own = list(rule.conditions).map(condition);
    if (own.length > 0) parts.push({ type: 'ALL', conditions: own });
    for (const sub of list(rule.rules)) {
      if (!isObject(sub)) throw new Unmappable('a rule is not an object');
      if (list(sub.rules).length > 0) throw new Unmappable('rules are nested deeper than two levels');
      const type = text(sub.type);
      if (type !== 'ALL' && type !== 'ANY') throw new Unmappable(`a rule of type ${type || '(none)'} has no equivalent`);
      const conditions = list(sub.conditions).map(condition);
      // An alternative of nothing never holds, and leaving it out would widen the segment.
      if (type === 'ANY' && conditions.length === 0) throw new Unmappable('it has an empty rule of alternatives, which never holds');
      parts.push({ type, conditions });
    }
  }
  const nonEmpty = parts.filter((p) => p.conditions.length > 0);
  if (nonEmpty.length === 0) throw new Unmappable('it has no conditions');
  if (nonEmpty.every((p) => p.type === 'ALL' || p.conditions.length === 1)) {
    return guarded('all', nonEmpty.flatMap((p) => p.conditions));
  }
  const [only, ...more] = nonEmpty;
  if (only && more.length === 0 && only.type === 'ANY') return guarded('any', only.conditions);
  throw new Unmappable('it combines alternatives with other conditions');
}

interface Value {
  enabled: boolean;
  value: unknown;
  multivariate: { value: unknown; percentage: number }[];
}

function valueType(values: unknown[]): FlagType {
  const types = new Set(values.map((v) => (typeof v === 'boolean' ? 'boolean' : typeof v === 'number' ? 'number' : 'string')));
  return types.size === 1 && types.has('number') ? 'number' : 'string';
}

/** The values as text where the flag is text, because all variants have to be of the type of the flag. */
function typed(values: Record<string, unknown>, type: FlagType): Record<string, unknown> {
  return type === 'string' ? Object.fromEntries(Object.entries(values).map(([k, v]) => [k, typeof v === 'string' ? v : String(v)])) : values;
}

/**
 * A feature that is switched off for review keeps its type, because the type of a flag cannot
 * be changed afterwards, and a number that is served as a boolean would stay one. Its own value
 * and options say the type. Only without a value of its own do the segments that override it.
 */
function stopped(key: string, value: unknown, options: unknown[], overrides: unknown[], integer: boolean): PlannedFlag {
  const v = integer && typeof value === 'string' ? decimal(value) : value;
  const base = { key, kind: 'release' as const, description: '', tags: [] as string[] };
  // A number that is not usable is served never, and the flag still has to be one of numbers.
  if (integer) return { ...base, type: 'number', variants: { 'no-value': typeof v === 'number' && Number.isFinite(v) ? v : 0 }, environments: {} };
  const present = (x: unknown) => x !== null && x !== undefined && x !== '' && !(typeof x === 'number' && !Number.isFinite(x));
  // An option can be the empty text, which is a variant then, as when it is imported.
  const others = (present(v) ? options : [...options, ...overrides]).filter((x) => x === '' || present(x));
  const all = present(v) ? [v, ...others] : others;
  if (all.length === 0) return { ...base, type: 'boolean', environments: {} };
  // As when it is imported: without a value of its own, the empty one is a variant, and text.
  const type = present(v) ? valueType(all) : 'string';
  const variant = slug(String(all[0]), 'value');
  return { ...base, type, variants: { [variant]: type === 'string' ? String(all[0]) : all[0] }, environments: {} };
}

/** Off, and no value: applications use their own default. A flag with a value only keeps its type. */
function nothing(flag: PlannedFlag): Config {
  return flag.variants ? { enabled: false, off_variant: null, rules: [], fallthrough: { variant: null } } : disabled('off');
}

/** A feature of one environment as a flag with one value, or on and off. */
function build(key: string, states: { default: Value; overrides: { segment: string; state: Value }[] }, remarks: Remark[], environment: string, hint?: FlagType): { flag: Omit<PlannedFlag, 'environments'>; config: Config } {
  const present = (v: unknown) => v !== null && v !== undefined && v !== '';
  const all = [states.default, ...states.overrides.map((o) => o.state)];
  const hasValue = all.some((s) => present(s.value) || s.multivariate.length > 0);
  const base = { key, kind: 'release' as const, description: '', tags: [] as string[] };
  if (!hasValue) {
    // Only on or off.
    const rules: Rule[] = states.overrides.map((o) => ({
      name: `segment ${o.segment}`,
      match: 'all',
      conditions: [{ attribute: '', operator: 'in_segment', values: [o.segment] }],
      serve: { variant: o.state.enabled ? 'on' : 'off' },
    }));
    return {
      flag: { ...base, type: 'boolean' },
      config: { enabled: true, off_variant: 'off', rules, fallthrough: { variant: states.default.enabled ? 'on' : 'off' } },
    };
  }
  // Features with a value: enabled and the value are two things in Flagsmith, and one here.
  const variants: Record<string, unknown> = {};
  const name = (value: unknown): string => {
    const wanted = slug(String(value), 'value');
    for (const [existing, v] of Object.entries(variants)) if (v === value) return existing;
    let candidate = wanted;
    for (let n = 2; candidate in variants; n++) candidate = `${wanted}-${n}`;
    variants[candidate] = value;
    return candidate;
  };
  const control = present(states.default.value) ? states.default.value : '';
  const serveOf = (state: Value) => {
    if (state.multivariate.length > 0) {
      const shares = state.multivariate.map((m) => ({ variant: name(m.value), share: m.percentage }));
      const used = shares.reduce((sum, s) => sum + Math.round(s.share * 1000), 0) / 1000;
      if (used > 100) throw new Unmappable('the shares of a multivariate feature add up to more than 100');
      // The control may be one of the options.
      const merged = new Map<string, number>();
      for (const part of [{ variant: name(control), share: 100 - used }, ...shares]) merged.set(part.variant, (merged.get(part.variant) ?? 0) + part.share);
      return { split: weights([...merged].map(([variant, share]) => ({ variant, share }))) };
    }
    return { variant: name(present(state.value) ? state.value : control) };
  };
  const rules: Rule[] = [];
  for (const o of states.overrides) {
    if (o.state.enabled !== states.default.enabled) {
      throw new Unmappable(`it is ${o.state.enabled ? 'on' : 'off'} for the segment '${o.segment}' and ${states.default.enabled ? 'on' : 'off'} otherwise, which here is a different value`);
    }
    rules.push({ name: `segment ${o.segment}`, match: 'all', conditions: [{ attribute: '', operator: 'in_segment', values: [o.segment] }], serve: serveOf(o.state) });
  }
  const fallthrough = serveOf(states.default);
  const type = hint ?? valueType(Object.values(variants));
  remarks.push({ level: 'warning', flag: key, environment, message: 'Enabled and value are separate in Flagsmith. Here the value is served while the flag is on.' });
  return { flag: { ...base, type, variants: typed(variants, type) }, config: { enabled: states.default.enabled, off_variant: null, rules, fallthrough } };
}

function stateOf(raw: Record<string, unknown>): Value {
  const multivariate = list(raw.multivariate_feature_state_values).filter(isObject).map((m) => {
    const option = isObject(m.multivariate_feature_option) ? m.multivariate_feature_option : {};
    return { value: option.value ?? option.string_value, percentage: (decimal(m.percentage_allocation) ?? Number.NaN) };
  });
  if (multivariate.some((m) => !Number.isFinite(m.percentage) || m.percentage < 0)) throw new Unmappable('a share of a multivariate feature is not a number');
  if (multivariate.some((m) => m.value === undefined || m.value === null)) throw new Unmappable('an option of a multivariate feature has no value');
  return { enabled: raw.enabled === true, value: raw.feature_state_value, multivariate };
}

function documentPlan(input: Record<string, unknown>, environment: string): Plan {
  const plan: Plan = { source: 'flagsmith', segments: [], flags: [], remarks: [] };
  const project = isObject(input.project) ? input.project : {};
  // Features that identities override, which would be served more widely here.
  const byIdentity = new Set<string>();
  for (const identity of list(input.identity_overrides).filter(isObject)) {
    for (const f of list(identity.identity_features).filter(isObject)) {
      const feature = isObject(f.feature) ? text(f.feature.name) : text(f.feature_name);
      if (feature) byIdentity.add(feature);
    }
  }
  const segmentStates = new Map<string, { segment: string; priority: number; state: Record<string, unknown> }[]>();
  for (const raw of list(project.segments)) {
    if (!isObject(raw)) continue;
    const name = text(raw.name) || `segment ${String(raw.id ?? plan.segments.length + 1)}`;
    const key = slug(name, `segment-${String(raw.id ?? plan.segments.length + 1)}`);
    try {
      const rule = flatten(raw.rules);
      const segment: PlannedSegment = { key, name, description: text(raw.description), rule };
      plan.segments.push(segment);
      for (const override of list(raw.feature_states).filter(isObject)) {
        const feature = isObject(override.feature) ? text(override.feature.name) : '';
        const segmentLink = isObject(override.feature_segment) ? override.feature_segment : {};
        const priority = Number(segmentLink.priority ?? 0);
        segmentStates.set(feature, [...(segmentStates.get(feature) ?? []), { segment: key, priority, state: override }]);
      }
    } catch (error) {
      if (!(error instanceof Unmappable)) throw error;
      plan.remarks.push({ level: 'skipped', message: `The segment '${name}' is not imported: ${error.message}. Features that it overrides are switched off.` });
      for (const override of list(raw.feature_states).filter(isObject)) {
        const feature = isObject(override.feature) ? text(override.feature.name) : '';
        segmentStates.set(feature, [...(segmentStates.get(feature) ?? []), { segment: '', priority: 0, state: override }]);
      }
    }
  }
  for (const raw of list(input.feature_states)) {
    if (!isObject(raw) || !isObject(raw.feature)) continue;
    const name = text(raw.feature.name);
    const key = flagKey(name);
    if (!key) {
      plan.remarks.push({ level: 'skipped', flag: name, message: 'The name is not a possible key of a flag.' });
      continue;
    }
    try {
      const overrides = (segmentStates.get(name) ?? []).sort((a, b) => a.priority - b.priority);
      if (overrides.some((o) => !o.segment)) throw new Unmappable('a segment that it depends on could not be imported');
      if (byIdentity.has(name)) throw new Unmappable('an identity has an override of it, and identities are not imported');
      const built = build(key, { default: stateOf(raw), overrides: overrides.map((o) => ({ segment: o.segment, state: stateOf(o.state) })) }, plan.remarks, environment);
      plan.flags.push({ ...built.flag, environments: { [environment]: built.config } });
    } catch (error) {
      if (!(error instanceof Unmappable)) throw error;
      plan.remarks.push({ level: 'review', flag: key, environment, message: `Switched off: ${error.message}.` });
      const options = (state: Record<string, unknown>) => list(state.multivariate_feature_state_values).filter(isObject).map((m) => (isObject(m.multivariate_feature_option) ? (m.multivariate_feature_option.value ?? m.multivariate_feature_option.string_value) : undefined));
      const overriding = (segmentStates.get(name) ?? []).map((o) => o.state).filter(isObject);
      const overridden = overriding.flatMap((state) => [state.feature_state_value, ...options(state)]);
      const kept = stopped(key, raw.feature_state_value, options(raw), overridden, false);
      plan.flags.push({ ...kept, environments: { [environment]: nothing(kept) } });
    }
  }
  return plan;
}

/** The export of the user interface: a list of features of one environment. */
function exportPlan(input: unknown[], environment: string): Plan {
  const plan: Plan = { source: 'flagsmith', segments: [], flags: [], remarks: [] };
  for (const raw of input) {
    if (!isObject(raw)) continue;
    const name = text(raw.name);
    const key = flagKey(name);
    if (!key) {
      plan.remarks.push({ level: 'skipped', flag: name, message: 'The name is not a possible key of a flag.' });
      continue;
    }
    try {
      const value = raw.value ?? raw.initial_value;
      const multivariate = list(raw.multivariate).filter(isObject).map((m) => ({ value: m.value, percentage: (decimal(m.percentage_allocation) ?? Number.NaN) }));
      const integer = raw.type === 'int';
      if (integer && (value === null || value === undefined || value === '')) throw new Unmappable('an integer has no value');
      if (integer && typeof value === 'string' && decimal(value) === undefined) throw new Unmappable(`'${value}' is not a number`);
      const number = integer && typeof value === 'string' ? decimal(value) : value;
      if (typeof number === 'number' && !Number.isFinite(number)) throw new Unmappable(`'${String(value)}' is not a number`);
      if (integer) {
        for (const m of multivariate) {
          const n = decimal(m.value);
          if (n === undefined) throw new Unmappable(`an option '${String(m.value)}' is not a number`);
          m.value = n;
        }
      }
      if (multivariate.some((m) => m.value === undefined || m.value === null)) throw new Unmappable('an option of a multivariate feature has no value');
      const state: Value = { enabled: raw.enabled === true, value: number, multivariate };
      const built = build(key, { default: state, overrides: [] }, plan.remarks, environment, integer ? 'number' : undefined);
      plan.flags.push({ ...built.flag, environments: { [environment]: built.config } });
    } catch (error) {
      if (!(error instanceof Unmappable)) throw error;
      plan.remarks.push({ level: 'review', flag: key, environment, message: `Switched off: ${error.message}.` });
      const options = list(raw.multivariate).filter(isObject).map((m) => m.value);
      const kept = stopped(key, raw.value ?? raw.initial_value, options, [], raw.type === 'int');
      plan.flags.push({ ...kept, environments: { [environment]: nothing(kept) } });
    }
  }
  return plan;
}

/**
 * `input` is the environment document, or the export of the user interface, which
 * is a list of the features of one environment. The environment is named by `environment`.
 */
export function fromFlagsmith(input: unknown, environment: string): Plan {
  let plan: Plan;
  if (Array.isArray(input)) plan = exportPlan(input, environment);
  else if (isObject(input) && Array.isArray(input.feature_states)) plan = documentPlan(input, environment);
  else throw new Error('This is not an export of Flagsmith: expected the environment document or the list of the export.');
  if (plan.flags.length > 0) {
    plan.remarks.unshift({ level: 'info', message: `All of it is for the environment '${environment}'. Identities and their overrides are not in these files, and are not imported.` });
  }
  return plan;
}
