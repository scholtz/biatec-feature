import { createHash, createHmac, timingSafeEqual } from 'node:crypto';
import type { Logger } from '@openfeature/server-sdk';
import { type CopyStore, isSavedAt, type Saved } from './copy.js';
import { Deletions } from './deletions.js';
import type { Snapshot } from './source.js';

/** The three commands that the copy needs. A client of the package `redis` (node-redis) has them. */
export interface RedisCommands {
  get(key: string): Promise<unknown>;
  set(key: string, value: string, options?: { PX: number }): Promise<unknown>;
  del(key: string): Promise<unknown>;
}

export interface RedisCopyOptions {
  /** `redis://` or `rediss://` address. The provider connects with the package `redis`, which you install. */
  url?: string;
  /** Or a client that you have connected. The provider does not close it. */
  client?: RedisCommands;
  /** What the names of the keys in Redis begin with. Default `biatec:feature:copy:`. */
  prefix?: string;
  /** Milliseconds that the connection or one command may take. Default 1000. */
  timeout?: number;
}

export interface RedisCopyContext {
  /** The SDK key. The content is signed with it; it is never stored. */
  key: string;
  /** Redis deletes the copy after this time, in milliseconds. */
  maxAge?: number;
  logger?: Logger;
  now?: () => number;
}

/** What of a client of `redis` that this made itself is used beyond the commands. */
interface OwnClient extends RedisCommands {
  readonly isReady: boolean;
  connect(): Promise<unknown>;
  on(event: 'error', listener: (error: Error) => void): unknown;
  destroy?(): unknown;
  disconnect?(): unknown;
}

const DEFAULT_TIMEOUT = 1000;
const DEFAULT_PREFIX = 'biatec:feature:copy:';

function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error(`Redis did not answer within ${ms} ms`)), ms); }),
  ]).finally(() => clearTimeout(timer));
}

// For each Redis, which is the client of the application or an address.
const byClient = new WeakMap<RedisCommands, Deletions>();
const byUrl = new Map<string, Deletions>();

function deletionsOf({ client, url }: RedisCopyOptions): Deletions {
  const known = client ? byClient.get(client) : byUrl.get(url!);
  if (known) return known;
  const deletions = new Deletions();
  if (client) byClient.set(client, deletions);
  else byUrl.set(url!, deletions);
  return deletions;
}

/**
 * The last flags in Redis, for applications without a disk that outlives them. The name of the key tells
 * the edge, the project and the SDK key; only hashes of them are kept. The content is signed with the SDK
 * key, which is not in Redis, so that somebody who can only write to Redis cannot change the flags.
 * Every command has a time limit, and no failure of Redis reaches the application.
 */
export class RedisCopy implements CopyStore {
  private readonly id: string;
  private readonly name: string;
  private readonly timeout: number;
  private readonly now: () => number;
  private connection?: Promise<{ client: OwnClient; connected: Promise<unknown> }>;
  private readonly deletions: Deletions;

  /**
   * @param source tells which flags these are, as for `DiskCopy`
   */
  constructor(private readonly options: RedisCopyOptions, source: string, private readonly context: RedisCopyContext) {
    if (!options.url === !options.client) throw new Error('Redis needs either url or client');
    this.id = createHash('sha256').update(source).digest('hex');
    this.name = `${options.prefix ?? DEFAULT_PREFIX}${this.id}`;
    this.timeout = options.timeout ?? DEFAULT_TIMEOUT;
    this.now = context.now ?? Date.now;
    this.deletions = deletionsOf(options);
  }

