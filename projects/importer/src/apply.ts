import type { Plan, PlannedFlag } from './plan.js';

export interface Target {
  /** Address of the control plane, for example `https://feature.example.com`. */
  baseUrl: string;
  /** An API token with the role editor, or more if an environment needs it. */
  token: string;
  project: string;
}

export interface Options {
  /** Environment in the export to environment here. Environments that are not in it keep their name. */
  environments?: Record<string, string>;
  /** Do not change anything, only look. */
  dryRun?: boolean;
  fetch?: typeof fetch;
}

export interface Outcome {
  segments: { created: string[]; existing: string[]; failed: string[] };
  flags: { created: string[]; existing: string[]; failed: string[] };
  /** Configurations that could not be set, with the reason. */
  configurations: { flag: string; environment: string; problem: string }[];
}

class Refused extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

function client(target: Target, send: typeof fetch, scope: 'project' | 'installation' = 'project') {
  const url = new URL(target.baseUrl);
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && local)) {
    throw new Error('The address has to start with https://. The token would be sent as it is.');
  }
  const root = `${target.baseUrl.replace(/\/$/, '')}/api/v1`;
  const base = scope === 'project' ? `${root}/projects/${encodeURIComponent(target.project)}` : root;
  return async (method: string, path: string, body?: unknown): Promise<unknown> => {
    const response = await send(base + path, {
      method,
      headers: { Authorization: `Bearer ${target.token}`, 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      redirect: 'error',
      signal: AbortSignal.timeout(30_000),
    });
    const answer = await response.text();
    let parsed: unknown;
    try {
      parsed = answer ? JSON.parse(answer) : undefined;
    } catch {
      parsed = undefined;
    }
    if (response.ok && answer && parsed === undefined) {
      throw new Error('The address does not look like the API of Biatec Feature: the answer is not JSON.');
    }
    if (!response.ok) {
      const error = (parsed as { error?: { code?: string; message?: string } } | undefined)?.error;
      throw new Refused(response.status, error?.code ?? '', error?.message ?? `HTTP ${response.status}`);
    }
    return parsed;
  };
}

function created(flag: PlannedFlag) {
  return {
    key: flag.key,
    type: flag.type,
    kind: flag.kind,
    description: Array.from(flag.description).slice(0, 1000).join(''),
    tags: flag.tags,
    ...(flag.variants ? { variants: flag.variants } : {}),
  };
}

/** The same with the keys in order, so that the order in which the server writes them does not matter. */
function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) => (a < b ? -1 : 1));
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonical(v)}`).join(',')}}`;
  }
  return JSON.stringify(value);
}

