import { retryAfter } from './ofrep.js';

/** One event of `/ofrep/v1/stream`: fetch the values again. */
export interface Change {
  flagConfigEtag?: string;
  flagConfigLastModified?: string;
}

export interface StreamListener {
  open(): void;
  /** The stream is lost. It connects again by itself. */
  down(): void;
  /** The edge refuses the key of the stream. */
  refused(): void;
  change(change: Change): void;
}

export interface StreamOptions {
  url: string;
  fetch: typeof fetch;
  /** Milliseconds of silence after which the connection counts as lost. The edge writes every 20 seconds. */
  idle: number;
  /** Milliseconds before the first new attempt; doubled for each further one. */
  delay: number;
}

const MAX_DELAY = 60_000;

/**
 * Reads server-sent events with `fetch`. `EventSource` would hide the status and `Retry-After` of a
 * refusal, and it gives up for good after one.
 */
export class ChangeStream {
  private readonly stopped = new AbortController();
  private connection?: AbortController;
  private lastEventId?: string;
  private attempt = 0;
  private wake?: () => void;
  private wait?: ReturnType<typeof setTimeout>;

  constructor(private readonly options: StreamOptions, private readonly listener: StreamListener) {
    void this.run();
  }

  get url(): string {
    return this.options.url;
  }

  close(): void {
    this.stopped.abort();
    this.connection?.abort();
    clearTimeout(this.wait);
    this.wake?.();
  }

  private async run(): Promise<void> {
    while (!this.stopped.signal.aborted) {
      const asked = await this.connect().catch(() => undefined);
      if (this.stopped.signal.aborted) return;
      this.listener.down();
      const backoff = Math.min(MAX_DELAY, this.options.delay * 2 ** Math.min(this.attempt++, 16));
      // All browsers lose the edge at the same moment, so they do not come back together.
      // Never sooner, also when the edge says 0 or a date in the past.
      const delay = Math.max(asked ?? 0, backoff * (0.5 + Math.random() / 2));
      await new Promise<void>((resolve) => {
        this.wake = resolve;
        this.wait = setTimeout(resolve, delay);
      });
    }
  }

  /** Reads one connection to its end. Returns how long the edge asks to wait. */
  private async connect(): Promise<number | undefined> {
    const connection = new AbortController();
    this.connection = connection;
    let silence: ReturnType<typeof setTimeout> | undefined;
    const alive = () => {
      clearTimeout(silence);
      silence = setTimeout(() => connection.abort(), this.options.idle);
    };
    try {
      alive();
      const headers: Record<string, string> = { Accept: 'text/event-stream' };
      if (this.lastEventId) headers['Last-Event-ID'] = this.lastEventId;
      const send = this.options.fetch;
      const response = await send(this.options.url, { headers, signal: connection.signal, cache: 'no-store' });
      if (!response.ok || !response.body) {
        await response.body?.cancel().catch(() => undefined);
        if (response.status === 401 || response.status === 403) this.listener.refused();
        return retryAfter(response.headers);
      }
      this.listener.open();
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let rest = '';
      let data: string[] = [];
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return undefined;
        alive();
        // A connection that brings something has worked.
        this.attempt = 0;
        rest += decoder.decode(value, { stream: true });
        const lines = rest.split(/\r\n|\n|\r(?!$)/);
        rest = lines.pop()!;
        for (const line of lines) {
          if (line === '') {
            if (data.length > 0) this.dispatch(data.join('\n'));
            data = [];
            continue;
          }
          const colon = line.indexOf(':');
          const field = colon < 0 ? line : line.slice(0, colon);
          const text = colon < 0 ? '' : line.slice(colon + 1).replace(/^ /, '');
          if (field === 'data') data.push(text);
          else if (field === 'id') this.lastEventId = text;
        }
      }
    } finally {
      clearTimeout(silence);
    }
  }

  private dispatch(data: string): void {
    let event: { type?: unknown; etag?: unknown; lastModified?: unknown };
    try {
      event = JSON.parse(data);
    } catch {
      return;
    }
    // Other types are for later versions of the protocol.
    if (event?.type !== 'refetchEvaluation') return;
    const change: Change = {};
    if (event.etag !== undefined) change.flagConfigEtag = String(event.etag);
    if (event.lastModified !== undefined) change.flagConfigLastModified = String(event.lastModified);
    this.listener.change(change);
  }
}
