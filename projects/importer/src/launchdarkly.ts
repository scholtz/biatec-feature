import {
  type Condition,
  type Config,
  type FlagType,
  type Matcher,
  type Plan,
  type PlannedFlag,
  type Remark,
  type Rule,
  type Serve,
  Unmappable,
  disabled,
  guarded,
  isoTime,
  flagKey,
  isObject,
  list,
  slug,
  text,
} from './plan.js';

const OPERATORS: Record<string, string> = {
  in: 'one_of',
  endsWith: 'ends_with',
  startsWith: 'starts_with',
  contains: 'contains',
  lessThan: 'less_than',
  lessThanOrEqual: 'less_or_equal',
  greaterThan: 'greater_than',
  greaterThanOrEqual: 'greater_or_equal',
  before: 'before',
  after: 'after',
  semVerEqual: 'semver_equal',
  semVerLessThan: 'semver_less',
  semVerGreaterThan: 'semver_greater',
  segmentMatch: 'in_segment',
};

/** What `negate` turns an operator into. */
const NEGATED: Record<string, string> = {
  one_of: 'not_one_of',
  contains: 'not_contains',
  greater_than: 'less_or_equal',
  greater_or_equal: 'less_than',
  less_than: 'greater_or_equal',
  less_or_equal: 'greater_than',
  in_segment: 'not_in_segment',
  semver_less: 'semver_greater_or_equal',
  semver_greater: 'semver_less_or_equal',
};

const NUMERIC = new Set(['less_than', 'less_or_equal', 'greater_than', 'greater_or_equal']);

interface Context {
  remarks: Remark[];
  segments: Map<string, string>;
}

function user(kind: unknown): boolean {
  return kind === undefined || kind === null || kind === 'user';
}

function clause(raw: unknown, context: Context): Condition {
  if (!isObject(raw)) throw new Unmappable('a clause is not an object');
  if (!user(raw.contextKind)) throw new Unmappable(`it targets the context kind '${String(raw.contextKind)}'`);
  const op = text(raw.op);
  let operator = OPERATORS[op];
  if (!operator) throw new Unmappable(`the operator '${op}' has no equivalent`);
  let values = list(raw.values);
  if (values.length === 0) throw new Unmappable('a clause has no values');
  let name = text(raw.attribute);
  if (operator === 'in_segment') {
    const keys = values.map((v) => context.segments.get(String(v)));
    if (keys.some((k) => !k)) throw new Unmappable('it uses a segment that is not in the files that were given');
    values = keys;
    name = '';
  } else {
    if (!name) throw new Unmappable('a clause has no attribute');
    // LaunchDarkly's key of the user is the targeting key.
    if (name === 'key') name = 'targetingKey';
    if (operator === 'before' || operator === 'after') values = values.map(isoTime);
    if (NUMERIC.has(operator) && values.some((v) => typeof v !== 'number')) throw new Unmappable(`a clause on '${name}' compares with something that is not a number`);
    if (operator !== 'one_of' && !NUMERIC.has(operator) && operator !== 'before' && operator !== 'after' && values.some((v) => typeof v !== 'string')) {
      throw new Unmappable(`a clause on '${name}' has values that are not text`);
    }
  }
  if (raw.negate === true) {
    const negated = NEGATED[operator];
    if (!negated) throw new Unmappable(`a negated '${op}' has no equivalent`);
    operator = negated;
    // The opposite comparison holds for any of the values, and a negation of alternatives holds for all of them.
    if (values.length > 1 && !['not_one_of', 'not_contains', 'not_in_segment', 'not_starts_with', 'not_ends_with'].includes(operator)) {
      throw new Unmappable(`a negated '${op}' on '${name}' has several values, which has no equivalent`);
    }
  }
  return { attribute: name, operator, values };
}

function matcher(clauses: unknown[], context: Context): Matcher {
  if (clauses.length === 0) throw new Unmappable('a rule has no clauses');
  return guarded('all', clauses.map((c) => clause(c, context)));
}

