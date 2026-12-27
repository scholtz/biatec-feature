import { OpenFeature } from '@openfeature/server-sdk';

export const flags = (more = {}) => JSON.stringify({
  flags: {
    on: { state: 'ENABLED', variants: { on: true, off: false }, defaultVariant: 'on' },
    text: { state: 'ENABLED', variants: { hello: 'hello', bye: 'bye' }, defaultVariant: 'hello', ...more },
  },
});

/** A source that the test controls. */
export class FakeSource {
  watching = 0;
  watch(listener, signal) {
    this.listener = listener;
    this.watching++;
    signal.addEventListener('abort', () => { this.watching--; });
  }
  snapshot(text, context) { this.listener.snapshot({ flags: text, context }); }
  unreachable(message = 'connection refused') { this.listener.failure({ refused: false, message }); }
  refused(message = 'the key is not valid') { this.listener.failure({ refused: true, message }); }
}

/** A store in memory, the same interface as the one on disk. */
export class FakeStore {
  writes = [];
  cleared = 0;
  constructor(saved) { this.saved = saved; }
  async read() { return this.saved; }
  async write(snapshot) {
    if (this.failing) throw new Error(this.failing);
    if (this.slow) await new Promise((resolve) => setTimeout(resolve, this.slow));
    this.writes.push(snapshot);
    this.saved = { ...snapshot, savedAt: 1 };
  }
  async clear() { this.cleared++; this.saved = undefined; }
}

let domains = 0;
/** The SDK with the provider, and the events that it reported. */
export async function start(provider) {
  const domain = `test-${domains++}`;
  const events = [];
  for (const name of ['PROVIDER_READY', 'PROVIDER_STALE', 'PROVIDER_ERROR', 'PROVIDER_CONFIGURATION_CHANGED']) {
    provider.events.addHandler(name, (details) => events.push({ name, ...details }));
  }
  // A start that fails is a result, not an error of the test.
  const failures = [];
  const ready = OpenFeature.setProviderAndWait(domain, provider).catch((error) => { failures.push(error.message); });
  return { client: OpenFeature.getClient(domain), ready, events, domain, failures };
}

export const tick = () => new Promise((resolve) => setImmediate(resolve));
export const until = async (check, ms = 2000) => {
  for (const end = Date.now() + ms; Date.now() < end;) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error('timeout');
};
