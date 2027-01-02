import type { EvaluationContext, FlagValueType, ResolutionDetails } from '@openfeature/server-sdk';

export interface EvaluationCacheOptions {
  /** How many results are kept; the one that was not used the longest is dropped. Default 1000. */
  max?: number;
}

const DEFAULT_MAX = 1000;
// A longer context is rarely repeated, and would fill the memory.
const MAX_KEY = 4096;
const MAX_DEPTH = 32;

/**
 * The context as a text that is the same for the same data, or nothing if it holds something whose
 * effect on an evaluation such a text cannot tell: a function, an instance of a class, a number that is
 * not finite, or a structure that is too large.
 */
function canonical(value: unknown, room: { left: number }, depth: number): string | undefined {
  let text: string | undefined;
  if (value === null || typeof value === 'boolean') text = String(value);
  else if (typeof value === 'string') text = value.length <= room.left ? JSON.stringify(value) : undefined;
  else if (typeof value === 'number') text = Number.isFinite(value) ? String(value) : undefined;
  else if (value === undefined) text = 'u';
  else if (typeof value === 'object' && depth < MAX_DEPTH) {
    const array = Array.isArray(value);
    const prototype = Object.getPrototypeOf(value);
    if (!array && prototype !== Object.prototype && prototype !== null) return undefined;
    const names = array ? undefined : Object.keys(value).sort();
    const length = names ? names.length : (value as unknown[]).length;
    // The brackets and the commas, also of what is empty.
    room.left -= 2 + length;
    if (room.left < 0) return undefined;
    const parts: string[] = [];
    for (let i = 0; i < length; i++) {
      const name = names?.[i];
      if (name !== undefined) {
        room.left -= name.length + 3;
        if (room.left < 0) return undefined;
      }
      const part = canonical((value as Record<string, unknown>)[name ?? i], room, depth + 1);
      if (part === undefined) return undefined;
      parts.push(name === undefined ? part : `${JSON.stringify(name)}:${part}`);
    }
    return array ? `[${parts.join(',')}]` : `{${parts.join(',')}}`;
  }
  if (text === undefined) return undefined;
  room.left -= text.length;
  return room.left < 0 ? undefined : text;
}

const copyValue = <T>(value: T): T => (typeof value === 'object' && value !== null ? structuredClone(value) : value);

/** Results of evaluations in memory. It knows nothing of the flags: whoever loads other flags clears it. */
export class EvaluationCache {
  private readonly entries = new Map<string, ResolutionDetails<unknown>>();
  private readonly max: number;

  constructor(options: EvaluationCacheOptions) {
    this.max = options.max ?? DEFAULT_MAX;
    // Anything else, such as NaN from a setting that is not a number, would leave the cache without a bound.
    if (!Number.isInteger(this.max) || this.max < 0) throw new Error('cache.max must be a whole number of 0 or more');
  }

  /** What an evaluation is kept under, or nothing if it cannot be kept. */
  key(type: FlagValueType, flagKey: string, context: EvaluationContext): string | undefined {
    try {
      const text = canonical(context, { left: MAX_KEY }, 0);
      // Escaped characters make the text longer than what was counted on the way.
      return text === undefined || text.length > MAX_KEY ? undefined : JSON.stringify([type, flagKey, text]);
    } catch {
      // A getter that throws, for example.
      return undefined;
    }
  }

  /** The kept answer, with the reason `CACHED`. */
  get<T>(key: string): ResolutionDetails<T> | undefined {
    const kept = this.entries.get(key) as ResolutionDetails<T> | undefined;
    if (!kept) return undefined;
    // Moved to the end: the first one is the next to be dropped.
    this.entries.delete(key);
    this.entries.set(key, kept);
    return { ...kept, value: copyValue(kept.value), reason: 'CACHED' };
  }

  set<T>(key: string, details: ResolutionDetails<T>): void {
    if (this.max < 1) return;
    if (this.entries.size >= this.max) this.entries.delete(this.entries.keys().next().value!);
    this.entries.set(key, { ...details, value: copyValue(details.value) });
  }

  clear(): void {
    this.entries.clear();
  }
}
