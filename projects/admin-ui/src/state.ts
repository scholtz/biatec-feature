import { reactive, ref } from 'vue';
import { ApiError, applyChange, get, request } from './api';
import type { Change, Environment, Principal, Project, Role } from './api';
import { t } from './i18n';

export const state = reactive({
  me: null as Principal | null,
  projects: [] as Project[],
  environments: [] as Environment[],
});

export async function loadShared() {
  const [me, projects, environments] = await Promise.all([
    get<Principal>('/auth/me'),
    get<Project[]>('/projects'),
    get<Environment[]>('/environments'),
  ]);
  Object.assign(state, { me, projects, environments });
}

const ranks: Role[] = ['viewer', 'editor', 'approver', 'admin'];

/** Hides actions that the server would refuse. The server decides. */
export function can(role: Role, project?: string, environment?: string) {
  return !!state.me?.grants.some(
    (g) =>
      ranks.indexOf(g.role) >= ranks.indexOf(role) &&
      (g.project === null || g.project === project) &&
      (g.environment === null || g.environment === environment),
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
 * is a mistake in it: then the edits have to stay. After a conflict the page
 * has to load the state of the others first.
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
    return error instanceof ApiError && error.code === 'conflict' ? false : undefined;
  }
}

export const propose = (project: string, title: string, changes: Change[]) =>
  request('POST', `/projects/${encodeURIComponent(project)}/change-requests`, { title, changes });