  async read(): Promise<Saved | undefined> {
    try {
      // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
      const wanted = this.deletions.of(this.name);
      if (wanted) {
        await this.command((client) => client.del(this.name));
        this.deletions.done(this.name, wanted);
        return undefined;
      }
      const text = await this.command((client) => client.get(this.name));
      if (text === null || text === undefined) return undefined;
      const { version, body, mac } = JSON.parse(String(text)) as { version?: unknown; body?: unknown; mac?: unknown };
      if (version !== 1 || typeof body !== 'string' || typeof mac !== 'string') return undefined;
      const expected = Buffer.from(this.sign(body));
      const given = Buffer.from(mac);
      if (expected.length !== given.length || !timingSafeEqual(expected, given)) {
        this.context.logger?.warn('Biatec Feature: the copy of the flags in Redis was not written with this key');
        return undefined;
      }
      const content = JSON.parse(body) as Partial<Saved> & { id?: unknown };
      if (content.id !== this.id || typeof content.flags !== 'string' || !isSavedAt(content.savedAt)) return undefined;
      const context = content.context && typeof content.context === 'object' && !Array.isArray(content.context) ? content.context : undefined;
      return { flags: content.flags, context, savedAt: content.savedAt };
    } catch (error) {
      this.context.logger?.warn(`Biatec Feature: the copy of the flags cannot be read from Redis: ${(error as Error).message}`);
      return undefined;
    }
  }

  async write(snapshot: Snapshot): Promise<void> {
    const body = JSON.stringify({ id: this.id, flags: snapshot.flags, context: snapshot.context, savedAt: this.now() });
    const value = JSON.stringify({ version: 1, body, mac: this.sign(body) });
    const { maxAge } = this.context;
    // A deletion that is asked for while this is written still counts.
    const replaced = this.deletions.of(this.name);
    const asked = this.deletions.times(this.name);
    let sent: Promise<unknown> | undefined;
    try {
      await this.command((client) => (sent = maxAge !== undefined && maxAge > 0 && Number.isFinite(maxAge)
        ? client.set(this.name, value, { PX: Math.ceil(maxAge) })
        : client.set(this.name, value)));
    } catch (error) {
      if (sent) this.givenUp(sent, asked);
      throw error;
    }
    this.deletions.done(this.name, replaced);
  }

  /**
   * A time limit does not take a command back: a `SET` that was given up can arrive after a deletion,
   * and bring the flags of a refused key back. Once it has ended, the copy is deleted again, if that
   * was asked for since the write began.
   */
  private givenUp(sent: Promise<unknown>, asked: number): void {
    const release = this.deletions.hold(this.name);
    void Promise.resolve(sent).catch(() => undefined).then(async () => {
      release();
      if (this.deletions.times(this.name) === asked) return;
      // The store may have been closed meanwhile: then it is closed again.
      const open = this.connection !== undefined;
      await this.clear();
      if (!open) await this.close();
    });
  }

  async clear(): Promise<void> {
    const wanted = this.deletions.want(this.name);
    try {
      await this.command((client) => client.del(this.name));
      this.deletions.done(this.name, wanted);
    } catch (error) {
      this.context.logger?.warn(`Biatec Feature: the copy of the flags was not deleted from Redis: ${(error as Error).message}`);
    }
  }

  async close(): Promise<void> {
    const { connection } = this;
    this.connection = undefined;
    const opened = await connection?.catch(() => undefined);
    try {
      await (opened?.client.destroy ? opened.client.destroy() : opened?.client.disconnect?.());
    } catch {
      // It is not connected.
    }
  }

  private sign(body: string): string {
    return createHmac('sha256', this.context.key).update(body).digest('base64');
  }

  private async command<T>(run: (client: RedisCommands) => Promise<T>): Promise<T> {
    if (this.options.client) return within(run(this.options.client), this.timeout);
    this.connection ??= this.open();
    const opening = this.connection;
    let opened;
    try {
      opened = await opening;
    } catch (error) {
      // The package is missing, or the address cannot be read. Tried again the next time.
      if (this.connection === opening) this.connection = undefined;
      throw error;
    }
    // After a connection that was lost, the client reconnects by itself, and commands fail until then.
    if (!opened.client.isReady) await within(opened.connected, this.timeout);
    return within(run(opened.client), this.timeout);
  }

  private async open(): Promise<{ client: OwnClient; connected: Promise<unknown> }> {
    const { createClient } = await import('redis');
    // Without a queue, a command while Redis is away fails at once instead of waiting for it.
    const client = createClient({ url: this.options.url, disableOfflineQueue: true, socket: { connectTimeout: this.timeout } }) as unknown as OwnClient;
    // Without a listener an error of the connection would end the process.
    client.on('error', (error) => this.context.logger?.debug(`Biatec Feature: Redis: ${error.message}`));
    const connected = client.connect();
    connected.catch(() => undefined);
    return { client, connected };
  }
}
