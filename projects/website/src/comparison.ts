// The comparison with other products. What we tested ourselves comes from
// ../../comparison, everything else here has a link to the source.
import measured from './comparison.json';
import type { TextKey } from './i18n';

export interface Observation {
  result: string;
  observed?: string;
  source?: string;
  seconds?: number;
}
export interface Product {
  name: string;
  version: string;
  date: string;
  packages: Record<string, string>;
  download: { containers: number; megabytes: number };
  checks: Record<string, Observation>;
  ofrep?: Record<string, Observation>;
}
export const products = measured.products as unknown as Record<string, Product>;

/** A mark, or a text that needs no translation. */
export type Mark = 'pass' | 'differs' | 'unsupported' | 'unlimited' | 'files' | 'unclear' | 'defaults' | 'proxy' | 'oldSdk' | 'notFound';
export interface Cell {
  mark?: Mark;
  text?: string;
  href?: string;
}

export const checkGroups = {
  values: ['boolean', 'string', 'number', 'object', 'noKey'],
  rules: ['ruleText', 'ruleNumber', 'ruleVersion', 'splitSticky', 'splitShare', 'disabled'],
  details: ['reasonTarget', 'reasonSplit', 'reasonDisabled', 'variant', 'metadata', 'notFound', 'typeMismatch', 'tracking'],
  operation: ['liveChange', 'liveEvent', 'outageRunning', 'outageStart'],
};
export const ofrepChecks = ['values', 'single', 'bulk', 'unchanged', 'missing', 'broken', 'stream'];

/** The free edition that runs on your own servers. */
const unleash = 'https://docs.getunleash.io/support/oss-comparison';
const growthbook = 'https://www.growthbook.io/pricing';
const flagsmith = 'https://docs.flagsmith.com/support/faq/open-source-self-hosted';
const featbit = 'https://www.featbit.co/pricing';
const flipt = 'https://docs.flipt.io/v2/licensing';
const files: Cell = { mark: 'files' };
export const freeRows = ['license', 'projects', 'environments', 'sso', 'approval'];
export const free: Record<string, Cell[]> = {
  biatec: [{ text: 'MIT', href: 'https://github.com/scholtz/biatec-feature/blob/main/LICENSE' }, { mark: 'unlimited' }, { mark: 'unlimited' }, { text: 'LDAP, OIDC' }, { mark: 'pass' }],
  flagd: [{ text: 'Apache-2.0', href: 'https://github.com/open-feature/flagd/blob/main/LICENSE' }, files, files, files, files],
  goff: [{ text: 'MIT', href: 'https://github.com/thomaspoignant/go-feature-flag/blob/main/LICENSE' }, files, files, files, files],
  flipt: [{ text: 'Fair Core License', href: flipt }, { mark: 'unclear' }, { mark: 'unlimited', href: flipt }, { text: 'OIDC', href: flipt }, { mark: 'unsupported', href: flipt }],
  unleash: [{ text: 'AGPL-3.0', href: 'https://github.com/Unleash/unleash/blob/main/LICENSE' }, { text: '1', href: unleash }, { text: '2', href: unleash }, { mark: 'unsupported', href: unleash }, { mark: 'unsupported', href: unleash }],
  flagsmith: [{ text: 'BSD-3-Clause', href: flagsmith }, { mark: 'unclear' }, { mark: 'unclear' }, { mark: 'unsupported', href: flagsmith }, { mark: 'unclear' }],
  growthbook: [{ text: 'MIT', href: 'https://github.com/growthbook/growthbook/blob/main/LICENSE' }, { text: '1', href: growthbook }, { mark: 'defaults', href: growthbook }, { mark: 'unsupported', href: growthbook }, { mark: 'unsupported', href: growthbook }],
  featbit: [{ text: 'MIT', href: 'https://docs.featbit.co/licenses/overview' }, { mark: 'unlimited', href: featbit }, { mark: 'unclear' }, { mark: 'unsupported', href: featbit }, { mark: 'unsupported', href: featbit }],
};

const npm = (name: string): Cell => ({ mark: 'pass', href: `https://www.npmjs.com/package/${name}` });
const ecosystem: Cell = { mark: 'notFound', href: 'https://openfeature.dev/ecosystem' };
/** We cannot run these ourselves, or not in a small test. Provider for Node.js, and OFREP. */
export const hosted: { name: string; provider: Cell; ofrep: Cell }[] = [
  { name: 'LaunchDarkly', provider: npm('@launchdarkly/openfeature-node-server'), ofrep: { mark: 'notFound' } },
  { name: 'ConfigCat', provider: npm('@openfeature/config-cat-provider'), ofrep: { mark: 'proxy', href: 'https://configcat.com/docs/advanced/proxy/endpoints/' } },
  { name: 'DevCycle', provider: npm('@devcycle/nodejs-server-sdk'), ofrep: { mark: 'pass', href: 'https://docs.devcycle.com/bucketing-api/' } },
  { name: 'Harness FME (Split)', provider: npm('@splitsoftware/openfeature-js-split-provider'), ofrep: { mark: 'notFound' } },
  { name: 'Datadog Feature Flags (Eppo)', provider: npm('@datadog/openfeature-node-server'), ofrep: { mark: 'notFound' } },
  { name: 'CloudBees', provider: { ...npm('cloudbees-openfeature-provider-node'), mark: 'oldSdk' }, ofrep: { mark: 'notFound' } },
  { name: 'PostHog', provider: npm('@posthog/openfeature-node-provider'), ofrep: { mark: 'notFound' } },
  { name: 'Statsig', provider: ecosystem, ofrep: { mark: 'notFound' } },
  { name: 'Optimizely', provider: ecosystem, ofrep: { mark: 'notFound' } },
  { name: 'AWS AppConfig', provider: ecosystem, ofrep: { mark: 'notFound' } },
];

/** What we learned and want to change, the most useful first. */
export const improvements = ['start', 'split', 'provider', 'warehouse', 'schedule', 'git', 'size'];
export const key = (...parts: string[]) => `compare.${parts.join('.')}` as TextKey;
