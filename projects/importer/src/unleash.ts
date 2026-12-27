import {
  type Condition,
  type Config,
  type FlagKind,
  type Matcher,
  type Plan,
  type PlannedFlag,
  type PlannedSegment,
  type Remark,
  type Rule,
  Unmappable,
  decimal,
  isoTime,
  disabled,
  flagKey,
  isObject,
  list,
  slug,
  text,
  weights,
} from './plan.js';

const KINDS: Record<string, FlagKind> = {
  release: 'release',
  experiment: 'experiment',
  operational: 'ops',
  'kill-switch': 'ops',
  permission: 'permission',
};

/** Unleash reads these from the context of the application. */
const ATTRIBUTES: Record<string, string> = { userId: 'targetingKey' };

const OPERATORS: Record<string, string> = {
  IN: 'one_of',
  NOT_IN: 'not_one_of',
  STR_ENDS_WITH: 'ends_with',
  STR_STARTS_WITH: 'starts_with',
  STR_CONTAINS: 'contains',
  NUM_EQ: 'one_of',
  NUM_GT: 'greater_than',
  NUM_GTE: 'greater_or_equal',
  NUM_LT: 'less_than',
  NUM_LTE: 'less_or_equal',
  DATE_AFTER: 'after',
  DATE_BEFORE: 'before',
  SEMVER_EQ: 'semver_equal',
  SEMVER_GT: 'semver_greater',
  SEMVER_GTE: 'semver_greater_or_equal',
  SEMVER_LT: 'semver_less',
  SEMVER_LTE: 'semver_less_or_equal',
};

/** What `inverted` turns an operator into, where that holds also for a missing attribute. A number that is missing is not compared in the other direction. */
const INVERSE: Record<string, string> = {
  one_of: 'not_one_of',
  not_one_of: 'one_of',
  contains: 'not_contains',
};

const NUMERIC = new Set(['NUM_EQ', 'NUM_GT', 'NUM_GTE', 'NUM_LT', 'NUM_LTE']);

export function attribute(name: string): string {
  return ATTRIBUTES[name] ?? name;
}

function constraint(raw: unknown): Condition {
  if (!isObject(raw)) throw new Unmappable('a constraint is not an object');
  const name = text(raw.contextName);
  const unleash = text(raw.operator);
  // Unleash fills these in itself, and an application of OpenFeature does not send them.
  if (['currentTime', 'appName', 'environment'].includes(name)) throw new Unmappable(`the field '${name}' is filled in by Unleash and is not in the context here`);
  let operator = OPERATORS[unleash];
  if (!name || !operator) throw new Unmappable(`the operator ${unleash || '(none)'} has no equivalent`);
  if (raw.caseInsensitive === true && !NUMERIC.has(unleash) && !unleash.startsWith('DATE') && !unleash.startsWith('SEMVER')) {
    throw new Unmappable(`'${name}' is compared without regard to case, which is not possible here`);
  }
  let values: unknown[] = list(raw.values).map(String);
  if (typeof raw.value === 'string' && values.length === 0) values = [raw.value];
  if (values.length === 0) throw new Unmappable(`a constraint on '${name}' has no values`);
  if (NUMERIC.has(unleash)) {
    if (values.some((v) => String(v).trim() === '')) throw new Unmappable(`a constraint on '${name}' has an empty value`);
    values = values.map((v) => decimal(String(v).trim()) ?? Number.NaN);
    if (values.some((v) => !Number.isFinite(v))) throw new Unmappable(`a constraint on '${name}' has a value that is not a number`);
  }
  if (operator === 'after' || operator === 'before') values = values.map(isoTime);
  if (raw.inverted === true) {
    const inverse = INVERSE[operator];
    if (!inverse) throw new Unmappable(`the inverted operator ${unleash} on '${name}' has no equivalent`);
    operator = inverse;
  }
  return { attribute: attribute(name), operator, values };
}

interface Context {
  remarks: Remark[];
  /** Segments of the export that have their constraints, by id. */
  segments: Map<number, string>;
  /** Ids of segments by the id of the strategy, from the list of links in the export. */
  links: Map<string, number[]>;
}

