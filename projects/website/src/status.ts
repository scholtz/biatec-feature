// What works and what does not. The tables on the website and the list of
// missing parts come from here. Keep it in step with section 7 of
// docs/SPECIFICATION.md. The texts are in `locales`, as `status.<id>`.
import type { TextKey } from './i18n';

/** `sdk`: done by the OpenFeature SDK in the application, not by this product. */
export type Status = 'full' | 'partial' | 'sdk' | 'none';

export interface Row {
  id: string;
  status: Status;
  /** A file in the repository, or an address of the specification. */
  evidence?: string;
}
export interface Group {
  id: string;
  rows: Row[];
}

export const text = (row: Row, part: 'name' | 'note') => `status.${row.id}.${part}` as TextKey;
export const groupTitle = (group: Group) => `status.group.${group.id}` as TextKey;

const specification = (section: string) => `https://openfeature.dev/specification/sections/${section}`;
const providers = 'projects/e2e/tests/providers.test.mjs';
const experiment = 'projects/e2e/tests/experiment.test.mjs';
const ofrep = 'projects/edge/src/http.rs';
const flagd = 'projects/edge/src/flagd.rs';

export const standard: Group[] = [
  {
    id: 'evaluation',
    rows: [
      { id: 'types', status: 'full', evidence: providers },
      { id: 'codeDefault', status: 'full', evidence: providers },
      { id: 'reason', status: 'partial', evidence: 'projects/engine/src/lib.rs' },
      { id: 'errors', status: 'partial', evidence: providers },
      { id: 'metadata', status: 'partial', evidence: ofrep },
      { id: 'api', status: 'sdk', evidence: specification('flag-evaluation') },
    ],
  },
  {
    id: 'context',
    rows: [
      { id: 'targetingKey', status: 'full', evidence: providers },
      { id: 'attributes', status: 'partial', evidence: 'projects/control-plane/src/compile.rs' },
      { id: 'merging', status: 'sdk', evidence: specification('evaluation-context') },
    ],
  },
  {
    id: 'lifecycle',
    rows: [
      { id: 'changed', status: 'full', evidence: providers },
      { id: 'hooks', status: 'sdk', evidence: specification('hooks') },
      { id: 'tracking', status: 'none', evidence: specification('tracking') },
    ],
  },
  {
    id: 'ofrep',
    rows: [
      { id: 'single', status: 'full', evidence: providers },
      { id: 'bulk', status: 'full', evidence: providers },
      { id: 'stream', status: 'full', evidence: providers },
      { id: 'keys', status: 'full', evidence: providers },
      { id: 'refetch', status: 'none', evidence: ofrep },
      { id: 'rateLimit', status: 'none', evidence: ofrep },
    ],
  },
  {
    id: 'flagd',
    rows: [
      { id: 'definitions', status: 'full', evidence: 'projects/engine/tests/conformance.rs' },
      { id: 'rpc', status: 'full', evidence: providers },
      { id: 'inProcess', status: 'partial', evidence: flagd },
      { id: 'buckets', status: 'full', evidence: 'projects/engine/tests/bucketing.rs' },
    ],
  },
];

export const product: Group[] = [
  {
    id: 'available',
    rows: [
      { id: 'flags', status: 'full', evidence: 'projects/e2e/tests/gui.test.mjs' },
      { id: 'logic', status: 'full', evidence: 'projects/e2e/tests/gui.test.mjs' },
      { id: 'edge', status: 'full', evidence: 'projects/e2e/outage.test.mjs' },
      { id: 'signIn', status: 'full', evidence: 'projects/e2e/tests/sign-in.test.mjs' },
      { id: 'governance', status: 'full', evidence: 'projects/control-plane/tests/api.rs' },
      { id: 'experiments', status: 'full', evidence: experiment },
      { id: 'usage', status: 'full', evidence: experiment },
      { id: 'helm', status: 'full', evidence: 'projects/e2e/kubernetes.mjs' },
      { id: 'languages', status: 'full', evidence: 'scripts/check-locales.mjs' },
    ],
  },
  {
    id: 'planned',
    rows: [
      { id: 'importers', status: 'none' },
      { id: 'schedule', status: 'none' },
      { id: 'integrations', status: 'none' },
      { id: 'exposure', status: 'none' },
      { id: 'signed', status: 'none' },
      { id: 'warehouse', status: 'none' },
    ],
  },
];

export const planned = product[1].rows;
