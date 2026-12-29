import { computed, reactive, readonly, ref } from 'vue';
import { ApiError, actIn, applyChange, get, permissions, request } from './api';
import type { Change, Environment, Methods, Organization, Permission, Principal, Project, Role } from './api';
import { t } from './i18n';

export const state = reactive({
  me: null as Principal | null,
  projects: [] as Project[],
  environments: [] as Environment[],
  organizations: [] as Organization[],
  methods: null as Methods | null,
});

/** A list that a server of the previous version, during an upgrade, does not know. */
export const getNew = <T>(path: string) =>
  get<T[]>(path).catch((error): T[] => {
    if (error instanceof ApiError && error.status === 404) return [];
    throw error;
  });

export async function loadShared() {
  // The first answer decides the organization of this page, the others follow it.
  const me = await get<Principal>('/auth/me');
  me.organization ??= 'default';
  actIn(me.organization);
  const [projects, environments, organizations, methods] = await Promise.all([
    get<Project[]>('/projects'),
    get<Environment[]>('/environments'),
    getNew<Organization>('/organizations'),
    get<Methods>('/auth/methods'),
  ]);
  // Neither does it send this.
  for (const environment of environments) environment.needs_approval ??= environment.protected;
  Object.assign(state, { me, projects, environments, organizations, methods });
}

/** Goes to the organization that owns the project. Links to a project come from colleagues, or from before the sign-in. */
export async function followProject(project: string) {
  const owner = project.includes('.') ? project.split('.')[0] : 'default';
  if (!state.organizations.some((o) => o.key === owner && !o.current)) return;
  await request('POST', '/auth/organization', { organization: owner });
  actIn(undefined);
  await loadShared();
}

export const organization = computed(() => state.organizations.find((o) => o.current));
/** The operator of the installation manages environments, edges and accounts for everybody. */
export const isOperator = computed(() => state.me?.organization === 'default');
/** Installations for a single organization do not show that there could be more. */
export const showOrganization = computed(() => !!organization.value && (!isOperator.value || state.organizations.length > 1 || !!state.methods?.sign_up));

const invitationKey = 'biatec-invitation';
// The browser throws when it blocks the storage.
function stored() {
  try {
    return sessionStorage.getItem(invitationKey) ?? '';
  } catch {
    return '';
  }
}
const pending = ref(stored());
export const pendingInvitation = readonly(pending);
/** The invitation has to survive the way to the sign-in page of GitHub and back. */
export function keepInvitation(invitation: string) {
  pending.value = invitation;
  try {
    if (invitation) sessionStorage.setItem(invitationKey, invitation);
    else sessionStorage.removeItem(invitationKey);
  } catch {
    // Then it lasts until the page is left.
  }
}


/** What a role of the program has. A role of the organization shows as a viewer, so grants are compared by these. */
const needs: Record<Role, Permission[]> = {
  viewer: [],
  editor: ['flags_write'],
  approver: ['flags_write', 'changes_approve'],
  admin: permissions,
};

/** Hides actions that the server would refuse. The server decides. */
export function can(role: Role, project?: string, environment?: string) {
  // Each permission may come from another role, and some role has to be here.
  const here = () => (state.me?.grants ?? []).filter((g) => (g.project === null || g.project === project) && (g.environment === null || g.environment === environment));
  return here().length > 0 && needs[role].every((p) => here().some((g) => g.permissions.includes(p)));
}

/** The environments of the project that the person may read. The server leaves out the others. */
export const environmentsOf = (project: string) => state.environments.filter((e) => can('viewer', project, e.key));

/** Whether the person has the permission in some project or, without `somewhere`, in all of them. */
export function permits(permission: Permission, project?: string, somewhere = false) {
  return !!state.me?.grants.some(
    (g) => g.permissions.includes(permission) && (somewhere || (g.environment === null && (g.project === null || g.project === project))),
  );
}

export interface Toast {
  id: number;
  text: string;
  error: boolean;
}
export const toasts = ref<Toast[]>([]);
let next = 0;

export function notify(text: string, error = false) {
  const id = next++;
  toasts.value.push({ id, text, error });
  setTimeout(() => dismiss(id), error ? 9000 : 4000);
}

export function dismiss(id: number) {
  toasts.value = toasts.value.filter((t) => t.id !== id);
}

/** Runs an action and reports the outcome. Returns whether it succeeded. */
export async function attempt(action: () => Promise<unknown>, success?: string) {
  try {
    await action();
    if (success) notify(success);
    return true;
  } catch (error) {
    notify(error instanceof Error ? error.message : String(error), true);
    return false;
  }
}

export const proposal = ref<{ project: string; changes: Change[]; title: string; done: (ok: boolean) => void } | null>(null);

/**
 * Applies a change, or offers a change request when a second person has to
 * approve it. Returns whether the change is active now, and nothing if there
 * is a mistake in it: then the edits have to stay. If somebody else was faster,
 * the page has to load their state first.
 */
export async function submit(project: string, change: Change, title: string): Promise<boolean | undefined> {
  try {
    await applyChange(project, change);
    notify(t('common.published'));
    return true;
  } catch (error) {
    if (error instanceof ApiError && error.code === 'approval_required') {
      await new Promise<boolean>((done) => {
        proposal.value = { project, changes: [change], title, done };
      });
      return false;
    }
    notify(error instanceof Error ? error.message : String(error), true);
    return error instanceof ApiError && error.outdated ? false : undefined;
  }
}

export const propose = (project: string, title: string, changes: Change[], apply_at?: string) =>
  request('POST', `/projects/${encodeURIComponent(project)}/change-requests`, { title, changes, apply_at });
