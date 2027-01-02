import { createHash } from 'node:crypto';
import { FlagdCore } from '@openfeature/flagd-core';
import type { EvaluationContext, JsonValue, Logger, ResolutionDetails } from '@openfeature/server-sdk';

/** The variant of the hidden copy for an answer that a percentage split gave. No flag can have a variant with this name. */
const SPLIT = '\u0000biatec:split';

type Json = null | boolean | number | string | Json[] | Obj;
type Obj = { [key: string]: Json };

const isObject = (node: Json | undefined): node is Obj => typeof node === 'object' && node !== null && !Array.isArray(node);

/** Operators whose answer depends only on their arguments. `var` is looked at for what it reads. */
const PURE = new Set([
  'var', 'missing', 'missing_some', 'if', '==', '===', '!=', '!==', '!', '!!', 'or', 'and', '>', '>=', '<', '<=', 'max', 'min',
  '+', '-', '*', '/', '%', 'map', 'filter', 'reduce', 'all', 'none', 'some', 'merge', 'in', 'cat', 'substr', 'log',
  'starts_with', 'ends_with', 'sem_ver', 'fractional', 'resolve',
]);

/**
 * The flags whose targeting can answer differently for the same context: it reads the time
 * (`$flagd.timestamp`), a name that is only known when it runs, or uses an operator that is not
 * known here, which could do either.
 */
function timeDependent(definition: Obj): string[] {
  const evaluators: Obj = isObject(definition.$evaluators) ? definition.$evaluators : {};
  const fixed = (name: Json | undefined): boolean =>
    typeof name === 'number' || (typeof name === 'string' && name !== '' && (!name.startsWith('$flagd') || name === '$flagd.flagKey'));
  // Whether the node reads the time by itself; the evaluators that it refers to are only collected.
  const timed = (node: Json | undefined, refs: Set<string>): boolean => {
    // All of it is walked, so that no reference is missed after something timed.
    if (Array.isArray(node)) return node.reduce<boolean>((found, item) => timed(item, refs) || found, false);
    if (!isObject(node)) return false;
    return Object.entries(node).reduce((found, [operator, argument]) => {
      if (operator === 'var') {
        const rest = Array.isArray(argument) && timed(argument.slice(1), refs);
        return !fixed(Array.isArray(argument) ? argument[0] : argument) || rest || found;
      }
      if (operator === '$ref' && typeof argument === 'string') {
        refs.add(argument);
        return found;
      }
      return timed(argument, refs) || !PURE.has(operator) || found;
    }, false);
  };

  // Each evaluator is walked once, however often it is referred to: written out, they can be
  // exponentially larger than the document. What is timed then spreads to whoever refers to it.
  const usedBy = new Map<string, string[]>();
  const late: string[] = [];
  for (const [name, evaluator] of Object.entries(evaluators)) {
    const refs = new Set<string>();
    if (timed(evaluator, refs)) late.push(name);
    for (const ref of refs) {
      if (!usedBy.has(ref)) usedBy.set(ref, []);
      usedBy.get(ref)!.push(name);
    }
  }
  const dependent = new Set(late);
  for (const name of late) {
    for (const user of usedBy.get(name) ?? []) {
      if (dependent.has(user)) continue;
      dependent.add(user);
      late.push(user);
    }
  }
  return Object.entries(isObject(definition.flags) ? definition.flags : {})
    .filter(([, flag]) => {
      if (!isObject(flag)) return false;
      const refs = new Set<string>();
      return timed(flag.targeting, refs) || [...refs].some((ref) => dependent.has(ref));
    })
    .map(([key]) => key);
}

/**
 * The flags of the edge, evaluated as `@openfeature/flagd-core` does it, except for one thing: the reason
 * `SPLIT`. The engine of the edge says it when a percentage split decides, flagd-core says
 * `TARGETING_MATCH` for it. For flags that use `fractional`, a hidden copy of the definition is evaluated as
 * well, in which every `fractional` is replaced by a marker. If the copy answers with the marker, a split decided.
 * Flags without `fractional` cost nothing more. The marker is the whole answer of the targeting: where another
 * operator changes the result of `fractional`, for example `cat` with text before it, the reason stays `TARGETING_MATCH`.
 */
export class Flags {
  private core: FlagdCore;
  private probe: FlagdCore;
  private readonly splits = new Set<string>();
  private readonly timed = new Set<string>();
  /** Which version of the flag set is loaded, for observability. */
  private version?: string;
  private warned = false;

  /** @param cached whether answers are kept, so that it has to be known which of them may be */
  constructor(private readonly logger?: Logger, private readonly cached = false) {
    this.core = new FlagdCore(undefined, logger);
    this.probe = new FlagdCore(undefined, logger);
  }

