import {
  ClientProviderEvents,
  ErrorCode,
  type EvaluationContext,
  GeneralError,
  instantiateErrorByErrorCode,
  type Hook,
  type JsonValue,
  type Logger,
  OpenFeatureEventEmitter,
  type Provider,
  type ProviderEmittableEvents,
  type ResolutionDetails,
  type TrackingEventDetails,
} from '@openfeature/web-sdk';
import { Cache, type CacheStore, type Entry, identity, localStore } from './cache.js';
import { FeatureEvents } from './events.js';
import { type Answer, evaluateAll, Failure, type Flag } from './ofrep.js';
import { resolve } from './resolve.js';
import { type Change, ChangeStream } from './stream.js';

export interface BiatecFeatureWebOptions {
  /** Address of the HTTP port of the edge, usually 8080. */
  baseUrl: string;
  /** A client SDK key. It is public; never put a server key into a page. */
  clientKey: string;
  /**
   * Where the values are kept, so that a page starts without the edge. Default `localStorage`;
   * `false` keeps nothing.
   */
  cache?: CacheStore | false;
  /** Older values are not used, in milliseconds. Default 30 days. */
  maxAge?: number;
  /** Milliseconds that one request may take. Default 10000. */
  timeout?: number;
  /** `false` does not open the change stream. */
  stream?: boolean;
  /** Milliseconds without the stream after which the provider is `STALE`. Default 5000. */
  staleAfter?: number;
  /** Milliseconds between requests when there is no change stream. Default 60000, 0 does not poll. */
  pollInterval?: number;
  /** `false` sends no exposures and no tracked events. */
  sendEvents?: boolean;
  /** Milliseconds between deliveries of events. */
  flushInterval?: number;
  /**
   * `false` leaves `READY`, `ERROR`, `RECONCILING` and `CONTEXT_CHANGED` of `initialize` and of context
   * changes to the SDK. With the default, the provider emits them as OpenFeature 0.9.0 asks, and an SDK
   * that also emits them runs each handler twice.
   */
  lifecycleEvents?: boolean;
  logger?: Logger;
  fetch?: typeof fetch;
}

const DEFAULTS = { maxAge: 30 * 86_400_000, timeout: 10_000, staleAfter: 5000, pollInterval: 60_000 };
const FIRST_RETRY = 1000;
const MAX_RETRY = 60_000;
const STREAM_IDLE = 45_000;
const CLOSE_TIMEOUT = 2000;

const silent: Logger = { error() {}, warn() {}, info() {}, debug() {} };

/** The values in use. */
interface Held {
  who: string;
  flags: Map<string, Flag>;
  etag?: string;
  metadata: Record<string, unknown>;
  stream?: string;
  /** The edge has confirmed them in this page. */
  confirmed: boolean;
}

type Phase = 'starting' | 'ready' | 'stale' | 'error' | 'fatal';

const heldFrom = (entry: Entry, who: string): Held => ({
  who,
  flags: new Map(entry.flags.map((flag) => [flag.key, flag])),
  etag: entry.etag,
  metadata: entry.metadata,
  stream: entry.stream,
  confirmed: false,
});

/** What of a flag an application can see change. The revision changes with every publication. */
const seen = (flag: Flag) => JSON.stringify([flag.value, flag.variant, flag.reason, flag.errorCode, { ...flag.metadata, revision: undefined }]);

function changedKeys(before: Map<string, Flag> | undefined, after: Map<string, Flag>): string[] {
  const keys = new Set([...(before?.keys() ?? []), ...after.keys()]);
  return [...keys].filter((key) => {
    const [old, now] = [before?.get(key), after.get(key)];
    return !old || !now || seen(old) !== seen(now);
  });
}

/**
 * The OpenFeature provider for browsers: all values of the context are fetched from the edge at once
 * over OFREP, and evaluations read them without the network.
 */
