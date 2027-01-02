import type {
  BaseHook,
  EvaluationContext,
  EvaluationDetails,
  FlagValue,
  HookContext,
  TrackingEventDetails,
} from '@openfeature/core';

export interface EventsOptions {
  /** Address of the edge, the same as for the OFREP provider. */
  baseUrl: string;
  /** Server or client SDK key. */
  key: string;
  /** Milliseconds between deliveries. */
  flushInterval?: number;
  /** Milliseconds that one request may take. Default 10000. */
  timeout?: number;
}

interface Exposure {
  flag: string;
  variant: string;
  targetingKey: string;
  /** Only from in-process evaluation: the edge decides who takes part. */
  context?: Record<string, unknown>;
}

interface Metric {
  name: string;
  targetingKey: string;
  value: number;
  /** The custom fields of the event. Edges from before ignore them. */
  fields?: Record<string, unknown>;
}

const MAX_BATCH = 1000;
const MAX_QUEUE = 10_000;
const MAX_VALUE = 1e15;
const MAX_CONTEXT = 8_192;
// The limits of custom fields, the same as those of the edge.
const MAX_FIELDS = 20;
const MAX_FIELD_NAME = 100;
const MAX_FIELD_DEPTH = 5;
const MAX_FIELD_BYTES = 2_048;
// The edge refuses 256 KiB, and a browser sends at most 64 KiB with keepalive.
const MAX_REQUEST = 200_000;
// The edge checks each of them, and a request has a limit for that.
const MAX_CHECKED = 50;
const MAX_QUEUED_CONTEXTS = 1_000;
const MAX_TRIES = 3;
const MAX_KEEPALIVE = 60_000;
const utf8 = new TextEncoder();

/** The order in which events were recorded. It is not part of what is sent. */
let sequence = 0;
const order = new WeakMap<object, number>();
function stamp<T extends object>(event: T): T {
  order.set(event, sequence++);
  return event;
}
const before = (event: object, limit: number) => (order.get(event) ?? 0) < limit;

/** Takes events from the front of a queue, as many as one request may have, and only those that were recorded before `limit`. */
function take<T extends object>(queue: T[], room: { events: number; bytes: number; checked: number }, limit = Infinity): T[] {
  let count = 0;
  while (count < queue.length && count < room.events && before(queue[count], limit)) {
    const size = utf8.encode(JSON.stringify(queue[count])).length + 1;
    const checked = (queue[count] as { context?: unknown }).context ? 1 : 0;
    // One event always fits, whatever its size.
    if ((room.bytes < size || room.checked < checked) && count > 0) break;
    room.bytes -= size;
    room.checked -= checked;
    count++;
  }
  room.events -= count;
  return queue.splice(0, count);
}

/** Short, to keep many contexts in memory. */
function fingerprint(text: string): number {
  let hash = 2166136261;
  for (let i = 0; i < text.length; i++) hash = Math.imul(hash ^ text.charCodeAt(i), 16777619);
  return hash >>> 0;
}

/**
 * Whether the text has no half of a surrogate pair. The edge cannot read one, and refuses the whole
 * batch with it, so that all other events of it would be lost.
 */
const wellFormed = (text: string) => !/\p{Surrogate}/u.test(text);

/** A copy that the edge can read, or nothing if it would be too large or unreadable. */
function readable(context: Readonly<Record<string, unknown>>): Record<string, unknown> | undefined {
  try {
    let broken = false;
    // Looks at every name and text that is written, after `toJSON`.
    const text = JSON.stringify(context, (name, value: unknown) => {
      broken ||= !wellFormed(name) || (typeof value === 'string' && !wellFormed(value));
      return value;
    });
    return !broken && utf8.encode(text).length <= MAX_CONTEXT ? (JSON.parse(text) as Record<string, unknown>) : undefined;
  } catch {
    return undefined;
  }
}

/** Whether the edge can keep the text: the databases know no NUL either. */
const writable = (text: string) => !text.includes('\0') && wellFormed(text);

function within(value: unknown, depth: number): boolean {
  if (typeof value === 'string') return writable(value);
  if (typeof value !== 'object' || value === null) return true;
  if (depth > MAX_FIELD_DEPTH) return false;
  const list = Array.isArray(value);
  return Object.entries(value).every(
    ([name, item]) => (list || (writable(name) && utf8.encode(name).length <= MAX_FIELD_NAME)) && within(item, depth + 1),
  );
}

