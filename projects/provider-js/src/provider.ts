import { createHash } from 'node:crypto';
import { types } from 'node:util';
import { FeatureEvents } from '@biatec/feature-events';
import {
  type EvaluationContext,
  ErrorCode,
  GeneralError,
  type Hook,
  type JsonValue,
  type Logger,
  OpenFeatureEventEmitter,
  type Provider,
  ProviderEvents,
  type ResolutionDetails,
  type TrackingEventDetails,
} from '@openfeature/server-sdk';
import { type CopyStore, DiskCopy, type Saved } from './copy.js';
import { Flags } from './flags.js';
import { type FlagSource, type Failure, GrpcSource, type GrpcSourceOptions, type Snapshot } from './source.js';

export interface BiatecFeatureOptions extends GrpcSourceOptions {
  /** How long a start waits for the edge, in milliseconds, before it uses a saved copy. */
  connectTimeout?: number;
  /**
   * Keeps the last flags in this directory, so that an application can start while the edge cannot be
   * reached. Without it nothing is written. Only the user of the application should be able to write there.
   */
  copy?: {
    directory: string;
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
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
  // Rejected before anybody waits, when the start has timed out.
  promise.catch(() => undefined);
  return { promise, resolve, reject };
}

type Phase =
  /** Nothing from the edge or from a copy yet. */
  | 'starting'
  | 'ready'
  /** The flags are from a copy, or the edge cannot be reached for now. */
  | 'stale'
  /** The edge refused, or there was nothing to start from. */
  | 'error';

/**
 * Evaluates flags in the process, with the flags that the edge sends, as the
 * in-process provider of flagd does. When the edge cannot be reached at the
 * start, it uses the copy of the last flags, if the application asked for one.
 */
export class BiatecFeatureProvider implements Provider {
  readonly metadata = { name: 'Biatec Feature' } as const;
  readonly runsOn = 'server';
  readonly events = new OpenFeatureEventEmitter();
  readonly hooks: Hook[];

  private readonly logger: Logger;
  private readonly source: FlagSource;
  private readonly store?: CopyStore;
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
  private saving: Promise<unknown> = Promise.resolve();

