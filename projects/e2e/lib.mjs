import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';

export const state = new URL('.tmp/state.json', import.meta.url);
export const api = ['http://127.0.0.1:18081', 'http://127.0.0.1:18082'];
export const edge = ['http://127.0.0.1:18091', 'http://127.0.0.1:18092', 'http://127.0.0.1:18093'];
export const adminPassword = 'local-only-password';

// Calls `work` with 0 to `count` - 1. In groups, because Docker Desktop refuses
// connections when hundreds are opened at the same moment.
export async function inGroups(count, work) {
  for (let first = 0; first < count; first += 50) {
    await Promise.all(Array.from({ length: Math.min(50, count - first) }, (_, i) => work(first + i)));
  }
}

export function compose(args, env = {}, options = {}) {
  const files = ['-f', '../../compose.yaml'];
  const { DATABASE } = process.env;
  if (DATABASE) files.push('-f', `../../compose.${DATABASE}.yaml`);
  return execFileSync('docker', ['compose', ...files, ...args], {
    cwd: new URL('.', import.meta.url),
    env: { ...process.env, ...savedEnv(), ...env },
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  });
}

export function savedEnv() {
  try {
    return JSON.parse(readFileSync(state, 'utf8')).env;
  } catch {
    return {};
  }
}

export async function until(what, check, timeout = 30_000) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try {
      const result = await check();
      if (result) return result;
    } catch (error) {
      last = error;
    }
    await sleep(100);
  }
  throw new Error(`timeout: ${what}${last ? ` (${last.message})` : ''}`);
}

/** Session of a user. Requests alternate between both control planes. */
export class Session {
  #cookie;
  #turn = 0;

  static async login(username, password, method = 'local') {
    const session = new Session();
    const response = await session.raw('POST', '/auth/login', { username, password, method });
    if (!response.ok) throw Object.assign(new Error(`login: ${response.status}`), { status: response.status });
    session.#cookie = response.headers.get('set-cookie').split(';')[0];
    return session;
  }

  static fromCookie(cookie) {
    const session = new Session();
    session.#cookie = cookie;
    return session;
  }

  raw(method, path, body) {
    const base = api[this.#turn++ % api.length];
    return fetch(`${base}/api/v1${path}`, {
      method,
      headers: {
        'Content-Type': 'application/json',
        'X-Biatec-Client': 'e2e',
        ...(this.#cookie && { Cookie: this.#cookie }),
      },
      body: body && JSON.stringify(body),
    });
  }

  async call(method, path, body) {
    const response = await this.raw(method, path, body);
    const text = await response.text();
    if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${text}`);
    return text && JSON.parse(text);
  }

  /** Creates a project with SDK keys for development. */
  async project(key, flags = []) {
    await this.call('POST', '/projects', { key, name: key });
    for (const flag of flags) await this.call('POST', `/projects/${key}/flags`, flag);
    const keys = {};
    for (const kind of ['server', 'client']) {
      const body = { environment: 'development', kind, name: 'e2e' };
      keys[kind] = (await this.call('POST', `/projects/${key}/sdk-keys`, body)).key;
    }
    return keys;
  }

  async configure(project, flag, config) {
    const path = `/projects/${project}/flags/${flag}`;
    const { version } = (await this.call('GET', path)).environments.development;
    await this.call('PUT', `${path}/environments/development?version=${version}`, config);
  }
}

/** Follows the flow like a browser, up to the way back. Only this machine needs name mapping. */
export async function openIdFlow(subject, claims) {
  const local = (url) => url.replace('http://identity:8090', 'http://127.0.0.1:18090');
  const start = await fetch(`${api[0]}/api/v1/auth/oidc/start`, { redirect: 'manual' });
  const cookie = start.headers.get('set-cookie').split(';')[0];
  const login = await fetch(local(start.headers.get('location')), {
    method: 'POST',
    redirect: 'manual',
    body: new URLSearchParams({ username: subject, claims: JSON.stringify(claims) }),
    headers: { Host: 'identity:8090' },
  });
  return { callback: login.headers.get('location'), cookie };
}

export async function evaluate(base, key, flag, context = {}) {
  const response = await fetch(`${base}/ofrep/v1/evaluate/flags/${flag}`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ context }),
  });
  return { status: response.status, body: await response.json().catch(() => null) };
}

export const variant = (name) => ({ enabled: true, fallthrough: { variant: name } });
export const unique = (name) => `${name}-${Date.now().toString(36)}`;
