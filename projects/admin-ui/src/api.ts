import { language, t } from './i18n';

export type FlagType = 'boolean' | 'string' | 'number' | 'object';
export type FlagKind = 'release' | 'experiment' | 'ops' | 'permission';
export type Role = 'viewer' | 'editor' | 'approver' | 'admin';

export interface Environment {
  key: string;
  name: string;
  /** The setting of the installation. */
  protected: boolean;
  /** Whether it applies in this organization. */
  needs_approval: boolean;
  position: number;
}

export interface Project {
  key: string;
  name: string;
  description: string;
  flags: number;
  open_change_requests: number;
  running_experiments: number;
}

export interface GitSource {
  environment: string;
  url: string;
  has_token: boolean;
  created_by: string;
  checked_at: string | null;
  applied_at: string | null;
  problem: string;
  flag_problems: { flag: string; code: string }[];
}

export interface Condition {
  attribute: string;
  operator: string;
  values: unknown[];
}

export interface Matcher {
  match: 'all' | 'any';
  conditions: Condition[];
}

export interface Weighted {
  variant: string;
  weight: number;
}

export type Serve =
  | { variant: string | null }
  | { split: Weighted[]; bucket_by?: string | null };

export interface Rule extends Matcher {
  name: string;
  serve: Serve;
}

export interface FlagConfig {
  enabled: boolean;
  off_variant: string | null;
  rules: Rule[];
  fallthrough: Serve;
  custom: unknown;
}

export interface FlagSummary {
  key: string;
  type: FlagType;
  kind: FlagKind;
  description: string;
  owner: string;
  tags: string[];
  variants: Record<string, unknown>;
  metadata: Record<string, string | number | boolean>;
  client_visible: boolean;
  archived: boolean;
  version: number;
  created_at: string;
  updated_at: string;
  last_evaluated: string | null;
  environments: Record<string, { enabled: boolean; version: number }>;
}

export interface Flag extends Omit<FlagSummary, 'environments'> {
  environments: Record<string, { config: FlagConfig; version: number }>;
}

export interface Segment {
  key: string;
  name: string;
  description: string;
  rule: Matcher;
  version: number;
  used_by: string[];
}

export type Change =
  | { kind: 'flag_config'; flag: string; environment: string; config: FlagConfig; version: number }
  | { kind: 'flag'; flag: string; update: Record<string, unknown>; version: number }
  | { kind: 'segment'; segment: Omit<Segment, 'version' | 'used_by'>; version: number }
  | { kind: 'delete_segment'; segment: string }
  | { kind: 'rollout'; flag: string; environment: string; from: string; to: string; previous: number; percent: number }
  | { kind: 'guarded_rollout'; flag: string; environment: string; from: string; to: string; previous: number; percent: number; guard: Guard };

/** What a rollout watches, and what it does when that gets worse. */
export interface Guard {
  metrics: { event: string; kind: 'conversion' | 'mean'; lower_is_better: boolean }[];
  action: 'pause' | 'rollback';
  min_units: number;
}

export interface Measured {
  guard: Guard;
  /** None while nothing is measured, before the first step and right after one. */
  reading: null | {
    state: 'healthy' | 'waiting' | 'harm';
    reason: string | null;
    control_units: number;
    treatment_units: number;
    metrics: { event: string; control: number; treatment: number; p_value: number | null; harm: boolean }[];
  };
}

export interface ChangeRequest {
  id: string;
  title: string;
  change: Change[];
  status: 'open' | 'applied' | 'rejected' | 'cancelled';
  author_id: string;
  /** The person behind the author, when it is a token. */
  person: string | null;
  author: string;
  reviewer: string | null;
  comment: string;
  created_at: string;
  resolved_at: string | null;
  /** When it is applied after the approval. */
  apply_at: string | null;
  series: string | null;
}

export interface Schedule {
  id: string;
  title: string;
  changes: Change[];
  due_at: string;
  series: string | null;
  approved: boolean;
  /** The person behind the author. */
  person: string | null;
  author: string;
  status: 'waiting' | 'paused' | 'applied' | 'failed' | 'cancelled';
  /** Why it failed or stopped, in English. */
  outcome: string | null;
  created_at: string;
  resolved_at: string | null;
  /** When it is tried again, after a passing fault. */
  retry_at: string | null;
}

export interface Metric {
  event: string;
  kind: 'conversion' | 'mean';
  guardrail: boolean;
  lower_is_better: boolean;
}

export interface Experiment {
  id: string;
  key: string;
  name: string;
  hypothesis: string;
  environment: string;
  flag: string;
  control_variant: string;
  metrics: Metric[];
  status: 'draft' | 'running' | 'stopped';
  started_at: string | null;
  stopped_at: string | null;
  units: number;
}

export interface Comparison {
  difference: number;
  interval: [number, number];
  lift: number | null;
  p_value: number;
  sequential_p_value: number;
}

export interface Results {
  control: string;
  units: Record<string, number>;
  excluded_units: number;
  sample_ratio: { p_value: number | null; mismatch: boolean };
  metrics: {
    metric: Metric;
    variants: {
      variant: string;
      units: number;
      mean: number;
      units_with_history: number;
      verdict: 'better' | 'worse' | 'inconclusive' | null;
      /** Which comparison the verdict follows. */
      verdict_basis: 'cuped' | 'plain';
      comparison: Comparison | null;
      /** The same difference with CUPED, which uses what the units did before. */
      adjusted: { comparison: Comparison; theta: number; correlation: number } | null;
    }[];
  }[];
}