/** A strategy as a rule that serves `on`, and the share of users that it takes. */
function strategy(raw: Record<string, unknown>, context: Context): { rule: Rule; partial: boolean } | null {
  // The export names it `strategyName`, the API `name`.
  const name = text(raw.strategyName) || text(raw.name);
  const parameters = isObject(raw.parameters) ? raw.parameters : {};
  const conditions: Condition[] = list(raw.constraints).map(constraint);
  // The segments are in the strategy, or in a list of links of the export.
  const linked = typeof raw.id === 'string' || typeof raw.id === 'number' ? (context.links.get(String(raw.id)) ?? []) : [];
  for (const id of [...list(raw.segments), ...linked]) {
    const key = typeof id === 'number' ? context.segments.get(id) : undefined;
    if (!key) throw new Unmappable(`it uses a segment whose rules are not in the export (id ${String(id)})`);
    conditions.push({ attribute: '', operator: 'in_segment', values: [key] });
  }
  const make = (extra: Condition[], serve: Rule['serve'], partial: boolean) => ({
    rule: { name: text(raw.title) || name, match: 'all' as const, conditions: [...conditions, ...extra], serve },
    partial,
  });
  const on = { variant: 'on' };
  switch (name) {
    case 'default':
      return make([], on, false);
    case 'flexibleRollout': {
      const rollout = decimal(parameters.rollout) ?? Number.NaN;
      if (!Number.isFinite(rollout) || rollout < 0 || rollout > 100) throw new Unmappable('the percentage of a gradual rollout is not a number from 0 to 100');
      if (rollout === 0) return null;
      const stickiness = text(parameters.stickiness) || 'default';
      const bucket = stickiness === 'default' || stickiness === 'random' ? undefined : attribute(stickiness);
      // Everybody with the attribute, and only they.
      if (rollout === 100) return make(bucket ? [{ attribute: bucket, operator: 'exists', values: [] }] : [], on, false);
      if (stickiness === 'random') {
        context.remarks.push({ level: 'warning', message: "'random' stickiness is not possible, users are kept together by their targeting key" });
      }
      const split = weights([{ variant: 'on', share: rollout }, { variant: 'off', share: 100 - rollout }]);
      // Somebody without the attribute is not in the rollout in Unleash, and would be put in by the targeting key here.
      return make(bucket ? [{ attribute: bucket, operator: 'exists', values: [] }] : [], bucket ? { split, bucket_by: bucket } : { split }, true);
    }
    case 'userWithId': {
      const ids = text(parameters.userIds).split(',').map((id) => id.trim()).filter(Boolean);
      if (ids.length === 0) return null;
      return make([{ attribute: 'targetingKey', operator: 'one_of', values: ids }], on, false);
    }
    case 'applicationHostname': {
      const hosts = text(parameters.hostNames).split(',').map((h) => h.trim()).filter(Boolean);
      if (hosts.length === 0) return null;
      // Unleash reads the name of the host from the SDK, and an application of OpenFeature does not send it.
      throw new Unmappable('it is limited to hosts, which is not in the context of an application here');
    }
    case 'remoteAddress': {
      const ips = text(parameters.IPs).split(',').map((h) => h.trim()).filter(Boolean);
      if (ips.length === 0) return null;
      if (ips.some((ip) => ip.includes('/') || ip.includes('-'))) throw new Unmappable('it has ranges of addresses');
      return make([{ attribute: 'remoteAddress', operator: 'one_of', values: ips }], on, false);
    }
    default:
      throw new Unmappable(`the strategy '${name}' has no equivalent`);
  }
}

/**
 * The strategies of Unleash are alternatives: the flag is on if any one holds. Rules here
 * stop at the first match, so a strategy that takes only a share of the users can only be
 * the last one. Otherwise users that it leaves out would not reach the next one.
 */
