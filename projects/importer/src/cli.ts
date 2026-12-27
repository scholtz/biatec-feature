#!/usr/bin/env node
import { readFile, stat } from 'node:fs/promises';
import { parseArgs } from 'node:util';
import { apply } from './apply.js';
import { fromFlagsmith } from './flagsmith.js';
import { fromLaunchDarkly } from './launchdarkly.js';
import { MAX_INPUT_BYTES, type Plan, without } from './plan.js';
import { fromUnleash } from './unleash.js';

const USAGE = `Imports an export of another product into Biatec Feature.

  biatec-feature-import <unleash|launchdarkly|flagsmith> <file> [options]

  --segments <file>      LaunchDarkly: segments of one environment, as the API returns them
  --segments-environment <name>
                         LaunchDarkly: the environment of those segments. Flags of other
                         environments that use segments are imported switched off.
  --environment <name>   Flagsmith: the environment that the file is from (default: production)
  --map <from=to>        Environment of the export to environment of the project, repeatable
  --skip <environment>   Environment of the export that the project does not have, repeatable
  --url <address>        Address of the control plane, for example https://feature.example.com
  --project <key>        Project to import into
  --apply                Create what is missing. Without it nothing is changed.
  --json                 Print the plan as JSON

The API token with the role editor is read from the variable BIATEC_FEATURE_TOKEN.
Flags, segments and configurations that exist already are never changed.`;

async function read(path: string): Promise<unknown> {
  const { size } = await stat(path);
  if (size > MAX_INPUT_BYTES) throw new Error(`${path} is larger than ${MAX_INPUT_BYTES / 1024 / 1024} MiB.`);
  const bytes = await readFile(path);
  // Windows PowerShell 5 writes UTF-16 with `>`.
  const text = bytes[0] === 0xff && bytes[1] === 0xfe ? bytes.toString('utf16le') : bytes.toString('utf8');
  try {
    return JSON.parse(text.replace(/^\uFEFF/, ''));
  } catch {
    throw new Error(`${path} is not JSON.`);
  }
}