function serve(raw: unknown, names: string[], context: Context): Serve {
  if (!isObject(raw)) throw new Unmappable('it does not say what to serve');
  if (typeof raw.variation === 'number') {
    const variant = names[raw.variation];
    if (variant === undefined) throw new Unmappable(`variation ${raw.variation} does not exist`);
    return { variant };
  }
  const rollout = raw.rollout;
  if (!isObject(rollout)) throw new Unmappable('it has neither a variation nor a rollout');
  if (!user(rollout.contextKind)) throw new Unmappable(`a rollout is by the context kind '${String(rollout.contextKind)}'`);
  const split = list(rollout.variations).map((v) => {
    if (!isObject(v) || typeof v.variation !== 'number' || typeof v.weight !== 'number') throw new Unmappable('a rollout is not readable');
    const variant = names[v.variation];
    if (variant === undefined) throw new Unmappable(`variation ${v.variation} does not exist`);
    if (!Number.isInteger(v.weight) || v.weight < 0) throw new Unmappable('a weight of a rollout is not a whole number');
    return { variant, weight: v.weight };
  });
  const total = split.reduce((sum, p) => sum + p.weight, 0);
  if (split.length === 0 || total <= 0 || total > 100_000) throw new Unmappable('the weights of a rollout are not usable');
  // LaunchDarkly gives what is missing to the last one.
  const last = split[split.length - 1];
  if (last) last.weight += 100_000 - total;
  if (rollout.kind === 'experiment') context.remarks.push({ level: 'warning', message: 'An experiment is imported as a plain percentage rollout.' });
  const by = text(rollout.bucketBy);
  return by && by !== 'key' ? { split, bucket_by: by } : { split };
}

/** Names of variations from `variations[]`, and the type of the flag. */
function variations(raw: Record<string, unknown>): { names: string[]; values: unknown[]; type: FlagType } {
  const values = list(raw.variations).map((v) => (isObject(v) ? v.value : undefined));
  if (values.length === 0) throw new Error('it has no variations');
  const types = new Set(values.map((v) => (v === null || v === undefined ? 'none' : Array.isArray(v) ? 'list' : typeof v)));
  const [only] = [...types];
  if (types.size !== 1 || !only || !['boolean', 'string', 'number', 'object'].includes(only)) {
    throw new Error('its variations have different types, or none that is possible');
  }
  const taken = new Set<string>();
  const names = list(raw.variations).map((v, i) => {
    const wanted = isObject(v) && typeof v.name === 'string' ? slug(v.name, `variation-${i}`) : `variation-${i}`;
    let name = wanted;
    for (let n = 2; taken.has(name); n++) name = `${wanted}-${n}`;
    taken.add(name);
    return name;
  });
  if (only === 'boolean' && values.length === 2 && values[0] === true && values[1] === false) names.splice(0, 2, 'on', 'off');
  if (names.some((n) => n === 'on' || n === 'off') && !(names[0] === 'on' && names[1] === 'off' && values[0] === true && values[1] === false)) {
    // The names are for true and false, and must not be for something else.
    for (const [i, n] of names.entries()) if (n === 'on' || n === 'off') names[i] = `${n}-${i}`;
  }
  return { names, values, type: only as FlagType };
}

function usesSegments(config: Config): boolean {
  return config.rules.some((r) => r.conditions.some((c) => c.operator === 'in_segment' || c.operator === 'not_in_segment'));
}