  constructor(private readonly options: BiatecFeatureOptions, parts: Parts = {}) {
    this.logger = options.logger ?? silent;
    this.now = parts.now ?? Date.now;
    this.source = parts.source ?? new GrpcSource(options);
    this.store = parts.store ?? (options.copy
      // The key is part of the name, so that two keys without a project do not share a copy.
      ? new DiskCopy(options.copy.directory, JSON.stringify([options.address, options.project ?? '', createHash('sha256').update(String(options.key ?? '')).digest('hex')]), this.now)
      : undefined);
    this.flags = new Flags(this.logger);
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

  async initialize(): Promise<void> {
    if (this.abort) return this.first.promise;
    this.abort = new AbortController();
    this.collector ??= this.createCollector?.();
    this.connectTimer = setTimeout(() => void this.giveUp(), this.options.connectTimeout ?? DEFAULT_CONNECT_TIMEOUT);
    if (this.store) {
      // Often enough for the age of a copy to mean something.
      const { maxAge, refresh } = this.options.copy ?? {};
      this.refresher = setInterval(() => {
        if (this.phase === 'ready' && this.current) this.save(this.current, true);
      }, Math.max(MIN_REFRESH, refresh ?? Math.min(DEFAULT_REFRESH, (maxAge ?? Infinity) / 4)) || DEFAULT_REFRESH);
      (this.refresher as { unref?: () => void }).unref?.();
    }
    try {
      this.source.watch(
        { snapshot: (snapshot) => this.received(snapshot), failure: (failure) => this.failed(failure) },
        this.abort.signal,
      );
    } catch (error) {
      // A source that cannot even start leaves nothing running.
      await this.onClose();
      throw error;
    }
    try {
      await this.first.promise;
    } finally {
      clearTimeout(this.connectTimer);
    }
  }

  async onClose(): Promise<void> {
    this.abort?.abort();
    this.abort = undefined;
    clearInterval(this.refresher);
    clearTimeout(this.connectTimer);
    // Somebody who still waits for the start is told.
    this.first.reject(new GeneralError('the provider was closed'));
    const { collector } = this;
    this.collector = undefined;
    // A server that does not answer must not keep the application from stopping.
    const limit = this.options.closeTimeout ?? DEFAULT_CLOSE_TIMEOUT;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const delivered = collector ? Promise.race([
      collector.close().catch(() => undefined),
      new Promise<void>((resolve) => { timer = setTimeout(resolve, limit); }),
    ]) : undefined;
    await Promise.all([this.saving, delivered]);
    clearTimeout(timer);
    // A provider that is started again starts from nothing.
    this.flags = new Flags(this.logger);
    this.context = {};
    this.current = undefined;
    this.phase = 'starting';
    this.first = deferred();
    this.copyRead = undefined;
    this.lastSaved = '';
  }

  resolveBooleanEvaluation(flagKey: string, defaultValue: boolean, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<boolean>> {
    return Promise.resolve(this.flags.boolean(flagKey, defaultValue, withDates(context), logger));
  }

  resolveStringEvaluation(flagKey: string, defaultValue: string, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<string>> {
    return Promise.resolve(this.flags.string(flagKey, defaultValue, withDates(context), logger));
  }

  resolveNumberEvaluation(flagKey: string, defaultValue: number, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<number>> {
    return Promise.resolve(this.flags.number(flagKey, defaultValue, withDates(context), logger));
  }

  resolveObjectEvaluation<T extends JsonValue>(flagKey: string, defaultValue: T, context: EvaluationContext, logger: Logger): Promise<ResolutionDetails<T>> {
    return Promise.resolve(this.flags.object(flagKey, defaultValue, withDates(context), logger));
  }

  private received(snapshot: Snapshot): void {
    let changed: string[];
    try {
      changed = this.flags.load(snapshot.flags);
    } catch (error) {
      // The flags before stay in use.
      this.logger.error(`Biatec Feature: the flags that the edge sent cannot be read: ${(error as Error).message}`);
      return;
    }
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
      this.phase = 'error';
      this.flags = new Flags(this.logger);
      this.context = {};
      this.current = undefined;
      this.lastSaved = '';
      this.clear();
      if (before === 'starting') this.first.reject(new GeneralError(`the edge refuses this key: ${failure.message}`));
      else if (before !== 'error') this.events.emit(ProviderEvents.Error, { message: failure.message, errorCode: ErrorCode.GENERAL });
    } else if (this.phase === 'starting') {
      void this.useCopy();
    } else if (this.phase === 'ready') {
      this.phase = 'stale';
      this.events.emit(ProviderEvents.Stale, { message: failure.message });
    }
  }

  /** The start has waited long enough. */
  private async giveUp(): Promise<void> {
    await this.useCopy();
    if (this.phase !== 'starting' || !this.abort) return;
    this.phase = 'error';
    this.first.reject(new GeneralError(`the edge cannot be reached within ${this.options.connectTimeout ?? DEFAULT_CONNECT_TIMEOUT} ms${this.store ? ', and there is no usable copy of the flags' : ''}`));
  }

  /** Starts from the saved flags, once; later calls wait for the same read. The edge may still answer, and then replaces them. */
  private useCopy(): Promise<void> {
    if (!this.store) return Promise.resolve();
    this.copyRead ??= this.startFromCopy(this.store);
    return this.copyRead;
  }

  private async startFromCopy(store: CopyStore): Promise<void> {
    const saved = await store.read();
    if (this.phase !== 'starting' || !this.abort) return;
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
    this.context = saved.context ?? {};
    this.lastSaved = this.fingerprint(saved);
    this.phase = 'stale';
    this.logger.warn('Biatec Feature: starting with the copy of the flags');
    this.first.resolve();
    // After the start: the SDK would take the state for ready again. Not if the edge has answered by then.
    setImmediate(() => {
      if (this.phase === 'stale' && this.abort) this.events.emit(ProviderEvents.Stale, { message: 'the flags are from a copy' });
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

  /** Deletes the copy after the writes that are on their way, so that none of them brings it back. */
  private clear(): void {
    const { store } = this;
    if (store) this.saving = this.saving.then(() => store.clear());
  }

  private save(snapshot: Snapshot, always = false): void {
    if (!this.store) return;
    const fingerprint = this.fingerprint(snapshot);
    if (fingerprint === this.lastSaved && !always) return;
    this.lastSaved = fingerprint;
    const { store } = this;
    // One after the other, so that an older snapshot does not replace a newer one.
    this.saving = this.saving
      .then(() => store.write(snapshot))
      .catch((error: Error) => {
        this.lastSaved = '';
        this.logger.warn(`Biatec Feature: the copy of the flags was not saved: ${error.message}`);
      });
  }
}
