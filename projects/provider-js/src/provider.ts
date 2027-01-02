import { createHash } from 'node:crypto';
import { types } from 'node:util';
import { FeatureEvents } from '@biatec/feature-events';
import {
  type EvaluationContext,
  ErrorCode,
  type FlagValueType,
  GeneralError,
  type Hook,
  type JsonValue,
  type Logger,
  OpenFeatureEventEmitter,
  type Provider,
  ProviderEvents,
  ProviderFatalError,
  type ResolutionDetails,
  type TrackingEventDetails,
} from '@openfeature/server-sdk';
import { EvaluationCache, type EvaluationCacheOptions } from './cache.js';
import { type CopyStore, DiskCopy, type Saved } from './copy.js';
import { RedisCopy, type RedisCopyOptions } from './redis.js';
import { Flags } from './flags.js';
import { CopyWriter } from './writer.js';
import { type FlagSource, type Failure, GrpcSource, type GrpcSourceOptions, type Snapshot } from './source.js';

export interface BiatecFeatureOptions extends GrpcSourceOptions {
  /** How long a start waits for the edge, in milliseconds, before it uses a saved copy. */
  connectTimeout?: number;
  /**
   * Keeps the last flags, so that an application can start while the edge cannot be reached: in a
   * `directory`, or in `redis` for containers without a disk. Without it nothing is written. Only the
   * application should be able to write there.
   */
  copy?: ({ directory: string; redis?: never } | { redis: RedisCopyOptions; directory?: never }) & {
    /** Older copies are not used, in milliseconds. Without it a copy never expires. */
    maxAge?: number;
    /**
     * While the edge can be reached, the copy is written again this often (milliseconds, default five
     * minutes), because the stream sends nothing when the flags do not change. So the age of a copy is the
     * time since the edge was last reachable.
     */
    refresh?: number;
  };
  /**
   * Keeps results in memory and answers the same evaluation again with the reason `CACHED`, until the
   * flags change. Off by default. See `EvaluationCacheOptions`.
   */
  cache?: boolean | EvaluationCacheOptions;
  /**
   * Declares the provider domain-scoped: it can be bound to one domain only, and the saved copy
   * belongs to that domain.
   */
  domainScoped?: boolean;
  /**
   * Address of the HTTP port of the edge, usually 8080. With it the provider reports exposures for
   * experiments and delivers what `client.track()` records. Without it nothing is sent.
   */
  url?: string;
  /** Milliseconds between deliveries of events. */
  flushInterval?: number;
  /** Milliseconds that closing waits for the last events. Default 5000. */
  closeTimeout?: number;
  logger?: Logger;
}

/** Collects experiment data and delivers it in the background. `FeatureEvents` of `@biatec/feature-events` is one. */
export interface Collector {
  readonly hook: Hook;
  track(name: string, targetingKey: string, value?: number, fields?: Record<string, unknown>): void;
  close(): Promise<void>;
}

/** What a test replaces. */
export interface Parts {
  source?: FlagSource;
  store?: CopyStore;
  now?: () => number;
  /** Creates the collector when the provider starts. */
  collector?: () => Collector;
}

const DEFAULT_CONNECT_TIMEOUT = 2000;
const DEFAULT_REFRESH = 5 * 60_000;
const DEFAULT_CLOSE_TIMEOUT = 5000;
const FUTURE_TOLERANCE = 60_000;
// Whatever the settings say, the copy is not written more often than this.
const MIN_REFRESH = 1000;