function configure(raw: Record<string, unknown>, names: string[], context: Context): Config {
  const off = typeof raw.offVariation === 'number' ? names[raw.offVariation] : undefined;
  if (raw.on !== true) {
    if (list(raw.rules).length > 0 || list(raw.targets).length > 0) context.remarks.push({ level: 'info', message: 'it is off, and its targets and rules are not imported' });
    // Without an off variation applications get their own default.
    return { enabled: false, off_variant: off ?? null, rules: [], fallthrough: { variant: off ?? null } };
  }
  if (list(raw.prerequisites).length > 0) throw new Unmappable('it has prerequisites');
  const rules: Rule[] = [];
  for (const target of [...list(raw.targets), ...list(raw.contextTargets)]) {
    if (!isObject(target)) continue;
    if (!user(target.contextKind)) throw new Unmappable(`it has individual targets of the context kind '${String(target.contextKind)}'`);
    const values = list(target.values).map(String);
    const variant = typeof target.variation === 'number' ? names[target.variation] : undefined;
    if (variant === undefined) throw new Unmappable('an individual target has no variation');
    if (values.length > 0) {
      rules.push({ name: 'individual targets', match: 'all', conditions: [{ attribute: 'targetingKey', operator: 'one_of', values }], serve: { variant } });
    }
  }
  for (const [i, rule] of list(raw.rules).entries()) {
    if (!isObject(rule)) throw new Unmappable('a rule is not an object');
    const matched = matcher(list(rule.clauses), context);
    const served = serve(rule, names, context);
    // A person without the attribute of a rollout is in the first variation in LaunchDarkly.
    if ('bucket_by' in served && served.bucket_by && matched.match === 'all') {
      const first = served.split.find((p) => p.weight > 0)?.variant;
      if (first) {
        rules.push({
          name: `${text(rule.description) || `rule ${i + 1}`} (without ${served.bucket_by})`,
          match: 'all',
          conditions: [...matched.conditions, { attribute: served.bucket_by, operator: 'not_exists', values: [] }],
          serve: { variant: first },
        });
      }
      matched.conditions.push({ attribute: served.bucket_by, operator: 'exists', values: [] });
    }
    rules.push({ name: text(rule.description) || `rule ${i + 1}`, ...matched, serve: served });
  }
  const fallthrough = serve(raw.fallthrough, names, context);
  if ('bucket_by' in fallthrough && fallthrough.bucket_by) throw new Unmappable(`the default rule rolls out by the attribute '${fallthrough.bucket_by}', which people may not have`);
  return { enabled: true, off_variant: off ?? null, rules, fallthrough };
}

/** Segments given as a list, from one environment. */
function segments(input: unknown[], plan: Plan, keys: Map<string, string>): void {
  for (const raw of input) {
    if (!isObject(raw)) continue;
    const key = text(raw.key);
    const name = text(raw.name) || key;
    const own = slug(key, '');
    const problem = (message: string) => plan.remarks.push({ level: 'skipped', message: `The segment '${key}' is not imported: ${message}.` });
    if (!own) {
      problem('its key is not possible here');
      continue;
    }
    if (raw.unbounded === true) {
      problem('it is a big segment, whose members are not in the export');
      continue;
    }
    if (list(raw.excluded).length > 0 || list(raw.excludedContexts).length > 0) {
      problem('it excludes members, which a segment here cannot do');
      continue;
    }
    if (list(raw.includedContexts).some((c) => isObject(c) && !user(c.contextKind) && list(c.values).length > 0)) {
      problem('it includes members of other context kinds');
      continue;
    }
    const rules = list(raw.rules).filter(isObject);
    const included = [
      ...list(raw.included).map(String),
      ...list(raw.includedContexts).flatMap((c) => (isObject(c) && user(c.contextKind) ? list(c.values).map(String) : [])),
    ];
    try {
      if (rules.some((r) => r.weight !== undefined && r.weight !== null && r.weight !== 100_000)) throw new Unmappable('a rule takes only a share of the users');
      const context: Context = { remarks: plan.remarks, segments: keys };
      let rule: Matcher;
      if (included.length === 0 && rules.length === 1) {
        rule = matcher(list(rules[0]?.clauses), context);
      } else {
        const conditions: Condition[] = [];
        if (included.length > 0) conditions.push({ attribute: 'targetingKey', operator: 'one_of', values: included });
        for (const r of rules) {
          const clauses = list(r.clauses);
          if (clauses.length !== 1) throw new Unmappable('it combines members and rules with several clauses');
          conditions.push(clause(clauses[0], context));
        }
        if (conditions.length === 0) throw new Unmappable('it has no members and no rules');
        rule = guarded('any', conditions);
      }
      if (rule.conditions.some((c) => c.operator === 'in_segment' || c.operator === 'not_in_segment')) throw new Unmappable('it refers to another segment');
      plan.segments.push({ key: own, name, description: text(raw.description), rule });
      keys.set(key, own);
    } catch (error) {
      if (!(error instanceof Unmappable)) throw error;
      problem(error.message);
    }
  }
}

/**
 * `input` is a flag, a list of flags, the answer of the list endpoint (`items`), or an
 * object `{ flags, segments }` where `segments` is a list of segments of one environment.
 */
