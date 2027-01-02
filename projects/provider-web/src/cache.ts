import type { Flag } from './ofrep.js';

/** Where the values are kept. `localStorage` is one; the functions may also return promises. */
export interface CacheStore {
  getItem(key: string): string | null | Promise<string | null>;
  setItem(key: string, value: string): void | Promise<void>;
  removeItem(key: string): void | Promise<void>;
}

/** The values of one user. */
export interface Entry {
  /** A hash of the targeting key: the key itself is not stored. */
  who: string;
  savedAt: number;
  etag?: string;
  flags: Flag[];
  metadata: Record<string, unknown>;
  stream?: string;
}

// A browser that several people use keeps the values of a few of them.
const MAX_ENTRIES = 5;
const FUTURE_TOLERANCE = 60_000;

/** Two passes of FNV-1a, because `crypto.subtle` is missing on pages without TLS. */
export function hash(text: string): string {
  let low = 0x811c9dc5;
  let high = 0x27d4eb2f;
  for (let i = 0; i < text.length; i++) {
    low = Math.imul(low ^ text.charCodeAt(i), 0x01000193);
    high = Math.imul(high ^ text.charCodeAt(i), 0x01000193);
  }
  return [low, high].map((part) => (part >>> 0).toString(16).padStart(8, '0')).join('');
}

/** `localStorage`, where the browser allows it. */
export function localStore(): CacheStore | undefined {
  try {
    const storage = (globalThis as { localStorage?: CacheStore }).localStorage;
    // Reading it throws where storage is blocked.
    storage?.getItem('biatec-feature');
    return storage ?? undefined;
  } catch {
    return undefined;
  }
}

/** The entries of one edge, key and domain, as one item of the store. Errors of the store never reach the application. */
export class Cache {
  private writing: Promise<unknown> = Promise.resolve();
  private readonly name: string;

  constructor(
    private readonly store: CacheStore,
    identity: string[],
    private readonly maxAge: number,
    private readonly warn: (message: string) => void,
  ) {
    this.name = `biatec-feature:v1:${hash(JSON.stringify(identity))}`;
  }

  async read(who: string): Promise<Entry | undefined> {
    await this.writing;
    const entry = (await this.entries()).find((each) => each.who === who);
    if (!entry) return undefined;
    const age = Date.now() - entry.savedAt;
    // A time in the future is a clock that went wrong.
    return age <= this.maxAge && age >= -FUTURE_TOLERANCE && Array.isArray(entry.flags) ? entry : undefined;
  }

  write(entry: Entry): void {
    this.update(async (entries) => {
      const others = entries.filter((each) => each.who !== entry.who);
      await this.store.setItem(this.name, JSON.stringify([entry, ...others].slice(0, MAX_ENTRIES)));
    });
  }

  /** Forgets all users: the key is not valid. */
  clear(): void {
    this.update(async () => { await this.store.removeItem(this.name); });
  }

  /** What is being written. */
  written(): Promise<unknown> {
    return this.writing;
  }

  private update(change: (entries: Entry[]) => Promise<void>): void {
    this.writing = this.writing
      .then(async () => change(await this.entries()))
      .catch((error: Error) => this.warn(`the values were not saved: ${error.message}`));
  }

  private async entries(): Promise<Entry[]> {
    try {
      const entries: unknown = JSON.parse((await this.store.getItem(this.name)) ?? '[]');
      return Array.isArray(entries) ? (entries as Entry[]) : [];
    } catch {
      return [];
    }
  }
}