/** Text of the export is shown as it is, but without what a terminal would obey. */
const plain = (text: string): string => text.replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/g, '?');
/** One line, so that a name from the export cannot make lines of its own or reorder the text. */
const line = (text: string): string => plain(text).replace(/[\n\u2028\u2029\u200b-\u200f\u061c\u202a-\u202e\u2066-\u2069\ufeff]/g, '?');
/** JSON as it is, but what could reorder text on a screen is written as an escape. */
const json = (value: unknown): void =>
  console.log(JSON.stringify(value, null, 2).replace(/[\u007f-\u009f\u200b-\u200f\u061c\u202a-\u202e\u2066-\u2069\ufeff]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`));
const say = (text: string): void => console.log(plain(text));
const complain = (text: string): void => console.error(plain(text));

function report(plan: Plan): void {
  const environments = new Set(plan.flags.flatMap((f) => Object.keys(f.environments)));
  say(`From ${plan.source}: ${plan.flags.length} flags, ${plan.segments.length} segments, environments: ${[...environments].map(line).join(', ') || 'none'}.`);
  const marks = { info: 'note   ', warning: 'warning', review: 'REVIEW ', skipped: 'SKIPPED' } as const;
  for (const r of plan.remarks) {
    const where = [r.flag, r.environment].filter(Boolean).join(' / ');
    say(`  ${marks[r.level]} ${line(where ? `${where}: ${r.message}` : r.message)}`);
  }
  const review = plan.remarks.filter((r) => r.level === 'review' && r.environment !== undefined).length;
  if (review > 0) say(`\n${review} configurations are switched off until somebody has looked at them.`);
}

async function main(): Promise<number> {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      segments: { type: 'string' },
      'segments-environment': { type: 'string' },
      environment: { type: 'string', default: 'production' },
      map: { type: 'string', multiple: true },
      skip: { type: 'string', multiple: true },
      url: { type: 'string' },
      project: { type: 'string' },
      apply: { type: 'boolean', default: false },
      json: { type: 'boolean', default: false },
      help: { type: 'boolean', default: false },
    },
  });
  const [source, file] = positionals;
  if (values.help || !source || !file) {
    say(USAGE);
    return values.help ? 0 : 2;
  }
  if (!['unleash', 'launchdarkly', 'flagsmith'].includes(source)) {
    complain(`Unknown source '${line(source)}'.\n\n${USAGE}`);
    return 2;
  }
  const input = await read(file);
  let plan: Plan;
  switch (source) {
    case 'unleash':
      plan = fromUnleash(input);
      break;
    case 'launchdarkly': {
      const segments = values.segments ? await read(values.segments) : [];
      const part = (value: unknown, name: string): unknown[] => {
        if (Array.isArray(value)) return value;
        const found = (value as Record<string, unknown> | null)?.[name] ?? (value as { items?: unknown } | null)?.items;
        return Array.isArray(found) ? found : [value];
      };
      plan = fromLaunchDarkly(values.segments ? { flags: part(input, 'flags'), segments: part(segments, 'segments') } : input, values['segments-environment']);
      break;
    }
    case 'flagsmith':
      plan = fromFlagsmith(input, values.environment);
      break;
    default:
      complain(`Unknown source '${source}'.\n\n${USAGE}`);
      return 2;
  }
  const mapped: Record<string, string> = {};
  for (const mapping of values.map ?? []) {
    const parts = mapping.split('=');
    if (parts.length !== 2 || !parts[0] || !parts[1]) {
      complain(`--map wants from=to, for example production=prod, and not '${line(mapping)}'.`);
      return 2;
    }
    if (parts[0] in mapped) {
      complain(`--map names '${line(parts[0])}' twice.`);
      return 2;
    }
    mapped[parts[0]] = parts[1];
  }
  const known = new Set(plan.flags.flatMap((f) => Object.keys(f.environments)));
  for (const name of [...(values.skip ?? []), ...(values.map ?? []).map((m) => m.split('=')[0] ?? '')]) {
    if (!known.has(name)) {
      complain(`The export has no environment '${line(name)}'. It has: ${[...known].map(line).join(', ') || 'none'}.`);
      return 2;
    }
  }
  plan = without(plan, values.skip ?? []);
  if (Boolean(values.url) !== Boolean(values.project)) {
    complain('\n--url and --project belong together.');
    return 2;
  }
  if (!values.url || !values.project) {
    if (values.apply) {
      complain('\n--apply needs --url and --project.');
      return 2;
    }
    if (values.json) json({ plan });
    else report(plan);
    return 0;
  }
  if (!values.json) report(plan);
  const token = process.env.BIATEC_FEATURE_TOKEN;
  if (!token) {
    complain('\nSet the variable BIATEC_FEATURE_TOKEN to an API token.');
    return 2;
  }
  const outcome = await apply(plan, { baseUrl: values.url, token, project: values.project }, { environments: mapped, dryRun: !values.apply });
  const failed = outcome.segments.failed.length + outcome.flags.failed.length + outcome.configurations.length;
  if (values.json) {
    json({ plan, outcome });
    return failed > 0 ? 1 : 0;
  }
  const verb = values.apply ? 'Created' : 'Would create';
  say(`\n${verb}: ${outcome.segments.created.length} segments, ${outcome.flags.created.length} flags.`);
  for (const key of outcome.flags.existing) say(`  exists already, not changed: ${line(key)}`);
  for (const key of outcome.segments.existing) say(`  exists already, not changed: segment ${key}`);
  for (const failure of [...outcome.segments.failed, ...outcome.flags.failed]) say(`  FAILED ${line(failure)}`);
  for (const c of outcome.configurations) say(`  FAILED configuration ${line(c.flag)} / ${line(c.environment)}: ${line(c.problem)}`);
  if (outcome.configurations.length > 0) say('\nA flag that is only partly set up is not completed by another run, because what exists is not changed. Archive it, delete it, and run again.');
  if (!values.apply) say('\nNothing was changed. Add --apply to do it.');
  return failed > 0 ? 1 : 0;
}

main().then(
  (code) => {
    process.exitCode = code;
  },
  (error: unknown) => {
    console.error(line(error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  },
);