export function fromLaunchDarkly(input: unknown, segmentsEnvironment?: string): Plan {
  let flags: unknown[];
  let segmentList: unknown[] = [];
  if (Array.isArray(input)) flags = input;
  else if (isObject(input) && Array.isArray(input.items)) flags = input.items;
  else if (isObject(input) && Array.isArray(input.flags)) {
    flags = input.flags;
    segmentList = list(input.segments);
  } else if (isObject(input) && typeof input.key === 'string' && Array.isArray(input.variations)) flags = [input];
  else throw new Error('This is not flags of LaunchDarkly: expected a list, `items`, or `flags`.');

  const plan: Plan = { source: 'launchdarkly', segments: [], flags: [], remarks: [] };
  const keys = new Map<string, string>();
  segments(segmentList, plan, keys);

  // With one environment in all flags, the segments are of that one.
  const allEnvironments = new Set(flags.flatMap((f) => (isObject(f) && isObject(f.environments) ? Object.keys(f.environments) : [])));
  const segmentsOf = segmentsEnvironment ?? (allEnvironments.size === 1 ? [...allEnvironments][0] : undefined);

  for (const raw of flags) {
    if (!isObject(raw)) continue;
    const name = text(raw.key);
    const key = flagKey(name);
    if (!key) {
      plan.remarks.push({ level: 'skipped', flag: name, message: 'The key is not a possible key of a flag.' });
      continue;
    }
    if (raw.archived === true) {
      plan.remarks.push({ level: 'skipped', flag: key, message: 'It is archived.' });
      continue;
    }
    let parsed;
    try {
      parsed = variations(raw);
    } catch (error) {
      plan.remarks.push({ level: 'skipped', flag: key, message: `${(error as Error).message}.` });
      continue;
    }
    const flag: PlannedFlag = {
      key,
      type: parsed.type,
      kind: raw.temporary === false ? 'ops' : 'release',
      description: text(raw.description) || text(raw.name),
      tags: list(raw.tags).filter((t): t is string => typeof t === 'string').slice(0, 20),
      environments: {},
    };
    const onOff = parsed.type === 'boolean' && parsed.names[0] === 'on' && parsed.names[1] === 'off' && parsed.values[0] === true && parsed.values[1] === false;
    if (!onOff) flag.variants = Object.fromEntries(parsed.names.map((n, i) => [n, parsed.values[i]]));
    const environments = isObject(raw.environments) ? raw.environments : {};
    if (Object.keys(environments).length === 0) {
      plan.remarks.push({ level: 'review', flag: key, message: 'There are no environments in the data. Fetch the flag with `?env=...`.' });
    }
    for (const [env, config] of Object.entries(environments)) {
      if (!isObject(config)) continue;
      const local: Remark[] = [];
      try {
        flag.environments[env] = configure(config, parsed.names, { remarks: local, segments: keys });
        // Segments are per environment in LaunchDarkly, and the file is of one.
        if (env !== segmentsOf && usesSegments(flag.environments[env])) {
          throw new Unmappable(
            segmentsOf === undefined
              ? 'it uses segments, and it is not known which environment they are from (--segments-environment)'
              : `it uses segments, and the segments are those of '${segmentsOf}'`,
          );
        }
      } catch (error) {
        if (!(error instanceof Unmappable)) throw error;
        // Without an off variation applications get their own default, and not the first variation.
        const off = typeof config.offVariation === 'number' ? parsed.names[config.offVariation] : undefined;
        flag.environments[env] = off ? disabled(off) : { enabled: false, off_variant: null, rules: [], fallthrough: { variant: null } };
        local.push({ level: 'review', message: `Switched off: ${error.message}.` });
      }
      plan.remarks.push(...local.map((r) => ({ ...r, flag: key, environment: env })));
    }
    plan.flags.push(flag);
  }
  if (plan.flags.length > 0) {
    plan.remarks.unshift({
      level: 'info',
      message: 'Percentages are kept, but users are put into groups by another algorithm than in LaunchDarkly. Other users than before are in a rollout. The attribute `key` is read from the targeting key.',
    });
  }
  return plan;
}