/** A copy of the custom fields as they are sent, nothing without any, or `null` beyond the limits. */
function custom(fields: Readonly<Record<string, unknown>>): Record<string, unknown> | null | undefined {
  try {
    const text = JSON.stringify(fields);
    const copy = JSON.parse(text) as Record<string, unknown>;
    // Fields are an object.
    if (typeof copy !== 'object' || copy === null || Array.isArray(copy)) return null;
    const count = Object.keys(copy).length;
    if (count === 0) return undefined;
    return count <= MAX_FIELDS && utf8.encode(text).length <= MAX_FIELD_BYTES && within(copy, 1) ? copy : null;
  } catch {
    return null;
  }
}

/**
 * Collects experiment data in the background. Errors never reach the
 * application; undelivered events are kept up to a limit.
 */
export class FeatureEvents {
  private exposures: Exposure[] = [];
  private metrics: Metric[] = [];
  private readonly seen = new Set<string>();
  /** What a queued exposure was remembered as, to forget it when it is dropped. */
  private readonly reported = new WeakMap<Exposure, { id: string; base: string }>();
  private readonly tries = new Map<string, number>();
  private queuedContexts = 0;
  /** Evaluations whose context or names were too large or unreadable, so that no exposure was sent. */
  dropped = 0;
  /** Tracked events that were sent without their custom fields, because those were beyond the limits. */
  droppedFields = 0;
  private readonly tracked = new WeakSet<object>();
  /** Deliveries one after the other: a metric must not overtake the exposure before it. */
  private pending: Promise<void> = Promise.resolve();
  private running = 0;
  private readonly timer: ReturnType<typeof setInterval>;

  constructor(private readonly options: EventsOptions) {
    // A tick does nothing while a delivery is on its way, so that a server that does not answer cannot build a queue of them.
    this.timer = setInterval(() => { if (this.running === 0) void this.flush(); }, options.flushInterval ?? 5000);
    // Do not keep a Node.js process alive only for this.
    (this.timer as { unref?: () => void }).unref?.();
  }

  /** Register with `OpenFeature.addHooks(events.hook)`. */
  readonly hook: BaseHook<FlagValue, Record<string, unknown>, void, void> = {
    after: (context: Readonly<HookContext>, details: EvaluationDetails<FlagValue>) => {
      const { targetingKey } = context.context;
      if (!details.variant || !targetingKey || typeof targetingKey !== 'string') return;
      if (!wellFormed(targetingKey) || !wellFormed(details.flagKey) || !wellFormed(details.variant)) {
        this.dropped++;
        return;
      }
      // The edge has decided if the answer says so. An in-process provider
      // only knows that an experiment is running, and the edge decides on the
      // context that it gets here.
      const decided = Boolean(details.flagMetadata?.experiment);
      if (!decided && details.flagMetadata?.biatecExposure !== true) return;
      const exposure: Exposure = stamp({ flag: details.flagKey, variant: details.variant, targetingKey });
      // Reported once for each thing that is measured: a rollout that watches metrics measures
      // every step anew.
      const measured = details.flagMetadata?.experiment ?? details.flagMetadata?.biatecMeasurement;
      const base = JSON.stringify([details.flagKey, details.variant, targetingKey, measured]);
      // Not remembered as reported while there is no room: a later evaluation reports it.
      if (this.exposures.length >= MAX_QUEUE) return;
      if (!decided) {
        // Cheap checks first, because this runs for every evaluation.
        if ((this.tries.get(base) ?? 0) >= MAX_TRIES || this.queuedContexts >= MAX_QUEUED_CONTEXTS) return;
        const attributes = readable(context.context);
        if (!attributes) {
          this.dropped++;
          return;
        }
        exposure.context = attributes;
      }
      // The edge decides on the context, so another context is another try, a
      // few times.
      const id = exposure.context ? JSON.stringify([base, fingerprint(JSON.stringify(exposure.context))]) : base;
      if (this.seen.has(id)) return;
      if (exposure.context) {
        const tries = this.tries.get(base) ?? 0;
        if (this.tries.size >= MAX_QUEUE) this.tries.clear();
        this.tries.set(base, tries + 1);
        this.queuedContexts++;
      }
      if (this.seen.size >= MAX_QUEUE) this.seen.clear();
      this.seen.add(id);
      this.reported.set(exposure, { id, base });
      this.push(this.exposures, exposure);
    },
  };