  /** Replaces all flags. Throws, and keeps the flags before, when the text cannot be used. Returns the keys of the flags that changed. */
  load(text: string): string[] {
    // Something that is not a set of flags must not empty the ones in use.
    const parsed: unknown = JSON.parse(text);
    if (!isObject(parsed as Json) || !isObject((parsed as Obj).flags)) throw new Error('the definition has no flags');
    const changed = this.core.setConfigurations(text);
    const probe = new FlagdCore(undefined, this.logger);
    const splits = this.prepare(parsed as Obj, probe);
    this.probe = probe;
    this.timed.clear();
    if (this.cached) for (const key of timeDependent(parsed as Obj)) this.timed.add(key);
    this.version = createHash('sha256').update(text).digest('hex').slice(0, 16);
    this.splits.clear();
    for (const key of splits) this.splits.add(key);
    return changed;
  }

  /** Whether the same context always gives the same answer, until other flags are loaded. */
  cacheable(key: string): boolean {
    return !this.timed.has(key);
  }

  boolean(key: string, fallback: boolean, context: EvaluationContext, logger: Logger): ResolutionDetails<boolean> {
    return this.reason(key, context, logger, this.core.resolveBooleanEvaluation(key, fallback, context, logger));
  }

  string(key: string, fallback: string, context: EvaluationContext, logger: Logger): ResolutionDetails<string> {
    return this.reason(key, context, logger, this.core.resolveStringEvaluation(key, fallback, context, logger));
  }

  number(key: string, fallback: number, context: EvaluationContext, logger: Logger): ResolutionDetails<number> {
    return this.reason(key, context, logger, this.core.resolveNumberEvaluation(key, fallback, context, logger));
  }

  object<T extends JsonValue>(key: string, fallback: T, context: EvaluationContext, logger: Logger): ResolutionDetails<T> {
    return this.reason(key, context, logger, this.core.resolveObjectEvaluation(key, fallback, context, logger));
  }

  private reason<T>(key: string, context: EvaluationContext, logger: Logger, answer: ResolutionDetails<T>): ResolutionDetails<T> {
    // A flag set that names itself (`flagSetId`) also says which version of it answered (Appendix D).
    const metadata = answer.flagMetadata;
    const details = metadata?.flagSetId !== undefined && metadata.version === undefined && this.version
      ? { ...answer, flagMetadata: { ...metadata, version: this.version } }
      : answer;
    if (details.reason !== 'TARGETING_MATCH' || !this.splits.has(key)) return details;
    let decided = false;
    try {
      decided = this.probe.getFlag(key)?.evaluate(context, logger)?.variant === SPLIT;
    } catch {
      // The answer is the one of flagd-core, then.
    }
    return decided ? { ...details, reason: 'SPLIT' } : details;
  }

  /** Loads the hidden copy into `probe`, and tells which flags use a split. */
  private prepare(definition: Obj, probe: FlagdCore): string[] {
    if (!isObject(definition.flags)) return [];
    const evaluators: Obj = isObject(definition.$evaluators) ? definition.$evaluators : {};
    const uses = new Map<string, boolean>();
    const rewrite = (node: Json | undefined, path: string[]): { node: Json | undefined; split: boolean } => {
      if (Array.isArray(node)) {
        const items = node.map((item) => rewrite(item, path));
        return { node: items.map((i) => i.node as Json), split: items.some((i) => i.split) };
      }
      if (!isObject(node)) return { node, split: false };
      const keys = Object.keys(node);
      if (keys.length === 1 && keys[0] === 'fractional') return { node: SPLIT, split: true };
      if (keys.length === 1 && keys[0] === '$ref' && typeof node.$ref === 'string') {
        return { node, split: referenced(node.$ref, path) };
      }
      let split = false;
      const copy: { [key: string]: Json } = {};
      for (const key of keys) {
        const part = rewrite(node[key], path);
        copy[key] = part.node as Json;
        split ||= part.split;
      }
      return { node: copy, split };
    };
    // Whether an evaluator uses a split, also through others. A circle counts as none.
    const referenced = (name: string, path: string[]): boolean => {
      if (uses.has(name)) return uses.get(name)!;
      if (path.includes(name) || !Object.hasOwn(evaluators, name)) return false;
      const result = rewrite(evaluators[name], [...path, name]).split;
      uses.set(name, result);
      return result;
    };

    const flags: Obj = {};
    const keys: string[] = [];
    for (const [key, flag] of Object.entries(definition.flags)) {
      if (!isObject(flag) || flag.targeting === undefined) continue;
      const { node, split } = rewrite(flag.targeting, []);
      if (!split) continue;
      const variants = isObject(flag.variants) ? flag.variants : {};
      const [first] = Object.values(variants);
      flags[key] = { ...flag, targeting: node as Json, variants: { ...variants, [SPLIT]: first ?? null } };
      keys.push(key);
    }
    if (keys.length === 0) {
      this.warned = false;
      return [];
    }
    const rewritten: Obj = {};
    for (const [name, evaluator] of Object.entries(evaluators)) rewritten[name] = rewrite(evaluator, [name]).node as Json;
    try {
      probe.setConfigurations(JSON.stringify({ ...definition, $evaluators: rewritten, flags }));
    } catch (error) {
      // Without the copy, the reasons of all flags are the ones of flagd-core. The flags themselves are not affected.
      if (!this.warned) this.logger?.warn(`Biatec Feature: the reason SPLIT is not available: ${(error as Error).message}`);
      this.warned = true;
      return [];
    }
    this.warned = false;
    return keys;
  }
}