function configure(enabled: boolean, strategies: Record<string, unknown>[], context: Context): Config {
  if (!enabled) {
    if (strategies.length > 0) context.remarks.push({ level: 'info', message: `it is off, and its ${strategies.length} strategies are not imported` });
    return disabled('off');
  }
  const active = strategies.filter((s) => s.disabled !== true);
  active.sort((a, b) => Number(a.sortOrder ?? 0) - Number(b.sortOrder ?? 0));
  const rules: { rule: Rule; partial: boolean }[] = [];
  for (const raw of active) {
    const one = strategy(raw, context);
    if (one) rules.push(one);
    else context.remarks.push({ level: 'warning', message: `the strategy '${text(raw.strategyName) || text(raw.name)}' takes nobody, and is not imported` });
  }
  rules.sort((a, b) => Number(a.partial) - Number(b.partial));
  if (rules.filter((r) => r.partial).length > 1) {
    throw new Unmappable('it has several strategies that take only a share of the users, and one of them would shadow the others');
  }
  // A strategy without conditions takes everybody who is not taken before, which is what the default is for.
  const open = rules.findIndex((r) => r.rule.conditions.length === 0);
  if (open >= 0) {
    const [everybody] = rules.splice(open);
    if (everybody) return { enabled: true, off_variant: 'off', rules: rules.map((r) => r.rule), fallthrough: everybody.rule.serve };
  }
  if (strategies.length > 0 && active.length === 0) {
    context.remarks.push({ level: 'warning', message: 'all its strategies are switched off, and so it is off for everybody here' });
    return disabled('off');
  }
  if (active.length === 0) {
    context.remarks.push({ level: 'info', message: 'it has no strategies, and Unleash then turns it on for everybody; so does the import' });
    return { enabled: true, off_variant: 'off', rules: [], fallthrough: { variant: 'on' } };
  }
  return { enabled: true, off_variant: 'off', rules: rules.map((r) => r.rule), fallthrough: { variant: 'off' } };
}

function segmentRule(raw: Record<string, unknown>): Matcher {
  const conditions = list(raw.constraints).map(constraint);
  if (conditions.length === 0) throw new Unmappable('it has no constraints');
  return { match: 'all', conditions };
}

