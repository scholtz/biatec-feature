// What works and what does not. The tables on the website and the list of
// missing parts come from here. Keep it in step with section 7 of
// docs/SPECIFICATION.md. The texts are in `locales`, as `status.<id>`.
import type { TextKey } from './i18n';

/** `sdk`: done by the OpenFeature SDK in the application, not by this product. */
export type Status = 'full' | 'partial' | 'sdk' | 'none';

export interface Row {
  id: string;
  status: Status;
  /** A file in the repository. */
  evidence?: string;
}
export interface Group {
  id: string;
  rows: Row[];
}

export const text = (row: Row, part: 'name' | 'note') => `status.${row.id}.${part}` as TextKey;
export const groupTitle = (group: Group) => `status.group.${group.id}` as TextKey;

const providers = 'projects/e2e/tests/providers.test.mjs';
const experiment = 'projects/e2e/tests/experiment.test.mjs';
const ofrep = 'projects/e2e/tests/ofrep.test.mjs';

export const standard: Group[] = [
  {
    id: 'evaluation',
    rows: [
      { id: 'types', status: 'full', evidence: providers },
      { id: 'codeDefault', status: 'full', evidence: providers },
      { id: 'reason', status: 'full', evidence: ofrep },
      { id: 'errors', status: 'full', evidence: ofrep },
      { id: 'metadata', status: 'full', evidence: providers },
      { id: 'api', status: 'sdk', evidence: providers },
    ],
  },
  {
    id: 'context',
    rows: [
      { id: 'targetingKey', status: 'full', evidence: providers },
      { id: 'attributes', status: 'full', evidence: 'projects/control-plane/src/compile.rs' },
      { id: 'merging', status: 'sdk', evidence: providers },
    ],
  },
  {
    id: 'lifecycle',
    rows: [
      { id: 'changed', status: 'full', evidence: providers },
      { id: 'hooks', status: 'sdk', evidence: providers },
      { id: 'tracking', status: 'full', evidence: experiment },
    ],
  },
  {
    id: 'ofrep',
    rows: [
      { id: 'single', status: 'full', evidence: ofrep },
      { id: 'bulk', status: 'full', evidence: providers },
      { id: 'stream', status: 'full', evidence: ofrep },
      { id: 'keys', status: 'full', evidence: providers },
      { id: 'refetch', status: 'full', evidence: ofrep },
      { id: 'rateLimit', status: 'full', evidence: 'projects/edge/src/http.rs' },
    ],
  },
  {
    id: 'flagd',
    rows: [
      { id: 'definitions', status: 'partial', evidence: 'projects/engine/tests/conformance.rs' },
      { id: 'rpc', status: 'full', evidence: providers },
      { id: 'inProcess', status: 'full', evidence: providers },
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
      { id: 'scim', status: 'full', evidence: 'projects/e2e/tests/scim.test.mjs' },
      { id: 'terraform', status: 'partial', evidence: 'projects/terraform-provider/internal/provider/acceptance_test.go' },
      { id: 'governance', status: 'full', evidence: 'projects/control-plane/tests/api.rs' },
      { id: 'experiments', status: 'full', evidence: experiment },
      { id: 'usage', status: 'full', evidence: experiment },
      { id: 'signed', status: 'full', evidence: 'projects/edge/src/store.rs' },
      { id: 'assistants', status: 'full', evidence: 'projects/e2e/tests/mcp.test.mjs' },
      { id: 'webhooks', status: 'full', evidence: 'projects/e2e/tests/webhooks.test.mjs' },
      { id: 'schedule', status: 'partial', evidence: 'projects/e2e/tests/schedules.test.mjs' },
      { id: 'exposure', status: 'full', evidence: 'projects/e2e/tests/experiment.test.mjs' },
      { id: 'warehouse', status: 'partial', evidence: 'projects/control-plane/tests/api.rs' },
      { id: 'importers', status: 'partial', evidence: 'projects/e2e/tests/importers.test.mjs' },
      { id: 'helm', status: 'full', evidence: 'projects/e2e/kubernetes.mjs' },
      { id: 'languages', status: 'full', evidence: 'scripts/check-locales.mjs' },
    ],
  },
  {
    id: 'planned',
    rows: [],
  },
];

export const planned = product[1].rows;
