// Containers of one product. Everything that is started here has the prefix
// `bf-compare-`, and only these containers are removed.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

export const docker = (...args) =>
  execFileSync('docker', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 28 }).trim();

export async function until(what, check, timeout = 180_000, pause = 200) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try {
      const result = await check();
      if (result) return result;
    } catch (error) {
      last = error;
    }
    await sleep(pause);
  }
  throw new Error(`timeout: ${what}${last ? ` (${last.message})` : ''}`);
}

/** Sends JSON and returns the parsed answer. Errors carry the answer of the server. */
export async function send(method, url, body, headers = {}) {
  const response = await fetch(url, {
    method,
    headers: { 'Content-Type': 'application/json', ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`${method} ${new URL(url).pathname}: ${response.status} ${text.slice(0, 600)}`);
  let answer;
  try { answer = text && JSON.parse(text); } catch { answer = text; }
  return Object.assign(Object(answer), { cookies: response.headers.getSetCookie() });
}

export class Containers {
  names = [];

  constructor(product, network) {
    this.prefix = `bf-compare-${product}`;
    this.ownNetwork = !network;
    this.network = network ?? this.prefix;
    this.remove();
    if (this.ownNetwork) docker('network', 'create', this.network);
  }

  /** `files`: path in the container → content. Copied, because file events do not pass through mounts on every system. */
  run(role, { image, env = {}, ports = [], files = {}, args = [] }) {
    const name = `${this.prefix}-${role}`;
    docker('create', '--name', name, '--network', this.network, '--network-alias', role,
      ...Object.entries(env).flatMap(([key, value]) => ['-e', `${key}=${value}`]),
      ...ports.flatMap((port) => ['-p', `127.0.0.1::${port}`]), image, ...args);
    this.names.push(name);
    for (const [path, content] of Object.entries(files)) this.write(role, path, content);
    docker('start', name);
    return Object.fromEntries(ports.map((port) => [port, Number(docker('port', name, String(port)).split('\n')[0].split(':').pop())]));
  }

  /** A database that accepts connections. A server that has to restart would get another port. */
  async postgres({ image, env = {}, files }) {
    this.run('db', { image, files, env: { POSTGRES_PASSWORD: 'local-only', ...env } });
    // It listens on TCP only after its scripts for the first start.
    await until('database', () => docker('exec', `${this.prefix}-db`, 'pg_isready', '-h', '127.0.0.1'), 60_000);
  }

  write(role, path, content) {
    const directory = mkdtempSync(join(tmpdir(), 'bf-compare-'));
    try {
      writeFileSync(join(directory, 'file'), content, { mode: 0o644 });
      docker('cp', join(directory, 'file'), `${this.prefix}-${role}:${path}`);
    } finally {
      rmSync(directory, { recursive: true });
    }
  }

  logs() {
    return this.names.map((name) => `--- ${name}\n${execFileSync('docker', ['logs', '--tail', '25', name], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })}`).join('\n');
  }

  /** Every server of the product is gone, as in an outage. */
  stop() {
    docker('stop', '-t', '2', ...this.names);
  }

  remove() {
    const names = docker('ps', '-aq', '--filter', `name=^${this.prefix}-`).split('\n').filter(Boolean);
    if (names.length) docker('rm', '-f', '-v', ...names);
    if (this.ownNetwork && docker('network', 'ls', '-q', '--filter', `name=^${this.prefix}$`)) docker('network', 'rm', this.network);
  }
}
