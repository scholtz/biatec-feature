import { ErrorCode } from '@openfeature/web-sdk';

/** One flag in the answer of a bulk evaluation. */
export interface Flag {
  key: string;
  value?: unknown;
  variant?: string;
  reason?: string;
  metadata?: Record<string, unknown>;
  errorCode?: string;
  errorDetails?: string;
}

/** What the edge answers, or nothing new. */
export type Answer =
  | { changed: false }
  | { changed: true; flags: Flag[]; etag?: string; metadata: Record<string, unknown>; stream?: string };

/** A request that did not give flags, and what to do about it. */
export class Failure extends Error {
  constructor(
    message: string,
    readonly code: ErrorCode = ErrorCode.GENERAL,
    /** Whether the same request may succeed later. */
    readonly retryable = true,
    /** Milliseconds that the edge asks to wait. */
    readonly retryAfter?: number,
    /** Nothing was sent, because the time that the edge asked for has not passed. */
    readonly deferred = false,
  ) {
    super(message);
  }

  /** The key is not valid: nothing will help. */
  get fatal(): boolean {
    return this.code === ErrorCode.PROVIDER_FATAL;
  }
}

const MAX_RETRY_AFTER = 3_600_000;

/** `Retry-After` in seconds or as a date, in milliseconds. */
export function retryAfter(headers: Headers, now = Date.now()): number | undefined {
  const text = headers.get('retry-after');
  if (!text) return undefined;
  const milliseconds = /^\d+$/.test(text.trim()) ? Number(text) * 1000 : Date.parse(text) - now;
  return Number.isNaN(milliseconds) ? undefined : Math.min(MAX_RETRY_AFTER, Math.max(0, milliseconds));
}

export interface Request {
  baseUrl: string;
  key: string;
  context: unknown;
  etag?: string;
  /** What a change event said, for a replica of the edge that is behind. */
  query?: Record<string, string>;
  signal: AbortSignal;
  timeout: number;
  fetch: typeof fetch;
}

/** The address of the change stream that the edge advertises to client keys. */
function streamOf(body: { eventStreams?: unknown }, baseUrl: string): string | undefined {
  if (!Array.isArray(body.eventStreams)) return undefined;
  for (const stream of body.eventStreams as { type?: string; url?: string; endpoint?: { origin?: string; requestUri?: string } }[]) {
    if (stream?.type !== 'sse') continue;
    try {
      if (stream.url) return new URL(stream.url).href;
      const uri = stream.endpoint?.requestUri;
      if (!uri) continue;
      if (stream.endpoint?.origin) return new URL(uri, stream.endpoint.origin).href;
      // A proxy that serves the edge under a path does not tell the edge, so the path is kept.
      const base = new URL(baseUrl);
      const prefix = base.pathname.replace(/\/+$/, '');
      return new URL(uri.startsWith('/') && !uri.startsWith(`${prefix}/`) ? prefix + uri : uri, base.origin).href;
    } catch {
      // An address that cannot be read is no stream.
    }
  }
  return undefined;
}

/** A bulk evaluation over OFREP. Throws a `Failure`. */
export async function evaluateAll(request: Request): Promise<Answer> {
  const query = new URLSearchParams(request.query).toString();
  const headers: Record<string, string> = { 'Content-Type': 'application/json', Authorization: `Bearer ${request.key}` };
  if (request.etag) headers['If-None-Match'] = request.etag;
  const abort = new AbortController();
  const stop = () => abort.abort();
  request.signal.addEventListener('abort', stop);
  const timer = setTimeout(stop, request.timeout);
  try {
    let body: string;
    try {
      body = JSON.stringify({ context: request.context });
    } catch (error) {
      throw new Failure(`the context cannot be sent: ${(error as Error).message}`, ErrorCode.INVALID_CONTEXT, false);
    }
    const url = `${request.baseUrl}/ofrep/v1/evaluate/flags${query ? `?${query}` : ''}`;
    // Called without `this`: the fetch of a browser refuses another object.
    const send = request.fetch;
    const response = await send(url, { method: 'POST', headers, body, signal: abort.signal, cache: 'no-store' });
    if (response.status === 304) return { changed: false };
    const answer = (await response.json().catch(() => undefined)) as Record<string, unknown> | undefined;
    if (response.ok && Array.isArray(answer?.flags)) {
      return {
        changed: true,
        flags: answer.flags as Flag[],
        etag: response.headers.get('etag') ?? undefined,
        metadata: (answer.metadata ?? {}) as Record<string, unknown>,
        stream: streamOf(answer, request.baseUrl),
      };
    }
    const detail = typeof answer?.errorDetails === 'string' ? answer.errorDetails : `the edge answered ${response.status}`;
    if (response.status === 401 || response.status === 403) {
      throw new Failure(`the edge refuses this key: ${detail}`, ErrorCode.PROVIDER_FATAL, false);
    }
    if (response.status === 400) {
      const code = Object.values(ErrorCode).find((known) => known === answer?.errorCode) ?? ErrorCode.GENERAL;
      throw new Failure(detail, code, false);
    }
    throw new Failure(detail, ErrorCode.GENERAL, true, retryAfter(response.headers));
  } catch (error) {
    if (error instanceof Failure) throw error;
    throw new Failure(`the edge cannot be reached: ${(error as Error).message}`);
  } finally {
    clearTimeout(timer);
    request.signal.removeEventListener('abort', stop);
  }
}
