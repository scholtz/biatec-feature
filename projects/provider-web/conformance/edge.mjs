// What the tests and the Gherkin suites share: a server that answers the web provider as the edge
// of Biatec Feature does (OFREP bulk evaluation with a client key, ETag, the change stream and
// /v1/events), and that can refuse, disappear and change. It is not the edge of the product; the
// end-to-end test projects/e2e/tests/web-provider.test.mjs runs against that one.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { BiatecFeatureWebProvider } from '../dist/index.js';

const here = dirname(fileURLToPath(import.meta.url));

/** A file that `node scripts/fetch-conformance.mjs` downloads. */
export const downloaded = (path) => {
  try {
    return readFileSync(join(here, '../../../.conformance', path), 'utf8');
  } catch (error) {
    throw new Error(`the specification is missing, run: node scripts/fetch-conformance.mjs (${error.message})`);
  }
};

export const KEY = 'client-key';

/** A store in memory, as `localStorage` is one. */
export const memory = () => {
  const items = new Map();
  return {
    items,
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => void items.set(key, value),
    removeItem: (key) => void items.delete(key),
  };
};

export async function until(condition, ms = 5000) {
  const end = Date.now() + ms;
  while (!(await condition())) {
    if (Date.now() > end) throw new Error(`not within ${ms} ms`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

/**
 * Flags as `{ state, variants, defaultVariant, metadata, targeting }`, where `targeting` is a
 * function of the context that names a variant, or nothing.
 */
export class Edge {
  streams = new Set();
  /** The bulk requests that arrived. */
  requests = [];
  /** The connections to the stream that arrived. */
  connections = [];
  events = [];
  paths = [];
  revision = 1;
  /** `{ status, retryAfter, body }` answers every request with this. */
  fail;
  streamFail;
  /** Holds bulk requests until it resolves. */
  gate;

  constructor(flags = {}, { advertise = true } = {}) {
    this.flags = flags;
    this.advertise = advertise;
  }

  async start() {
    this.server = createServer((request, response) => void this.handle(request, response));
    await new Promise((resolve) => this.server.listen(this.port ?? 0, '127.0.0.1', resolve));
    this.port = this.server.address().port;
    return this;
  }

  stop() {
    this.server?.close();
    this.server?.closeAllConnections();
    this.server = undefined;
    this.streams.clear();
  }

  get url() {
    return `http://127.0.0.1:${this.port}`;
  }

  /** A provider for this edge. It keeps nothing unless a store is given. */
  provider(options = {}) {
    return new BiatecFeatureWebProvider({
      baseUrl: this.url, clientKey: KEY, cache: false, staleAfter: 20, flushInterval: 20, ...options,
    });
  }

  evaluate(context) {
    return Object.entries(this.flags).map(([key, flag]) => {
      const metadata = { ...flag.metadata, revision: this.revision };
      if (flag.state === 'DISABLED') return { key, reason: 'DISABLED', metadata };
      let variant = flag.defaultVariant;
      let reason = 'STATIC';
      if (flag.targeting) {
        const matched = flag.targeting(context);
        if (matched == null) {
          reason = 'UNKNOWN';
          metadata.reason = 'DEFAULT';
        } else {
          variant = matched;
          reason = 'TARGETING_MATCH';
        }
      }
      if (flag.experiment) metadata.experiment = flag.experiment;
      // A flag without a default variant has no value, and the default of the code applies.
      if (variant == null) return { key, reason: 'UNKNOWN', metadata: { ...metadata, reason: 'DEFAULT' } };
      return { key, value: flag.variants[variant], variant, reason, metadata };
    });
  }

  answer(context) {
    return {
      flags: this.evaluate(context),
      metadata: { flagSetId: 'test', revision: this.revision },
      ...(this.advertise ? { eventStreams: [{ type: 'sse', endpoint: { requestUri: `/ofrep/v1/stream?key=${KEY}` } }] } : {}),
    };
  }

  /** Replaces flags and tells the streams. */
  change(flags) {
    this.flags = flags;
    this.revision++;
    for (const stream of this.streams) stream.write(this.announcement());
  }

  announcement() {
    return `id: ${this.revision}\ndata: ${JSON.stringify({ type: 'refetchEvaluation', etag: String(this.revision) })}\n\n`;
  }

  refuse(response, { status, retryAfter, body }) {
    if (retryAfter !== undefined) response.setHeader('Retry-After', String(retryAfter));
    response.writeHead(status, { 'Content-Type': 'application/json' });
    response.end(JSON.stringify(body ?? { errorDetails: `status ${status}` }));
  }

  async handle(request, response) {
    const url = new URL(request.url, this.url);
    this.paths.push(url.pathname);
    // As behind a proxy that serves the edge under a path.
    url.pathname = url.pathname.replace(/^\/flags(?=\/)/, '');
    let text = '';
    for await (const chunk of request) text += chunk;
    if (url.pathname === '/ofrep/v1/stream') {
      this.connections.push({ at: Date.now(), last: request.headers['last-event-id'] });
      if (this.streamFail) return this.refuse(response, this.streamFail);
      if (this.streamPage) {
        response.writeHead(200, { 'Content-Type': 'text/html' });
        return response.end('<html>sign in</html>');
      }
      if (url.searchParams.get('key') !== KEY) return this.refuse(response, { status: 401 });
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      const known = request.headers['last-event-id'];
      response.write(known && Number(known) < this.revision ? this.announcement() : `id: ${this.revision}\ndata: {"type":"connected"}\n\n`);
      this.streams.add(response);
      response.on('close', () => this.streams.delete(response));
      return;
    }
    if (url.pathname === '/v1/events') {
      this.events.push(JSON.parse(text));
      response.writeHead(202);
      return response.end();
    }
    const body = JSON.parse(text);
    this.requests.push({ at: Date.now(), context: body.context, headers: request.headers, query: Object.fromEntries(url.searchParams) });
    if (this.gate) await this.gate;
    if (this.fail) return this.refuse(response, this.fail);
    if (request.headers.authorization !== `Bearer ${KEY}`) {
      response.writeHead(401);
      return response.end();
    }
    const answer = JSON.stringify(this.answer(body.context));
    Edge.check?.(JSON.parse(answer));
    const etag = `"${createHash('sha256').update(answer).digest('hex').slice(0, 32)}"`;
    response.setHeader('ETag', etag);
    if (request.headers['if-none-match'] === etag) {
      response.writeHead(304);
      return response.end();
    }
    response.writeHead(200, { 'Content-Type': 'application/json' });
    response.end(answer);
  }
}