  /**
   * Records something that an experiment measures, such as a purchase.
   *
   * `fields` are kept with the event and can hold personal data: send only what may be
   * stored. At most 20 of them, names of at most 100 bytes, 5 levels deep and 2048 bytes
   * as JSON; otherwise the event is sent without them and `droppedFields` counts it.
   */
  track(name: string, targetingKey: string, value = 1, fields?: Readonly<Record<string, unknown>>): void {
    // The edge refuses a whole batch for one unreadable event.
    if (typeof targetingKey !== 'string' || !wellFormed(targetingKey) || !name || !writable(name) || utf8.encode(name).length > 100 || !Number.isFinite(value) || Math.abs(value) > MAX_VALUE) return;
    const metric: Metric = { name, targetingKey, value };
    const copy = fields && custom(fields);
    if (copy === null) this.droppedFields++;
    else if (copy) metric.fields = copy;
    this.push(this.metrics, stamp(metric));
  }

  /**
   * Lets `client.track()` of OpenFeature reach the edge. The providers for
   * OFREP and flagd do not implement it, so the SDK would ignore the call.
   * Events without a targeting key belong to nobody and are left out. A provider
   * that has its own tracking keeps it.
   */
  withTracking<T extends object>(provider: T): T {
    if (this.tracked.has(provider)) return provider;
    this.tracked.add(provider);
    const original = (provider as { track?: (...args: unknown[]) => void }).track?.bind(provider);
    return Object.assign(provider, {
      track: (name: string, context: EvaluationContext, details?: TrackingEventDetails) => {
        original?.(name, context, details);
        const { value, ...fields } = details ?? {};
        if (context.targetingKey) this.track(name, context.targetingKey, value, fields);
      },
    });
  }

  /** Delivers what is queued. Several calls are carried out one after the other. */
  flush(): Promise<void> {
    this.running++;
    const run = this.pending.then(async () => { while (await this.deliver()); }).finally(() => { this.running--; });
    // The chain goes on after a delivery that failed.
    this.pending = run.catch(() => undefined);
    return run;
  }

  /** One request. Tells whether there is more to send right after it. */
  private async deliver(): Promise<boolean> {
    const room = { events: MAX_BATCH, bytes: MAX_REQUEST, checked: MAX_CHECKED };
    const exposures = take(this.exposures, room);
    // The edge counts what a person does after the exposure of that person. So a metric waits until
    // all exposures that were recorded before it are sent, and sent with this request at the earliest.
    const first = this.exposures[0];
    const metrics = take(this.metrics, room, first ? (order.get(first) ?? 0) : Infinity);
    this.queuedContexts -= exposures.filter((e) => e.context).length;
    if (exposures.length + metrics.length === 0) return false;
    const body = JSON.stringify({ exposures, metrics });
    try {
      const response = await fetch(`${this.options.baseUrl.replace(/\/$/, '')}/v1/events`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${this.options.key}`,
        },
        body,
        keepalive: exposures.length + metrics.length < 100 && utf8.encode(body).length < MAX_KEEPALIVE,
        signal: AbortSignal.timeout(this.options.timeout ?? 10_000),
      });
      // The connection is not kept for a body that nobody reads.
      await response.body?.cancel().catch(() => undefined);
      if (response.status < 500 && response.status !== 429) return this.exposures.length + this.metrics.length > 0;
    } catch {
      // Network problem, handled below.
    }
    this.putBack(exposures, metrics);
    return false;
  }

  /**
   * Puts what was not delivered back in front. More has been queued in the meantime, so the newest
   * events beyond the limits are dropped, as when the queue is full.
   */
  private putBack(exposures: Exposure[], metrics: Metric[]): void {
    let kept = 0;
    let contexts = 0;
    this.exposures = [...exposures, ...this.exposures].filter((exposure) => {
      if (kept < MAX_QUEUE && (!exposure.context || contexts < MAX_QUEUED_CONTEXTS)) {
        kept++;
        if (exposure.context) contexts++;
        return true;
      }
      this.forget(exposure);
      return false;
    });
    this.queuedContexts = contexts;
    this.metrics.unshift(...metrics);
    if (this.metrics.length > MAX_QUEUE) this.metrics.length = MAX_QUEUE;
  }

  /** A dropped exposure was not reported: a later evaluation reports it. */
  private forget(exposure: Exposure): void {
    const reported = this.reported.get(exposure);
    if (!reported) return;
    this.seen.delete(reported.id);
    const tries = this.tries.get(reported.base);
    if (exposure.context && tries) this.tries.set(reported.base, tries - 1);
  }

  /** Delivers what is left and stops. */
  async close(): Promise<void> {
    clearInterval(this.timer);
    await this.flush();
  }

  private push<T>(queue: T[], item: T): void {
    if (queue.length < MAX_QUEUE) queue.push(item);
  }
}
