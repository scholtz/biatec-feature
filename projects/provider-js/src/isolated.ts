import { GeneralError, NOOP_PROVIDER, OpenFeature, OpenFeatureAPI, type Provider } from '@openfeature/server-sdk';

/** What of the API is not in its types, in server SDK 1.23.0. */
interface Inner {
  allProviders: Provider[];
  setAwaitableProvider(domainOrProvider: string | Provider, provider?: Provider): unknown;
}

const instances = new Set<WeakRef<Inner>>();
const guarded = new WeakSet<Inner>();

/** Refuses a provider that another instance of the API has (specification 1.8.4). */
function guard(api: Inner): void {
  if (guarded.has(api)) return;
  guarded.add(api);
  instances.add(new WeakRef(api));
  const set = api.setAwaitableProvider;
  api.setAwaitableProvider = function (domainOrProvider, provider) {
    const candidate = typeof domainOrProvider === 'object' ? domainOrProvider : provider;
    for (const reference of instances) {
      const other = reference.deref();
      if (!other) instances.delete(reference);
      else if (other !== this && candidate && candidate !== NOOP_PROVIDER && other.allProviders.includes(candidate)) {
        throw new GeneralError(`Provider '${candidate.metadata.name}' is registered with another instance of the OpenFeature API`);
      }
    }
    return set.call(this, domainOrProvider, provider);
  };
}

/**
 * A new instance of the OpenFeature API that shares nothing with the global `OpenFeature` or with other
 * instances: providers, context, hooks, handlers and the propagator are its own (specification 1.8).
 * For tests, dependency injection and several applications in one process; otherwise use `OpenFeature`.
 *
 * Server SDK 1.23.0 has no such function. This one calls the constructor of `OpenFeatureAPI`, which the
 * types declare private. A version of the SDK with its own factory replaces it.
 */
export function createOpenFeature(): typeof OpenFeature {
  const Api = OpenFeatureAPI as unknown as new () => typeof OpenFeature;
  const api = new Api();
  const inner = api as unknown as Partial<Inner>;
  if (typeof inner.setAwaitableProvider !== 'function' || !Array.isArray(inner.allProviders)) {
    throw new Error('createOpenFeature does not support this version of @openfeature/server-sdk');
  }
  guard(OpenFeature as unknown as Inner);
  guard(api as unknown as Inner);
  return api;
}
