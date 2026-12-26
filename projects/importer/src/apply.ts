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

function client(target: Target, send: typeof fetch) {
  const base = `${target.baseUrl.replace(/\/$/, '')}/api/v1/projects/${encodeURIComponent(target.project)}`;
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
    description: flag.description.slice(0, 1000),
    tags: flag.tags,
    ...(flag.variants ? { variants: flag.variants } : {}),
  };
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
  for (const segment of plan.segments) {
    try {
      if (!dry) await call('PUT', `/segments/${encodeURIComponent(segment.key)}?version=0`, segment);
      outcome.segments.created.push(segment.key);
    } catch (error) {
      if (error instanceof Refused && error.status === 409) outcome.segments.existing.push(segment.key);
      else {
        outcome.segments.failed.push(`${segment.key}: ${(error as Error).message}`);
      }
    }
  }
  const failedSegments = outcome.segments.failed.length > 0;
  for (const flag of plan.flags) {
    // A configuration that points to a segment that is not there would be refused.
    if (failedSegments && flag.environments && Object.values(flag.environments).some((c) => JSON.stringify(c).includes('in_segment'))) {
      outcome.flags.failed.push(`${flag.key}: a segment could not be created`);
      continue;
    }
    try {
      if (!dry) await call('POST', '/flags', created(flag));
      outcome.flags.created.push(flag.key);
    } catch (error) {
      if (error instanceof Refused && error.status === 409) outcome.flags.existing.push(flag.key);
      else outcome.flags.failed.push(`${flag.key}: ${(error as Error).message}`);
      continue;
    }
    if (dry) continue;
    let current: { environments?: Record<string, { version: number }> };
    try {
      current = (await call('GET', `/flags/${encodeURIComponent(flag.key)}`)) as typeof current;
    } catch (error) {
      outcome.flags.failed.push(`${flag.key}: ${(error as Error).message}`);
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
