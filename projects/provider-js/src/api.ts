import { type Client, NOOP_TRANSACTION_CONTEXT_PROPAGATOR, OpenFeature, type OpenFeatureAPI } from '@openfeature/server-sdk';

/** What of the API is not in its types, in server SDK 1.23.0. */
interface Inner {
  _clientEvents: Map<string | undefined, { removeAllHandlers(): void }>;
  _clientEventHandlers: Map<string | undefined, [never, never][]>;
}

/**
 * The shutdown of specification 1.6.2 and 1.7.6: shuts down all providers and resets the API, so that
 * hooks, handlers, context and the propagator of the transaction context are gone and clients say
 * `NOT_READY`. `OpenFeature.close()` of server SDK 1.23.0 only shuts the providers down.
 *
 * @param api the API to reset; without it the global `OpenFeature`
 */
export async function shutdown(api: typeof OpenFeature | OpenFeatureAPI = OpenFeature): Promise<void> {
  const inner = api as unknown as Inner;
  // Rather than reset less without saying so.
  if (!(inner._clientEventHandlers instanceof Map) || !(inner._clientEvents instanceof Map)) {
    throw new Error('shutdown() does not support this version of @openfeature/server-sdk');
  }
  // The listeners that the SDK put on the providers stay there otherwise, and handlers would run twice
  // when a provider is registered again.
  for (const [domain, listeners] of inner._clientEventHandlers) {
    const { events } = api.getProvider(domain);
    for (const [type, listener] of listeners) events?.removeHandler(type, listener);
  }
  inner._clientEventHandlers.clear();
  await api.clearProviders();
  api.clearHooks();
  api.clearHandlers();
  // Handlers of clients.
  for (const emitter of inner._clientEvents.values()) emitter.removeAllHandlers();
  inner._clientEvents.clear();
  api.setContext({});
  api.setTransactionContextPropagator(NOOP_TRANSACTION_CONTEXT_PROPAGATOR);
}

const isPlain = (value: unknown): value is object => {
  if (typeof value !== 'object' || value === null) return false;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
};

/**
 * Makes the metadata that hooks of this client see immutable (specification 4.2.2.2 and 4.2.2.3), which
 * server SDK 1.23.0 leaves writable. Returns the same client. The metadata of the provider is frozen too.
 */
export function freezeMetadata<T extends Client>(client: T): T {
  let owner: object | null = client;
  let descriptor: PropertyDescriptor | undefined;
  while (owner && !descriptor) {
    descriptor = Object.getOwnPropertyDescriptor(owner, 'metadata');
    owner = Object.getPrototypeOf(owner);
  }
  const get = descriptor?.get;
  if (!get) return client;
  const freeze = (value: unknown) => {
    if (!isPlain(value) || Object.isFrozen(value)) return;
    Object.freeze(value);
    Object.values(value).forEach(freeze);
  };
  Object.defineProperty(client, 'metadata', {
    configurable: true,
    get() {
      const metadata = get.call(client) as { providerMetadata?: unknown };
      freeze(metadata.providerMetadata);
      return Object.freeze(metadata);
    },
  });
  return client;
}