export interface AuditEntry {
  id: number;
  at: string;
  actor: string;
  action: string;
  project: string | null;
  environment: string | null;
  target: string;
  before: unknown;
  after: unknown;
}

export interface Key {
  id: string;
  environment: string;
  kind?: 'server' | 'client';
  name: string;
  hint: string;
  created_by: string;
  created_at: string;
}

export interface Edge {
  environment: string;
  instance_id: string;
  version: string;
  revisions: Record<string, number>;
  expected: Record<string, number>;
  last_error: string;
  seen_at: string;
  online: boolean;
}

export interface User {
  id: string;
  provider: 'local' | 'ldap' | 'oidc' | 'github';
  username: string;
  display_name: string;
  groups: string[];
  disabled: boolean;
  /** Only for the operator of the installation. */
  last_login_at?: string | null;
  /** The identity provider manages the account with SCIM. */
  provisioned?: boolean;
}

/** A role that the organization has defined. Its assignments have the role `c:` and the name. */
export interface CustomRole {
  name: string;
  description: string;
  permissions: Permission[];
  updated_by: string;
  updated_at: string;
}

export interface Binding {
  id: string;
  user_id: string | null;
  username: string | null;
  group_name: string | null;
  /** A built-in role, or `c:` and the name of a defined one. */
  role: Role | `c:${string}`;
  project: string | null;
  environment: string | null;
}

export interface Token {
  id: string;
  name: string;
  hint: string;
  role: Role;
  /** Fewer than those of the role, or none for all of them. */
  permissions: Permission[] | null;
  project: string | null;
  environment: string | null;
  created_by: string;
  expires_at: string | null;
}

export interface Webhook {
  id: string;
  name: string;
  url: string;
  /** Kinds of changes. Empty for all. */
  events: string[];
  /** Empty for all. */
  projects: string[];
  enabled: boolean;
  failing_since: string | null;
}

/** A message to a webhook. */
export interface Delivery {
  id: number;
  event: string;
  data: { target: string };
  created_at: string;
  /** When it is sent again. */
  next_at: string | null;
  attempts: number;
  delivered: boolean;
  status: number | null;
  problem: string | null;
}

export interface Organization {
  key: string;
  name: string;
  approvals: boolean;
  current: boolean;
}

export interface Invitation {
  id: string;
  role: Role;
  project: string | null;
  created_by: string;
  expires_at: string;
}

export interface Methods {
  local: boolean;
  ldap: boolean;
  oidc: boolean;
  github: boolean;
  sign_up: boolean;
  mail: boolean;
  links: { edge_url: string | null; terms_url: string | null; privacy_url: string | null };
}

export interface Principal {
  id: string;
  name: string;
  organization: string;
  grants: { role: Role; permissions: Permission[]; project: string | null; environment: string | null }[];
}

export type Permission =
  | 'flags_write'
  | 'changes_approve'
  | 'project_manage'
  | 'members_manage'
  | 'tokens_manage'
  | 'webhooks_manage'
  | 'audit_read'
  | 'organization_manage';
export const permissions: Permission[] = ['flags_write', 'changes_approve', 'project_manage', 'members_manage', 'tokens_manage', 'webhooks_manage', 'audit_read', 'organization_manage'];

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** Somebody else has changed the object in the meantime. */
    readonly outdated = false,
  ) {
    super(message);
  }
}

let onUnauthorized = () => {};
export function handleUnauthorized(handler: () => void) {
  onUnauthorized = handler;
}

let organization: string | undefined;
/** Tabs share the session, so every request names the organization that this page shows. */
export function actIn(key: string | undefined) {
  organization = key;
}

export async function request<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  let response: Response;
  const headers: Record<string, string> = { 'Content-Type': 'application/json', 'X-Biatec-Client': 'admin-ui', 'Accept-Language': language.value };
  // These are about the person, and have to work after they left the organization of this page.
  const personal = method === 'POST' && (path.startsWith('/auth/') || path === '/invitations/accept' || path === '/organizations');
  if (organization && !personal) headers['X-Biatec-Organization'] = organization;
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, 'offline', t('error.offline'));
  }
  const text = await response.text();
  let data: any = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    // Not from the API, for example an error page of a proxy.
  }
  if (response.ok) return data as T;
  if (response.status === 401 && path !== '/auth/login') onUnauthorized();
  throw new ApiError(
    response.status,
    data?.error?.code ?? 'error',
    data?.error?.message ?? t('error.status', { status: String(response.status) }),
    data?.error?.outdated === true,
  );
}

const e = encodeURIComponent;
export const get = <T>(path: string) => request<T>('GET', path);
export const flagPath = (project: string, flag: string) => `/projects/${e(project)}/flags/${e(flag)}`;

/** Executes a change directly. Protected environments answer with a conflict. */
export function applyChange(project: string, change: Change) {
  switch (change.kind) {
    case 'flag_config': {
      const path = `${flagPath(project, change.flag)}/environments/${e(change.environment)}`;
      return request('PUT', `${path}?version=${change.version}`, change.config);
    }
    case 'flag':
      return request('PATCH', `${flagPath(project, change.flag)}?version=${change.version}`, change.update);
    case 'segment': {
      const path = `/projects/${e(project)}/segments/${e(change.segment.key)}`;
      return request('PUT', `${path}?version=${change.version}`, change.segment);
    }
    case 'delete_segment':
      return request('DELETE', `/projects/${e(project)}/segments/${e(change.segment)}`);
  }
}