/** What is looked into for dates: plain objects and arrays. Anything else, such as a request of a web server, is not read. */
function isPlain(value: unknown): value is object {
  if (typeof value !== 'object' || value === null) return false;
  if (Array.isArray(value)) return true;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

/** A getter that throws is a value that is not there, and does not keep the others from being read. */
function read(value: object, name: string): unknown {
  try {
    return (value as Record<string, unknown>)[name];
  } catch {
    return undefined;
  }
}

function holdsDate(value: unknown, seen: Set<object>): boolean {
  if (types.isDate(value)) return true;
  if (!isPlain(value) || seen.has(value)) return false;
  seen.add(value);
  return Object.keys(value).some((name) => holdsDate(read(value, name), seen));
}

function copyWithText(value: unknown, copies: Map<object, unknown>): unknown {
  if (types.isDate(value)) return Number.isNaN(value.getTime()) ? null : value.toISOString();
  if (!isPlain(value)) return value;
  if (copies.has(value)) return copies.get(value);
  // Noted before it is filled, so that an object that contains itself refers to its copy.
  const copy: object = Array.isArray(value) ? new Array(value.length) : {};
  copies.set(value, copy);
  for (const name of Object.keys(value)) {
    Object.defineProperty(copy, name, { value: copyWithText(read(value, name), copies), enumerable: true, writable: true, configurable: true });
  }
  return copy;
}

/**
 * The context with each `Date` as the ISO 8601 text that date conditions compare, as the edge receives
 * it over OFREP. `@openfeature/flagd-core` would see an object, and no condition would hold. A context
 * without a `Date` is returned as it is, so that most evaluations copy nothing.
 */
function withDates(context: EvaluationContext): EvaluationContext {
  try {
    return (holdsDate(context, new Set()) ? copyWithText(context, new Map()) : context) as EvaluationContext;
  } catch {
    // Too deep to walk, for example. It is evaluated as it is.
    return context;
  }
}

const silent: Logger = { error() {}, warn() {}, info() {}, debug() {} };

function deferred() {
  let yes!: () => void;
  let no!: (error: Error) => void;
  const promise = new Promise<void>((resolve, reject) => { yes = resolve; no = reject; });
  // Rejected before anybody waits, when the start has timed out.
  promise.catch(() => undefined);
  const start = {
    promise,
    /** Whether the start has ended, one way or the other. */
    settled: false,
    resolve: () => { start.settled = true; yes(); },
    reject: (error: Error) => { start.settled = true; no(error); },
  };
  return start;
}

type Phase =
  /** Nothing from the edge or from a copy yet. */
  | 'starting'
  | 'ready'
  /** The flags are from a copy, or the edge cannot be reached for now. */
  | 'stale'
  /** The edge refused, or there was nothing to start from. */
  | 'error'
  /** The settings can never work. */
  | 'fatal';

/**
 * Evaluates flags in the process, with the flags that the edge sends, as the
 * in-process provider of flagd does. When the edge cannot be reached at the
 * start, it uses the copy of the last flags, if the application asked for one.
 */
export class BiatecFeatureProvider implements Provider {
  /** Frozen, because hooks see it (specification 4.2.2.3). */
  readonly metadata = Object.freeze({ name: 'Biatec Feature' } as const);
  readonly runsOn = 'server';
  /**
   * This provider emits `PROVIDER_READY` and `PROVIDER_ERROR` of its initialization itself (specification
   * 2.8.2 and 2.8.3). SDKs that know this marker do not emit them as well; server SDK 1.23.0 does not know it.
   */
  readonly emitsLifecycleEvents = true;
  readonly events = new OpenFeatureEventEmitter();
  readonly hooks: Hook[];

  private readonly logger: Logger;
  private readonly source: FlagSource;
  private store?: CopyStore;
  private readonly testStore?: CopyStore;
  private domain?: string;
  private storeDomain?: string;
  private readonly cache?: EvaluationCache;
  private readonly now: () => number;
  private readonly createCollector?: () => Collector;
  private collector?: Collector;
  private warnedEvents = false;
  private flags: Flags;
  private context: Record<string, unknown> = {};
  private phase: Phase = 'starting';
  private abort?: AbortController;
  private first = deferred();
  private copyRead?: Promise<void>;
  private current?: Snapshot;
  private refresher?: ReturnType<typeof setInterval>;
  private connectTimer?: ReturnType<typeof setTimeout>;
  private lastSaved = '';
  private writer?: CopyWriter;

  constructor(private readonly options: BiatecFeatureOptions, parts: Parts = {}) {
    this.logger = options.logger ?? silent;
    this.now = parts.now ?? Date.now;
    this.source = parts.source ?? new GrpcSource(options);
    this.testStore = parts.store;
    const { copy, cache } = options;
    if (copy && Boolean(copy.directory) === Boolean(copy.redis)) throw new Error('copy needs either directory or redis');
    this.openStore();
    if (cache) this.cache = new EvaluationCache(cache === true ? {} : cache);
    this.flags = this.noFlags();
    const { url, key, flushInterval } = options;
    this.createCollector = parts.collector ?? (url ? () => new FeatureEvents({ baseUrl: url, key: String(key).trim(), flushInterval }) as Collector : undefined);
    this.hooks = [
      // Values that the edge adds, such as the region, win over those of the application.
      { before: () => this.context as EvaluationContext },
      // The exposure of experiments, for flags that the edge does not evaluate.
      {
        after: (context, details, hints) => {
          if (!this.collector && details.flagMetadata?.biatecExposure === true) this.noEvents();
          this.collector?.hook.after?.(context, details, hints);
        },
      },
    ];
  }

  private noFlags(): Flags {
    return new Flags(this.logger, this.cache !== undefined);
  }

  get domainScoped(): boolean {
    return this.options.domainScoped === true;
  }

  /** A store and its writer for a run. The writes of the run before, if any, come first. */
  private openStore(): void {
    this.store = this.createStore();
    this.writer = this.store && new CopyWriter(this.store, (error) => {
      this.lastSaved = '';
      this.logger.warn(`Biatec Feature: the copy of the flags was not saved: ${error.message}`);
    }, this.writer?.idle());
  }

  private createStore(): CopyStore | undefined {
    const { options } = this;
    const { copy } = options;
    if (this.testStore || !copy) return this.testStore;
    // The key is part of the name, so that two keys without a project do not share a copy.
    const parts = [options.address, options.project ?? '', createHash('sha256').update(String(options.key ?? '').trim()).digest('hex')];
    if (this.storeDomain !== undefined) parts.push(this.storeDomain);
    const source = JSON.stringify(parts);
    return copy.redis
      ? new RedisCopy(copy.redis, source, { key: String(options.key ?? '').trim(), maxAge: copy.maxAge, logger: this.logger, now: this.now })
      : new DiskCopy(copy.directory!, source, this.now);
  }

  /** Lets `client.track()` of OpenFeature reach the edge. Events without a targeting key belong to nobody and are left out. */
  track(name: string, context: EvaluationContext, details?: TrackingEventDetails): void {
    if (!this.collector) this.noEvents();
    const { value, ...fields } = details ?? {};
    if (context.targetingKey) this.collector?.track(name, context.targetingKey, value, fields);
  }

  /** Experiment data that goes nowhere is a mistake that nothing else would show. Said once. */
  private noEvents(): void {
    // With an address there is a collector, only not now: before the start, or after the close.
    if (this.warnedEvents || this.createCollector) return;
    this.warnedEvents = true;
    this.logger.warn('Biatec Feature: exposures and tracked events are not sent, because the option url is not set');
  }

  async initialize(_context?: EvaluationContext, domain?: string): Promise<void> {
    if (this.abort) {
      // Called again. A start under way is shared, and a fatal one stays as it ended.
      if (!this.first.settled || this.phase === 'fatal') return this.first.promise;
      // Flags have arrived, perhaps after the start had failed.
      if (this.phase !== 'error') return;
      // There is nothing to evaluate: a new attempt. A run is closed before `onClose` first waits.
      void this.onClose();
    }
    const run = new AbortController();
    this.abort = run;
    const scope = this.domainScoped ? domain : undefined;
    if (scope !== this.storeDomain) {
      this.storeDomain = scope;
      this.openStore();
    }
    this.collector ??= this.createCollector?.();
    // Kept here as well: the run may be closed and another one started before this one is over.
    const connectTimer = setTimeout(() => void this.giveUp(run), this.options.connectTimeout ?? DEFAULT_CONNECT_TIMEOUT);
    this.connectTimer = connectTimer;
    if (this.store) {
      // Often enough for the age of a copy to mean something.
      const { maxAge, refresh } = this.options.copy ?? {};
      this.refresher = setInterval(() => {
        if (this.phase === 'ready' && this.current) this.save(this.current, true);
      }, Math.max(MIN_REFRESH, refresh ?? Math.min(DEFAULT_REFRESH, (maxAge ?? Infinity) / 4)) || DEFAULT_REFRESH);
      (this.refresher as { unref?: () => void }).unref?.();
    }
    const { first } = this;
    try {
      try {
        this.source.watch(
          {
            snapshot: (snapshot) => { if (this.abort === run) this.received(snapshot); },
            failure: (failure) => { if (this.abort === run) this.failed(failure); },
          },
          run.signal,
        );
      } catch (error) {
        // A source that cannot even start leaves nothing running.
        await this.onClose();
        throw error;
      }
      await first.promise;
    } catch (error) {
      // Specification 2.8.3: said by the provider, before the start fails. Not when another run has begun
      // meanwhile: its listeners would take it for their own.
      if (this.abort === run || this.abort === undefined) {
        const { message, code } = error as Error & { code?: ErrorCode };
        this.events.emit(ProviderEvents.Error, { message, errorCode: code ?? ErrorCode.GENERAL });
      }
      throw error;
    } finally {
      clearTimeout(connectTimer);
    }
    // Specification 2.8.2: said by the provider, before the start returns. A start from a copy is reported
    // as stale right after. Not for a run that has been closed meanwhile.
    if (this.abort === run) this.events.emit(ProviderEvents.Ready, {});
  }

  async onClose(): Promise<void> {
    // Everything of this run is taken and reset before the first `await`: the SDK does not wait for a
    // provider that it replaces, and may initialize it again while it is still closing.
    const { abort, collector, store, writer, first } = this;
    this.abort = undefined;
    this.collector = undefined;
    abort?.abort();
    clearInterval(this.refresher);
    clearTimeout(this.connectTimer);
    this.cache?.clear();
    this.flags = this.noFlags();
    this.context = {};
    this.current = undefined;
    this.phase = 'starting';
    this.first = deferred();
    this.copyRead = undefined;
    this.lastSaved = '';
    this.openStore();
    // Somebody who still waits for the start is told.
    first.reject(new GeneralError('the provider was closed'));

    // The store is closed once its writes are done, also when nobody waits for that any more. The store
    // of a test is the same for every run and is left open.
    const saved = writer?.idle().then(() => (store === this.testStore ? undefined : store?.close?.()));
    // A server or a store that does not answer must not keep the application from stopping.
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([
      Promise.all([saved, collector?.close().catch(() => undefined)]),
      new Promise<void>((resolve) => { timer = setTimeout(resolve, this.options.closeTimeout ?? DEFAULT_CLOSE_TIMEOUT); }),
    ]);
    clearTimeout(timer);
  }

  resolveBooleanEvaluation(flagKey: string, defaultValue: boolean, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<boolean>> {
    return this.resolve('boolean', flagKey, defaultValue, context, (merged) => this.flags.boolean(flagKey, defaultValue, merged, logger));
  }

  resolveStringEvaluation(flagKey: string, defaultValue: string, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<string>> {
    return this.resolve('string', flagKey, defaultValue, context, (merged) => this.flags.string(flagKey, defaultValue, merged, logger));
  }

  resolveNumberEvaluation(flagKey: string, defaultValue: number, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<number>> {
    return this.resolve('number', flagKey, defaultValue, context, (merged) => this.flags.number(flagKey, defaultValue, merged, logger));
  }

  resolveObjectEvaluation<T extends JsonValue>(flagKey: string, defaultValue: T, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<T>> {
    return this.resolve('object', flagKey, defaultValue, context, (merged) => this.flags.object(flagKey, defaultValue, merged, logger));
  }

  private resolve<T>(type: FlagValueType, flagKey: string, defaultValue: T, context: EvaluationContext, evaluate: (context: EvaluationContext) => ResolutionDetails<T>): Promise<ResolutionDetails<T>> {
    // A promise that rejects when the evaluation throws, as the SDK expects of a provider.
    return new Promise((resolve) => {
      // The SDK answers these itself; a caller such as a multi-provider may not.
      if (this.phase === 'starting' || this.phase === 'fatal') {
        const fatal = this.phase === 'fatal';
        return resolve({
          value: defaultValue,
          reason: 'ERROR',
          errorCode: fatal ? ErrorCode.PROVIDER_FATAL : ErrorCode.PROVIDER_NOT_READY,
          errorMessage: fatal ? 'the settings of the provider cannot be used' : 'the provider is not initialized',
          flagMetadata: {},
        });
      }
      const merged = withDates(context);
      const id = this.cache && this.flags.cacheable(flagKey) ? this.cache.key(type, flagKey, merged) : undefined;
      if (id === undefined) return resolve(evaluate(merged));
      const hit = this.cache!.get<T>(id);
      if (hit) return resolve(hit);
      const details = evaluate(merged);
      // Only an answer that the flag gave: an error, or the default of the caller, is evaluated again.
      if (details.errorCode === undefined && details.variant !== undefined && details.reason !== 'DISABLED') this.cache!.set(id, details);
      resolve(details);
    });
  }

  private received(snapshot: Snapshot): void {
    if (this.phase === 'fatal') return;
    let changed: string[];
    try {
      changed = this.flags.load(snapshot.flags);
    } catch (error) {
      // The flags before stay in use.
      this.logger.error(`Biatec Feature: the flags that the edge sent cannot be read: ${(error as Error).message}`);
      return;
    }
    this.cache?.clear();
    this.context = snapshot.context ?? {};
    this.current = snapshot;
    const before = this.phase;
    // After a start from the copy or an outage, the copy says again that the edge confirmed it.
    this.save(snapshot, before !== 'ready');
    this.phase = 'ready';
    if (before === 'starting') {
      this.first.resolve();
    } else if (before !== 'ready') {
      this.events.emit(ProviderEvents.Ready, { message: 'the edge can be reached again' });
    }
    if (before !== 'starting' && changed.length > 0) this.events.emit(ProviderEvents.ConfigurationChanged, { flagsChanged: changed });
  }

  private failed(failure: Failure): void {
    this.logger.warn(`Biatec Feature: ${failure.refused ? 'the edge refuses' : 'the edge cannot be reached'}: ${failure.message}`);
    if (failure.refused) {
      // Not a matter of the network: the key or the project is not valid, so the flags are not trusted.
      const before = this.phase;
      // A key that the edge refuses may be accepted later, for example when an organization is no longer
      // blocked, so the provider keeps asking. Settings that cannot be used never change.
      this.phase = failure.fatal ? 'fatal' : 'error';
      if (failure.fatal) this.abort?.abort();
      this.cache?.clear();
      this.flags = this.noFlags();
      this.context = {};
      this.current = undefined;
      this.lastSaved = '';
      this.writer?.clear();
      if (before === 'starting') {
        const message = `the edge refuses this key: ${failure.message}`;
        void this.failStart(this.first, failure.fatal ? new ProviderFatalError(message) : new GeneralError(message));
      } else if (before !== this.phase) {
        this.events.emit(ProviderEvents.Error, { message: failure.message, errorCode: failure.fatal ? ErrorCode.PROVIDER_FATAL : ErrorCode.GENERAL });
      }
    } else if (this.phase === 'starting') {
      void this.useCopy();
    } else if (this.phase === 'ready') {
      this.phase = 'stale';
      this.events.emit(ProviderEvents.Stale, { message: failure.message });
    }
  }

  /**
   * Fails the start, but not before the copy is deleted: an application may end its process as soon as
   * the start has failed, and the flags of a key that was refused must not stay. A store that does not
   * answer is not waited for longer than closing waits.
   */
  private async failStart(start: ReturnType<typeof deferred>, error: Error): Promise<void> {
    if (!this.writer) return start.reject(error);
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([
      this.writer.idle(),
      new Promise<void>((resolve) => { timer = setTimeout(resolve, this.options.closeTimeout ?? DEFAULT_CLOSE_TIMEOUT); }),
    ]);
    clearTimeout(timer);
    // The edge may have accepted the key in the meantime.
    if (this.first === start && this.phase === 'ready') start.resolve();
    else start.reject(error);
  }

  /** The start has waited long enough. */
  private async giveUp(run: AbortController): Promise<void> {
    // A read that began when the connection failed, and found nothing, is tried once more: the store
    // may have been away for a moment.
    const early = this.copyRead !== undefined;
    await this.useCopy();
    if (early && this.abort === run && this.phase === 'starting') {
      this.copyRead = undefined;
      await this.useCopy();
    }
    if (this.abort !== run || this.phase !== 'starting') return;
    this.phase = 'error';
    this.first.reject(new GeneralError(`the edge cannot be reached within ${this.options.connectTimeout ?? DEFAULT_CONNECT_TIMEOUT} ms${this.store ? ', and there is no usable copy of the flags' : ''}`));
  }

  /** Starts from the saved flags; calls while a read is under way wait for it. The edge may still answer, and then replaces them. */
  private useCopy(): Promise<void> {
    if (!this.store) return Promise.resolve();
    this.copyRead ??= this.startFromCopy(this.store);
    return this.copyRead;
  }

  private async startFromCopy(store: CopyStore): Promise<void> {
    const run = this.abort;
    // After the writes of a run that closed: it may have had to delete the copy.
    await this.writer?.idle();
    if (this.abort !== run) return;
    const saved = await store.read();
    if (this.abort !== run || !run || this.phase !== 'starting') return;
    if (!saved) {
      this.logger.warn('Biatec Feature: there is no copy of the flags to start from');
      return;
    }
    if (this.expired(saved)) return;
    try {
      this.flags.load(saved.flags);
    } catch {
      this.logger.warn('Biatec Feature: the copy of the flags cannot be read');
      return;
    }
    this.cache?.clear();
    this.context = saved.context ?? {};
    this.lastSaved = this.fingerprint(saved);
    this.phase = 'stale';
    this.logger.warn('Biatec Feature: starting with the copy of the flags');
    this.first.resolve();
    // After the start: the SDK would take the state for ready again. Not if the edge has answered by then.
    setImmediate(() => {
      if (this.phase === 'stale' && this.abort === run) this.events.emit(ProviderEvents.Stale, { message: 'the flags are from a copy' });
    });
  }

  private expired(saved: Saved): boolean {
    const { maxAge } = this.options.copy ?? {};
    const age = this.now() - saved.savedAt;
    // A time in the future is a clock that went wrong, or a file that somebody made.
    if (maxAge === undefined || (age <= maxAge && age >= -FUTURE_TOLERANCE)) return false;
    this.logger.warn('Biatec Feature: the copy of the flags is too old to use');
    return true;
  }

  private fingerprint(snapshot: Snapshot): string {
    return JSON.stringify([snapshot.flags, snapshot.context ?? null]);
  }

  private save(snapshot: Snapshot, always = false): void {
    if (!this.writer) return;
    const fingerprint = this.fingerprint(snapshot);
    if (fingerprint === this.lastSaved && !always) return;
    this.lastSaved = fingerprint;
    this.writer.write(snapshot);
  }
}