export class BiatecFeatureWebProvider implements Provider {
  readonly metadata = { name: 'Biatec Feature' } as const;
  readonly runsOn = 'client';
  /** The cache is kept for one domain. */
  readonly domainScoped = true;
  readonly events = new OpenFeatureEventEmitter();
  readonly hooks: Hook[] = [
    // The exposure of experiments: the edge does not count bulk evaluations.
    { after: (context, details, hints) => this.collector?.hook.after?.(context, details, hints) },
  ];

  private readonly baseUrl: string;
  private readonly key: string;
  private readonly logger: Logger;
  private readonly lifecycle: boolean;

  private phase: Phase = 'starting';
  private context: EvaluationContext = {};
  private held?: Held;
  private cache?: Cache;
  private running?: AbortController;
  /** Numbers the context changes, so that only the last one is applied. */
  private generation = 0;
  /** Numbers the starts, so that a start which was shut down does not go on. */
  private session = 0;
  private latest: Promise<void> = Promise.resolve();
  private reconciling = false;
  private fetching = false;
  private again?: Change;
  private notBefore = 0;
  private failures = 0;
  private retryTimer?: ReturnType<typeof setTimeout>;
  private staleTimer?: ReturnType<typeof setTimeout>;
  private pollTimer?: ReturnType<typeof setTimeout>;
  private readonly later = new Set<ReturnType<typeof setTimeout>>();
  private stream?: ChangeStream;
  /** The stream is lost, and has not answered since. */
  private streamDown = false;
  /** What the change events said that wait to be fetched. */
  private deferred?: Change;
  private collector?: FeatureEvents;
  private sink?: { track?: (name: string, context: EvaluationContext, details?: TrackingEventDetails) => void };
  private unlisten?: () => void;

