import type { Flag } from './ofrep.js';

/** Where the values are kept. `localStorage` is one; the functions may also return promises. */
export interface CacheStore {
  getItem(key: string): string | null | Promise<string | null>;
  setItem(key: string, value: string): void | Promise<void>;
  removeItem(key: string): void | Promise<void>;
}

/** The values of one user. */
export interface Entry {
  /** A digest of whose values these are, see `digest`. */
  who: string;
  /** There is no targeting key. All such contexts share one place. */
  keyless?: boolean;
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

/** A value in one order of the names, so that equal contexts have one text. */
const sorted = (_name: string, value: unknown) => (value && typeof value === 'object' && !Array.isArray(value)
  ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
  : value);

let unreadable = 0;

/**
 * Whose values a context asks for: its targeting key, or without one the whole context, because
 * nothing else tells two users apart.
 */
export function identity(context: { targetingKey?: string }): string {
  if (context.targetingKey) return `key:${context.targetingKey}`;
  try {
    return `context:${JSON.stringify(context, sorted)}`;
  } catch {
    // It cannot be sent either, and is nobody else's.
    return `unreadable:${unreadable++}`;
  }
}

/**
 * What is stored of an identity: its SHA-256, so that the text does not lie in the storage. A key that
 * can be guessed, such as an e-mail address, can still be found by trying. Pages without TLS have no
 * `crypto.subtle`, and get a shorter hash.
 */
export async function digest(text: string): Promise<string> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return hash(text);
  const bytes = new Uint8Array(await subtle.digest('SHA-256', new TextEncoder().encode(text)));
  return [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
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

  async read(identity: string): Promise<Entry | undefined> {
    await this.writing;
    const who = await digest(identity);
    const entry = (await this.entries()).find((each) => each.who === who);
    if (!entry) return undefined;
    const age = Date.now() - entry.savedAt;
    // A time in the future is a clock that went wrong.
    return age <= this.maxAge && age >= -FUTURE_TOLERANCE && Array.isArray(entry.flags) ? entry : undefined;
  }

  write(identity: string, values: Omit<Entry, 'who'>): void {
    this.update(async (entries) => {
      const entry: Entry = { who: await digest(identity), keyless: !identity.startsWith('key:') || undefined, ...values };
      // A context without a key may be another at each visit, and must not push the users out.
      const others = entries.filter((each) => each.who !== entry.who && !(entry.keyless && each.keyless));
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
