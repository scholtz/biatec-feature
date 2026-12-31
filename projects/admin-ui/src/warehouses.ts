import type { t } from './i18n';

/** What the form of each data warehouse asks for, as the management API names it. */
export interface Field {
  name: string;
  /** A key of the translations. */
  label: Parameters<typeof t>[0];
  type: 'text' | 'url' | 'password' | 'textarea';
  /** Never comes back, and stays as stored when left empty. */
  secret?: boolean;
  optional?: boolean;
  pattern?: string;
  initial?: string;
  example?: string;
}

export interface Warehouse {
  kind: string;
  title: string;
  fields: Field[];
}

export interface Stored {
  kind: string;
  settings: Record<string, string> | null;
  exported_through: string;
  problem: string;
}

const name = '[A-Za-z0-9_\\-]{1,100}';

export const WAREHOUSES: Warehouse[] = [
  {
    kind: 'clickhouse',
    title: 'ClickHouse',
    fields: [
      { name: 'url', label: 'webhooks.address', type: 'url', example: 'https://clickhouse.example.com:8443' },
      { name: 'database', label: 'export.database', type: 'text', pattern: name, initial: 'default' },
      { name: 'username', label: 'signIn.userName', type: 'text', pattern: name },
      { name: 'password', label: 'signIn.password', type: 'password', secret: true },
    ],
  },
  {
    kind: 'bigquery',
    title: 'Google BigQuery',
    fields: [
      { name: 'key', label: 'export.key', type: 'textarea', secret: true },
      { name: 'project', label: 'export.project', type: 'text', optional: true },
      { name: 'dataset', label: 'export.dataset', type: 'text', pattern: '[A-Za-z0-9_]{1,100}' },
    ],
  },
];