  constructor(private readonly options: BiatecFeatureWebOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, '');
    this.key = options.clientKey.trim();
    this.logger = options.logger ?? silent;
    this.lifecycle = options.lifecycleEvents ?? true;
  }

  async initialize(context: EvaluationContext = {}, domain?: string): Promise<void> {
    this.stop();
    const session = ++this.session;
    this.phase = 'starting';
    this.context = context;
    this.held = undefined;
    const store = this.options.cache === false ? undefined : (this.options.cache ?? localStore());
    this.cache = store && new Cache(store, [this.baseUrl, this.key, domain ?? ''], this.options.maxAge ?? DEFAULTS.maxAge, (message) => this.warn(message));
    if (this.options.sendEvents !== false) {
      this.collector = new FeatureEvents({ baseUrl: this.baseUrl, key: this.key, flushInterval: this.options.flushInterval, timeout: this.options.timeout });
      // `withTracking` of the events package says what of a tracked event is sent.
      this.sink = this.collector.withTracking({});
    }
    this.listen();

    const first = this.generation;
    const who = identity(context);
    const saved = await this.cache?.read(who);
    this.assertSession(session);
    // A context that was set in the meantime is fetched by its own call.
    if (saved && first === this.generation) {
      this.held = heldFrom(saved, who);
      this.phase = 'ready';
      this.emitLifecycle(ClientProviderEvents.Ready, { message: 'the values are from the cache' });
      this.markStale('the values are from the cache');
      this.connect();
      void this.refresh();
      return;
    }
    if (first === this.generation) this.start(false);
    try {
      await this.follow();
    } catch (error) {
      this.assertSession(session);
      const failure = error as Failure;
      this.emitLifecycle(ClientProviderEvents.Error, { message: failure.message, errorCode: failure.code });
      throw instantiateErrorByErrorCode(failure.code, failure.message);
    }
    this.assertSession(session);
    this.emitLifecycle(ClientProviderEvents.Ready, {});
    if ((this.phase as Phase) === 'stale') this.markStale('the edge cannot be reached');
  }

  /** `on context changed`: the values of the new context are fetched. */
  onContextChange(_oldContext: EvaluationContext, newContext: EvaluationContext): Promise<void> {
    this.context = newContext;
    // Before anything else: nobody gets the values of another user, and no exposure is reported with them.
    if (this.held && this.held.who !== identity(newContext)) this.held = undefined;
    // After this function has returned: the SDK says `RECONCILING` then, and the status has to be
    // that before the handlers run.
    queueMicrotask(() => this.emitLifecycle(ClientProviderEvents.Reconciling, {}));
    this.start(true);
    return this.follow();
  }

  resolveBooleanEvaluation(flagKey: string, defaultValue: boolean): ResolutionDetails<boolean> {
    return this.resolve(flagKey, defaultValue, 'boolean');
  }

  resolveStringEvaluation(flagKey: string, defaultValue: string): ResolutionDetails<string> {
    return this.resolve(flagKey, defaultValue, 'string');
  }

  resolveNumberEvaluation(flagKey: string, defaultValue: number): ResolutionDetails<number> {
    return this.resolve(flagKey, defaultValue, 'number');
  }

  resolveObjectEvaluation<T extends JsonValue>(flagKey: string, defaultValue: T): ResolutionDetails<T> {
    return this.resolve(flagKey, defaultValue, 'object');
  }

  /** What `client.track()` records, for the user of the targeting key. */
  track(name: string, context: EvaluationContext, details?: TrackingEventDetails): void {
    this.sink?.track?.(name, context, details);
  }

  /** Sends what is left and stops. The provider can be initialized again. */
  async onClose(): Promise<void> {
    this.session++;
    const { collector, cache } = this;
    this.stop();
    this.held = undefined;
    this.context = {};
    this.phase = 'starting';
    let timer: ReturnType<typeof setTimeout> | undefined;
    // An edge that does not answer must not keep the application from stopping.
    await Promise.race([
      Promise.all([collector?.close().catch(() => undefined), cache?.written()]),
      new Promise<void>((done) => { timer = setTimeout(done, CLOSE_TIMEOUT); }),
    ]);
    clearTimeout(timer);
  }

  private resolve<T>(key: string, fallback: T, type: 'boolean' | 'string' | 'number' | 'object'): ResolutionDetails<T> {
    // The SDK says so itself while its status is `FATAL`, which a context change replaces for a moment.
    if (this.phase === 'fatal') return { value: fallback, reason: 'ERROR', errorCode: ErrorCode.PROVIDER_FATAL, errorMessage: 'the edge refuses this key' };
    return resolve(this.held?.flags, key, fallback, type, this.held?.confirmed === false);
  }

  private assertSession(session: number): void {
    if (session !== this.session) throw new GeneralError('the provider was shut down');
  }

  /** Starts to fetch for the current context. An older fetch is given up. */
  private start(change: boolean): void {
    this.generation++;
    this.running?.abort();
    this.latest = this.reconcile(this.generation, change);
    // Who follows it hears of the failure.
    this.latest.catch(() => undefined);
  }

  /** Waits for the last fetch, also for one that started in the meantime: all callers get its outcome. */
  private async follow(): Promise<void> {
    for (;;) {
      const run = this.latest;
      try {
        await run;
      } catch (error) {
        if (run === this.latest) throw error;
        continue;
      }
      if (run === this.latest) return;
    }
  }

  private async reconcile(generation: number, change: boolean): Promise<void> {
    const current = () => generation === this.generation;
    const who = identity(this.context);
    this.reconciling = true;
    this.fetching = false;
    try {
      if (this.held?.who !== who) {
        const saved = await this.cache?.read(who);
        if (!current()) return;
        this.held = saved && heldFrom(saved, who);
      }
      if (this.phase === 'fatal') throw new Failure('the edge refuses this key', ErrorCode.PROVIDER_FATAL, false);
      if (Date.now() < this.notBefore) throw this.waiting();
      const answer = await this.request();
      if (!current()) return;
      this.apply(answer, who);
      this.phase = 'ready';
      this.watch();
      if (change) this.emitAfter(generation, ClientProviderEvents.ContextChanged, {});
    } catch (error) {
      if (!current()) return;
      const failure = error as Failure;
      if (failure.fatal) this.refuse();
      else if (failure.retryable) this.retry(failure);
      // Values for this user are better than none: the change is done, and the provider is stale.
      if (failure.retryable && this.held) {
        this.held.confirmed = false;
        this.phase = 'stale';
        if (change) {
          this.emitAfter(generation, ClientProviderEvents.ContextChanged, { message: failure.message });
          this.markStale(failure.message);
        }
        return;
      }
      this.held = undefined;
      if (!failure.fatal) this.phase = 'error';
      if (change) {
        const details = { message: failure.message, errorCode: failure.code };
        this.emitAfter(generation, ClientProviderEvents.Error, details);
        // The SDK says `ERROR` when this function fails; a refused key has to stay `FATAL`.
        if (failure.fatal && !this.lifecycle) this.soon(() => this.events.emit(ClientProviderEvents.Error, details));
      }
      throw failure;
    } finally {
      if (current()) {
        this.reconciling = false;
        const again = this.again;
        this.again = undefined;
        if (again) void this.refresh(again);
      }
    }
  }

  /** Fetches again for the same context: after a change event, a pause or a lost stream. */
  private async refresh(change?: Change): Promise<void> {
    if (this.phase === 'fatal') return;
    // The answer on its way may be from before the change.
    if (this.reconciling || this.fetching) {
      this.again = { ...this.again, ...change };
      return;
    }
    if (Date.now() < this.notBefore) {
      this.retry(this.waiting(), change);
      return;
    }
    const generation = this.generation;
    const who = identity(this.context);
    this.fetching = true;
    try {
      const answer = await this.request(change);
      if (generation !== this.generation) return;
      const before = this.phase;
      const had = this.held?.flags;
      this.apply(answer, who);
      this.phase = 'ready';
      this.watch();
      if (before === 'stale' || before === 'error') this.events.emit(ClientProviderEvents.Ready, { message: 'the edge can be reached again' });
      const flagsChanged = changedKeys(had, this.held!.flags);
      if (flagsChanged.length > 0) this.events.emit(ClientProviderEvents.ConfigurationChanged, { flagsChanged });
    } catch (error) {
      if (generation !== this.generation) return;
      const failure = error as Failure;
      if (failure.fatal) {
        this.refuse();
        this.events.emit(ClientProviderEvents.Error, { message: failure.message, errorCode: failure.code });
        return;
      }
      if (failure.retryable) this.retry(failure, change);
      else this.warn(failure.message);
      if (this.phase === 'ready') this.becomeStale(failure.message);
    } finally {
      if (generation === this.generation) {
        this.fetching = false;
        const again = this.again;
        this.again = undefined;
        if (again) void this.refresh(again);
      }
    }
  }

  private request(change?: Change): Promise<Answer> {
    this.running = new AbortController();
    return evaluateAll({
      baseUrl: this.baseUrl,
      key: this.key,
      context: this.context,
      etag: this.held?.etag,
      query: change as Record<string, string> | undefined,
      signal: this.running.signal,
      timeout: this.options.timeout ?? DEFAULTS.timeout,
      fetch: this.options.fetch ?? globalThis.fetch,
    });
  }

  private apply(answer: Answer, who: string): void {
    if (answer.changed) {
      this.held = {
        who,
        flags: new Map(answer.flags.filter((flag) => typeof flag?.key === 'string').map((flag) => [flag.key, flag])),
        etag: answer.etag,
        metadata: answer.metadata,
        stream: answer.stream,
        confirmed: true,
      };
    } else if (this.held) {
      // The same values, for this user too.
      this.held = { ...this.held, who, confirmed: true };
    } else {
      throw new Failure('the edge says that nothing changed, and there is nothing');
    }
    this.failures = 0;
    this.notBefore = 0;
    this.deferred = undefined;
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    const { flags, etag, metadata, stream } = this.held;
    // Also when nothing changed: the age of the values is the time since the edge confirmed them.
    this.cache?.write(who, { savedAt: Date.now(), etag, metadata, stream, flags: [...flags.values()] });
    this.connect();
  }

  /** Opens the change stream, and polls while there is none. */
  private connect(): void {
    if (!this.held) return;
    const url = this.options.stream === false ? undefined : this.held.stream;
    if (url !== this.stream?.url) {
      this.stream?.close();
      this.streamDown = false;
      this.stream = url ? this.open(url) : undefined;
    }
    this.poll(!url || this.streamDown);
  }

  private open(url: string): ChangeStream {
    // A change between the values and the start of the stream is announced, as after a lost stream.
    const revision = this.held?.metadata.revision;
    return new ChangeStream(
      {
        url,
        fetch: this.options.fetch ?? globalThis.fetch,
        idle: STREAM_IDLE,
        delay: FIRST_RETRY,
        lastEventId: typeof revision === 'number' ? String(revision) : undefined,
      },
      {
        open: () => {
          this.streamDown = false;
          this.poll(false);
          clearTimeout(this.staleTimer);
          this.staleTimer = undefined;
          if (this.phase === 'stale') void this.refresh();
        },
        down: () => {
          // Only when it is lost, not at each attempt: values that a poll has confirmed since are not stale.
          if (this.streamDown) return;
          this.streamDown = true;
          this.poll(true);
          this.staleTimer ??= this.expectStream();
        },
        refused: () => void this.refresh(),
        change: (change) => void this.refresh(change),
      });
  }

  private poll(on: boolean): void {
    const interval = this.options.pollInterval ?? DEFAULTS.pollInterval;
    if (on && interval > 0) {
      // A new random pause each time: browsers that lost the edge together do not ask together.
      this.pollTimer ??= setTimeout(() => {
        this.pollTimer = undefined;
        this.poll(true);
        void this.refresh();
      }, interval * (0.75 + Math.random() / 2));
    } else {
      clearTimeout(this.pollTimer);
      this.pollTimer = undefined;
    }
  }

  /** The provider is `STALE` when the stream stays lost. */
  private expectStream(): ReturnType<typeof setTimeout> {
    return setTimeout(() => {
      // A fetch of a context change has its own outcome.
      if (this.phase === 'ready' && !this.reconciling) this.becomeStale('the change stream is lost');
    }, this.options.staleAfter ?? DEFAULTS.staleAfter);
  }

  /**
   * After the edge has confirmed the values. With the stream lost and no polls, nothing would tell
   * of a later change, so they are current only for a while.
   */
  private watch(): void {
    clearTimeout(this.staleTimer);
    this.staleTimer = this.streamDown && this.pollTimer === undefined ? this.expectStream() : undefined;
  }

  private waiting(): Failure {
    return new Failure('the edge asked to wait', ErrorCode.GENERAL, true, Math.max(0, this.notBefore - Date.now()), true);
  }

  /** Tries again later: when the edge says, or after a pause that grows. */
  private retry(failure: Failure, change?: Change): void {
    if (change) this.deferred = { ...this.deferred, ...change };
    let delay: number;
    if (failure.deferred) {
      // Nothing was asked, so the pause does not grow.
      if (this.retryTimer !== undefined) return;
      delay = failure.retryAfter!;
    } else {
      this.warn(failure.message);
      if (failure.retryAfter !== undefined) this.notBefore = Date.now() + failure.retryAfter;
      const backoff = Math.min(MAX_RETRY, FIRST_RETRY * 2 ** Math.min(this.failures++, 16));
      // Never sooner than the pause that grows, also when the edge says 0 or a date in the past.
      delay = Math.max(failure.retryAfter ?? 0, backoff * (0.5 + Math.random() / 2));
    }
    clearTimeout(this.retryTimer);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined;
      this.notBefore = 0;
      const pending = this.deferred;
      this.deferred = undefined;
      void this.refresh(pending);
    }, delay);
  }

  /** The key is not valid: the values are not trusted, and nothing is asked again. */
  private refuse(): void {
    this.phase = 'fatal';
    this.held = undefined;
    this.cache?.clear();
    this.stream?.close();
    this.stream = undefined;
    clearTimeout(this.retryTimer);
    clearTimeout(this.staleTimer);
    clearTimeout(this.pollTimer);
    this.retryTimer = this.staleTimer = this.pollTimer = undefined;
  }

  private becomeStale(message: string): void {
    this.phase = 'stale';
    if (this.held) this.held.confirmed = false;
    this.events.emit(ClientProviderEvents.Stale, { message });
  }

  /** `STALE` after a lifecycle function: the SDK says `READY` when it returns. */
  private markStale(message: string): void {
    this.soon(() => {
      // While a context change is fetched, the provider is `RECONCILING`, and its outcome follows.
      if (this.reconciling || this.held?.confirmed) return;
      this.phase = 'stale';
      this.events.emit(ClientProviderEvents.Stale, { message });
    });
  }

  private soon(run: () => void): void {
    const timer = setTimeout(() => {
      this.later.delete(timer);
      run();
    }, 0);
    this.later.add(timer);
  }

  /**
   * An event of a context change, once `onContextChange` has returned: the SDK changes the status
   * then, and handlers have to find the new one.
   */
  private emitAfter(generation: number, event: Parameters<BiatecFeatureWebProvider['emitLifecycle']>[0], details: { message?: string; errorCode?: ErrorCode }): void {
    this.soon(() => {
      if (generation === this.generation) this.emitLifecycle(event, details);
    });
  }

  private emitLifecycle(event: (typeof ClientProviderEvents)[keyof typeof ClientProviderEvents], details: { message?: string; errorCode?: ErrorCode }): void {
    // The types of the SDK do not let a provider emit `CONTEXT_CHANGED`, which the specification asks for.
    if (this.lifecycle) this.events.emit(event as ProviderEmittableEvents, details);
  }

  private warn(message: string): void {
    this.logger.warn(`Biatec Feature: ${message}`);
  }

  /** A page that is seen again or online again asks at once; a page that is left sends its events. */
  private listen(): void {
    const page = (globalThis as { document?: Document }).document;
    const window_ = globalThis as unknown as Partial<EventTarget>;
    const wake = () => {
      if (this.phase === 'stale' || this.phase === 'error') void this.refresh();
    };
    const visibility = () => {
      if (page?.visibilityState === 'visible') wake();
      else void this.collector?.flush().catch(() => undefined);
    };
    page?.addEventListener('visibilitychange', visibility);
    window_.addEventListener?.('online', wake);
    this.unlisten = () => {
      page?.removeEventListener('visibilitychange', visibility);
      window_.removeEventListener?.('online', wake);
    };
  }

  /** Releases connections and timers. */
  private stop(): void {
    this.generation++;
    this.running?.abort();
    this.latest = Promise.resolve();
    this.reconciling = this.fetching = false;
    this.again = this.deferred = undefined;
    this.streamDown = false;
    this.notBefore = this.failures = 0;
    this.stream?.close();
    this.stream = undefined;
    clearTimeout(this.retryTimer);
    clearTimeout(this.staleTimer);
    clearTimeout(this.pollTimer);
    this.retryTimer = this.staleTimer = this.pollTimer = undefined;
    for (const timer of this.later) clearTimeout(timer);
    this.later.clear();
    this.unlisten?.();
    this.unlisten = undefined;
    const { collector } = this;
    this.collector = undefined;
    this.sink = undefined;
    // On shutdown the caller waits for it too.
    void collector?.close().catch(() => undefined);
  }
}