/** Keys of the segments that a flag refers to. */
function usedSegments(flag: PlannedFlag): string[] {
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

/** Creates what is not there yet. Nothing that exists is changed. */
export async function apply(plan: Plan, target: Target, options: Options = {}): Promise<Outcome> {
  const call = client(target, options.fetch ?? fetch);
  const outcome: Outcome = {
    segments: { created: [], existing: [], failed: [] },
    flags: { created: [], existing: [], failed: [] },
    configurations: [],
  };
  const dry = options.dryRun === true;
  // An environment that is not there would leave every flag without its configuration, and what exists is not completed.
  const wanted = new Map<string, string>();
  for (const flag of plan.flags) {
    for (const source of Object.keys(flag.environments)) {
      const environment = options.environments?.[source] ?? source;
      const other = wanted.get(environment);
      if (other !== undefined && other !== source) {
        throw new Error(`The environments '${other}' and '${source}' of the export would both be written to '${environment}'. Change --map.`);
      }
      wanted.set(environment, source);
    }
  }
  if (wanted.size > 0) {
    const environments = (await client(target, options.fetch ?? fetch, 'installation')('GET', '/environments')) as { key: string; needs_approval?: boolean }[];
    const known = new Set(environments.map((e) => e.key));
    const protectedHere = [...wanted].filter(([environment]) => environments.some((e) => e.key === environment && e.needs_approval === true));
    if (protectedHere.length > 0) {
      throw new Error(`The environment ${protectedHere.map(([e]) => `'${e}'`).join(', ')} needs approval, so flags cannot be configured there by an import. Leave it out with --skip, and configure it by hand.`);
    }
    const missing = [...wanted].filter(([environment]) => !known.has(environment));
    if (missing.length > 0) {
      throw new Error(`The project has no environment ${missing.map(([e, s]) => (e === s ? `'${e}'` : `'${e}' (for '${s}')`)).join(', ')}. It has: ${[...known].join(', ') || 'none'}. Use --map from=to.`);
    }
  }
  // What is there already, so that a plan shows what would happen, and a segment of another meaning is seen.
  const there = new Map<string, string>();
  for (const s of (await call('GET', '/segments')) as { key: string; rule?: unknown }[]) there.set(s.key, canonical(s.rule));
  const flagsThere = new Set(((await call('GET', '/flags')) as { key: string }[]).map((f) => f.key));
  // Segments that the flags cannot use, with the reason.
  const unusable = new Map<string, string>();
  const seen = new Set<string>();
  for (const segment of plan.segments) {
    if (seen.has(segment.key)) {
      unusable.set(segment.key, 'two segments of the export have this key');
      outcome.segments.failed.push(`${segment.key}: two segments of the export have this key`);
      continue;
    }
    seen.add(segment.key);
    if (there.has(segment.key)) {
      if (there.get(segment.key) !== canonical(segment.rule)) {
        unusable.set(segment.key, 'a segment with this key exists with other rules');
        outcome.segments.failed.push(`${segment.key}: a segment with this key exists with other rules, rename it or delete it`);
      } else outcome.segments.existing.push(segment.key);
      continue;
    }
    try {
      if (!dry) await call('PUT', `/segments/${encodeURIComponent(segment.key)}?version=0`, segment);
      outcome.segments.created.push(segment.key);
    } catch (error) {
      // A conflict can be a limit as well as a segment that is there since the list was read, so it is a failure.
      unusable.set(segment.key, 'it could not be created');
      outcome.segments.failed.push(`${segment.key}: ${(error as Error).message}`);
    }
  }
  for (const flag of plan.flags) {
    if (flagsThere.has(flag.key)) {
      outcome.flags.existing.push(flag.key);
      continue;
    }
    // A flag that points to a segment that is not there, or means something else, would be wrong.
    const blocked = usedSegments(flag).find((key) => unusable.has(key));
    if (blocked !== undefined) {
      outcome.flags.failed.push(`${flag.key}: the segment '${blocked}': ${unusable.get(blocked)}`);
      continue;
    }
    try {
      if (!dry) await call('POST', '/flags', created(flag));
      outcome.flags.created.push(flag.key);
      flagsThere.add(flag.key);
    } catch (error) {
      outcome.flags.failed.push(`${flag.key}: ${(error as Error).message}`);
      continue;
    }
    if (dry) continue;
    let current: { environments?: Record<string, { version: number }> };
    try {
      current = (await call('GET', `/flags/${encodeURIComponent(flag.key)}`)) as typeof current;
    } catch (error) {
      // The flag is there, with its default configuration.
      outcome.configurations.push({ flag: flag.key, environment: '*', problem: (error as Error).message });
      continue;
    }
    for (const [source, config] of Object.entries(flag.environments)) {
      const environment = options.environments?.[source] ?? source;
      const version = current.environments?.[environment]?.version;
      if (version === undefined) {
        outcome.configurations.push({ flag: flag.key, environment, problem: 'the project has no such environment' });
        continue;
      }
      try {
        await call('PUT', `/flags/${encodeURIComponent(flag.key)}/environments/${encodeURIComponent(environment)}?version=${version}`, config);
      } catch (error) {
        outcome.configurations.push({ flag: flag.key, environment, problem: (error as Error).message });
      }
    }
  }
  return outcome;
}
