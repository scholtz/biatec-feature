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
}

const MAX_BATCH = 1000;
const MAX_QUEUE = 10_000;
const MAX_VALUE = 1e15;
const MAX_CONTEXT = 8_192;
const utf8 = new TextEncoder();

/** A copy that the edge can read, or nothing if it would be too large. */
function readable(context: Readonly<Record<string, unknown>>): Record<string, unknown> | undefined {
  try {
    const text = JSON.stringify(context);
    return text.length <= MAX_CONTEXT ? (JSON.parse(text) as Record<string, unknown>) : undefined;
  } catch {
    return undefined;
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
  private readonly tracked = new WeakSet<object>();
  private readonly timer: ReturnType<typeof setInterval>;

  constructor(private readonly options: EventsOptions) {
    this.timer = setInterval(() => void this.flush(), options.flushInterval ?? 5000);
    // Do not keep a Node.js process alive only for this.
    (this.timer as { unref?: () => void }).unref?.();
  }

  /** Register with `OpenFeature.addHooks(events.hook)`. */
  readonly hook: BaseHook<FlagValue, Record<string, unknown>, void, void> = {
    after: (context: Readonly<HookContext>, details: EvaluationDetails<FlagValue>) => {
      const { targetingKey } = context.context;
      if (!details.variant || !targetingKey || typeof targetingKey !== 'string') return;
      // The edge has decided if the answer says so. An in-process provider
      // only knows that an experiment is running, and the edge decides on the
      // context that it gets here.
      const decided = Boolean(details.flagMetadata?.experiment);
      if (!decided && details.flagMetadata?.biatecExposure !== true) return;
      const id = JSON.stringify([details.flagKey, details.variant, targetingKey]);
      if (this.seen.has(id)) return;
      const exposure: Exposure = { flag: details.flagKey, variant: details.variant, targetingKey };
      if (!decided) {
        const attributes = readable(context.context);
        if (!attributes) return;
        exposure.context = attributes;
      }
      if (this.seen.size >= MAX_QUEUE) this.seen.clear();
      this.seen.add(id);
      this.push(this.exposures, exposure);
    },
  };

  /** Records something that an experiment measures, such as a purchase. */
  track(name: string, targetingKey: string, value = 1): void {
    // The edge refuses a whole batch for one unreadable event.
    if (typeof targetingKey !== 'string' || !name || name.includes('\0') || utf8.encode(name).length > 100 || !Number.isFinite(value) || Math.abs(value) > MAX_VALUE) return;
    this.push(this.metrics, { name, targetingKey, value });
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
        if (context.targetingKey) this.track(name, context.targetingKey, details?.value);
      },
    });
  }

  async flush(): Promise<void> {
    const exposures = this.exposures.splice(0, MAX_BATCH);
    const metrics = this.metrics.splice(0, MAX_BATCH - exposures.length);
    if (exposures.length + metrics.length === 0) return;
    try {
      const response = await fetch(`${this.options.baseUrl.replace(/\/$/, '')}/v1/events`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${this.options.key}`,
        },
        body: JSON.stringify({ exposures, metrics }),
        keepalive: exposures.length + metrics.length < 100,
      });
      if (response.status < 500 && response.status !== 429) {
        if (this.exposures.length + this.metrics.length > 0) await this.flush();
        return;
      }
    } catch {
      // Network problem, handled below.
    }
    this.exposures.unshift(...exposures);
    this.metrics.unshift(...metrics);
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