export function fromUnleash(input: unknown): Plan {
  if (!isObject(input) || !Array.isArray(input.features)) throw new Error('This is not an export of Unleash: there is no list `features`.');
  const remarks: Remark[] = [];
  const plan: Plan = { source: 'unleash', segments: [], flags: [], remarks };

  const segmentIds = new Map<number, string>();
  for (const raw of list(input.segments)) {
    if (!isObject(raw) || typeof raw.id !== 'number') continue;
    const name = text(raw.name) || `segment ${raw.id}`;
    const key = slug(name, `segment-${raw.id}`);
    if (!Array.isArray(raw.constraints)) {
      remarks.push({ level: 'warning', message: `The segment '${name}' is only a name in this export. Strategies that use it are imported switched off.` });
      continue;
    }
    try {
      const segment: PlannedSegment = { key, name, description: text(raw.description), rule: segmentRule(raw) };
      plan.segments.push(segment);
      segmentIds.set(raw.id, key);
    } catch (error) {
      remarks.push({ level: 'skipped', message: `The segment '${name}' is not imported: ${(error as Error).message}.` });
    }
  }

  const environmentsOf = new Map<string, Record<string, unknown>[]>();
  for (const raw of list(input.featureEnvironments)) {
    if (!isObject(raw)) continue;
    const name = text(raw.featureName) || text(raw.name);
    if (!name) continue;
    environmentsOf.set(name, [...(environmentsOf.get(name) ?? []), raw]);
  }
  const links = new Map<string, number[]>();
  for (const raw of list(input.featureStrategySegments)) {
    if (!isObject(raw) || typeof raw.segmentId !== 'number') continue;
    const id = String(raw.featureStrategyId ?? '');
    links.set(id, [...(links.get(id) ?? []), raw.segmentId]);
  }
  const strategiesOf = new Map<string, Record<string, unknown>[]>();
  for (const raw of list(input.featureStrategies)) {
    if (!isObject(raw)) continue;
    const name = text(raw.featureName);
    strategiesOf.set(name, [...(strategiesOf.get(name) ?? []), raw]);
  }

  // Flags that only apply when a parent flag does.
  const children = new Set<string>();
  for (const d of [...list(input.dependencies), ...list(input.featureDependencies)]) {
    if (!isObject(d)) continue;
    const child = text(d.child) || text(d.feature) || text(d.childFeature);
    if (child) children.add(child);
  }
  const tagsOf = new Map<string, string[]>();
  for (const t of list(input.featureTags)) {
    if (isObject(t) && typeof t.featureName === 'string' && typeof t.tagValue === 'string') tagsOf.set(t.featureName, [...(tagsOf.get(t.featureName) ?? []), t.tagValue]);
  }

  for (const raw of input.features) {
    if (!isObject(raw)) continue;
    const name = text(raw.name);
    const key = flagKey(name);
    if (!key) {
      remarks.push({ level: 'skipped', flag: name, message: 'The name is not a possible key of a flag.' });
      continue;
    }
    if (raw.archived === true) {
      remarks.push({ level: 'skipped', flag: key, message: 'It is archived.' });
      continue;
    }
    const type = text(raw.type);
    if (type && !(type in KINDS)) remarks.push({ level: 'info', flag: key, message: `The type '${type}' is imported as a release flag.` });
    const flag: PlannedFlag = {
      key,
      type: 'boolean',
      kind: KINDS[type] ?? 'release',
      description: text(raw.description),
      tags: (tagsOf.get(name) ?? []).slice(0, 20),
      environments: {},
    };
    const environments = environmentsOf.get(name) ?? [];
    const strategies = strategiesOf.get(name) ?? [];
    const dependent = children.has(name) || list(raw.dependencies).length > 0;
    if (environments.length === 0) {
      remarks.push({ level: 'review', flag: key, message: 'The export says nothing about its environments, so it has no configuration.' });
    }
    for (const environment of environments) {
      const env = text(environment.environment);
      if (!env) {
        remarks.push({ level: 'review', flag: key, message: 'An environment of the flag has no name.' });
        continue;
      }
      const local: Remark[] = [];
      const context: Context = { remarks: local, segments: segmentIds, links };
      try {
        let own = list(environment.strategies).filter(isObject);
        if (own.length === 0) own = strategies.filter((s) => text(s.environment) === env);
        // The export of a project has no environment in its strategies.
        if (own.length === 0 && strategies.some((s) => !text(s.environment))) {
          if (environments.length !== 1 && environment.enabled === true) {
            throw new Unmappable('the export does not say which environment its strategies belong to');
          }
          own = environments.length === 1 ? strategies.filter((s) => !text(s.environment)) : [];
        }
        if (dependent && environment.enabled === true) throw new Unmappable('it depends on a parent flag, which is not imported as a condition');
        // Without a list of strategies in the export it is not known that there are none.
        if (environment.enabled === true && own.length === 0 && !Array.isArray(environment.strategies) && !Array.isArray(input.featureStrategies)) {
          throw new Unmappable('the export has no strategies, so it is not known whether the flag has rules');
        }
        flag.environments[env] = configure(environment.enabled === true, own, context);
      } catch (error) {
        if (!(error instanceof Unmappable)) throw error;
        flag.environments[env] = disabled('off');
        local.push({ level: 'review', message: `Switched off: ${error.message}.` });
      }
      remarks.push(...local.map((r) => ({ ...r, flag: key, environment: env })));
      const variants = list(environment.variants).length;
      if (variants > 0) {
        remarks.push({ level: 'warning', flag: key, environment: env, message: `Its ${variants} variants are not imported. A flag here serves one value.` });
      }
    }
    plan.flags.push(flag);
  }
  if (plan.flags.length > 0) {
    remarks.unshift({
      level: 'info',
      message: 'Percentages are kept, but users are put into groups by another algorithm than in Unleash. Other users than before are in a rollout. `userId` is read from the targeting key.',
    });
  }
  return plan;
}
