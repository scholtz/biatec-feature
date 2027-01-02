# OpenFeature compliance

How Biatec Feature meets the [OpenFeature specification](https://github.com/open-feature/spec/tree/main/specification), **version 0.9.0** (commit `d5b0a734`), number by number. Assessed on 2 January 2027 with Biatec Feature 1.1.0 and the changes of [issue 220](https://github.com/scholtz/biatec-feature/issues/220).

## What is assessed

Most of the specification is about the SDK, and Biatec Feature has no SDK of its own. Applications use the OpenFeature SDK and a provider. So each line says who answers for it:

| Answered by | What it is |
|---|---|
| Provider | `@biatec/feature-provider` ([projects/provider-js](../projects/provider-js)), the Biatec provider for Node.js, with its helpers. Not published to npm yet. [PROVIDERS.md](PROVIDERS.md) says what a Biatec provider in any language does |
| Provider, in a browser | `@biatec/feature-provider-web` ([projects/provider-web](../projects/provider-web)), the Biatec provider for browsers. Not published to npm yet |
| Events | `@biatec/feature-events` ([projects/events-js](../projects/events-js)), the hook and tracking for other providers |
| SDK | `@openfeature/server-sdk` 1.23.0 for Node.js and `@openfeature/web-sdk` 1.10.0 for browsers, which are not part of Biatec Feature |

The requirements of a static context (the client-side paradigm: 1.3.2, 1.4.2, 1.7.2, 3.2.2, 3.2.4, 3.3.2, 4.3.3, 5.3.4, 6.1.2, and the functions `on context changed` of 2.6.1 and 2.8.4) are assessed for the browser, with the web SDK and the web provider. All other lines are assessed for an application in Node.js, with the server SDK and the Node.js provider, and say nothing about the browser unless their note does. In particular, the helpers of the lines *With a helper* are part of the Node.js package only. SDKs of other languages, and the OFREP and flagd providers of the OpenFeature project, are not assessed here. The edge serves those providers (Appendix C, and [section 4.7 of the specification of the product](SPECIFICATION.md)), and the end-to-end tests run them.

**Biatec Feature** is the first release that has the behaviour. `—` means that no release of Biatec Feature implements it, because the SDK does or nobody does. `unreleased` is on the main branch and not in a release.

**Status:** *With a helper* means that the requirement is a duty of the SDK, which does not meet it, and that it is met when the application uses what the provider package ships for it: a hook, a function or a factory. An application that does not is where the SDK leaves it. *Does not apply* means that the condition of the requirement is not met, or that it is an optional feature (MAY) that is not used.

**Checked by:** *Gherkin* is a scenario of Appendix B or of the provider suite; *test* is [sdk.test.mjs](../projects/provider-js/conformance/sdk.test.mjs); *tests of the provider* are in [projects/provider-js/test](../projects/provider-js/test) (also what runs the helpers); *web test* is [static-context.test.mjs](../projects/provider-web/test/static-context.test.mjs), and *tests of the web provider* are the others [beside it](../projects/provider-web/test); *code* was read and has no test of its own here.

## Summary

| Section | Full | With a helper | Partial | Not implemented | Does not apply | Condition that applies |
|---|---|---|---|---|---|---|
| 1. Flag evaluation API | 37 | 7 | 0 | 0 | 2 | 8 |
| 2. Providers | 28 | 0 | 0 | 0 | 1 | 3 |
| 3. Evaluation context | 17 | 0 | 0 | 0 | 0 | 6 |
| 4. Hooks | 27 | 2 | 0 | 0 | 2 | 4 |
| 5. Events | 18 | 0 | 1 | 0 | 0 | 1 |
| 6. Tracking | 6 | 0 | 0 | 0 | 0 | 2 |
| **All 172** | **133** | **9** | **1** | **0** | **5** | **24** |

| Answered by | Full | With a helper | Partial | Not implemented | Does not apply | Condition that applies |
|---|---|---|---|---|---|---|
| Provider | 28 | 0 | 0 | 0 | 1 | 4 |
| SDK + Provider | 8 | 9 | 1 | 0 | 0 | 0 |
| SDK | 97 | 0 | 0 | 0 | 2 | 20 |
| Nobody (JavaScript) | 0 | 0 | 0 | 0 | 2 | 0 |

### What is left

| Number or appendix | Gap |
|---|---|
| Error code (5.1.5) | When `initialize` fails, server SDK 1.23.0 emits an error event without a code, next to the one of the provider, which has one. Nothing in a provider can change the event of the SDK; [lifecycle events](#lifecycle-events) says when it goes away |
| Appendix D | The edge puts `flagSetId` and `revision` into a bulk OFREP answer, not `version` or `contextId`. The Node.js provider is complete |
| 1.3.4, 1.6.2, 1.7.6, 1.8, 4.2.2.2, 4.2.2.3 | Met only with a helper. To meet them without one, the SDK has to change: [open-feature/js-sdk#1441](https://github.com/open-feature/js-sdk/issues/1441) tracks its work on specification 0.9.0 |

## 1. Flag evaluation API

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/01-flag-evaluation.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 1.1.1 | The API is a global singleton | SHOULD | SDK | ✅ Full | — | code |  |
| 1.1.2.1 | A function sets the default provider | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.1.2.2 | `initialize` is called before the provider is used, with the domain | MUST | SDK | ✅ Full | — | Gherkin, code |  |
| 1.1.2.3 | The replaced provider is shut down | MUST | SDK | ✅ Full | — | test |  |
| 1.1.2.4 | Set a provider and wait for it | SHOULD | SDK | ✅ Full | — | Gherkin | `setProviderAndWait` |
| 1.1.3 | Bind a provider to a domain | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.1.4 | Add hooks to the API | MUST | SDK | ✅ Full | — | code |  |
| 1.1.5 | Read the metadata of the provider | MUST | SDK | ✅ Full | — | code |  |
| 1.1.6 | Create a client, optionally for a domain | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.1.7 | Creating a client does not throw | MUST NOT | SDK | ✅ Full | — | Gherkin |  |
| 1.1.8 | Condition: the provider is domain-scoped | — | Provider | ➖ Applies | — | tests of the provider, web test | Node.js: with the option `domainScoped`. Web: always |
| 1.1.8.1 | A domain-scoped provider is bound to one domain | MUST NOT | SDK | ✅ Full | — | test | For providers that declare it |
| 1.2.1 | Add hooks to a client | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.2.2 | The client has metadata with an immutable domain | MUST | SDK | ✅ Full | — | code | A write has no effect |
| 1.3.1 | Condition: dynamic context | — | SDK | ➖ Applies | — | — | Server SDK |
| 1.3.1.1 | Typed evaluation methods with context and options | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.3.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 1.3.2.1 | Typed methods without context | MUST | SDK | ✅ Full | — | web test | Web SDK |
| 1.3.3 | Condition: the language tells integers from floats | — | — | ➖ Does not apply | — | — | JavaScript has one number type |
| 1.3.3.1 | Separate methods for integers and floats | SHOULD | — | ➖ Does not apply | — | — |  |
| 1.3.4 | A value of the wrong type gives the default value | SHOULD | SDK + Provider | 🧩 With a helper | 1.0.0 | test, Gherkin, tests of the provider | The Biatec provider answers `TYPE_MISMATCH` by itself; the SDK does not check what another provider returns, and `typeCheckHook` does |
| 1.4.1 | Condition: dynamic context | — | SDK | ➖ Applies | — | — |  |
| 1.4.1.1 | Detailed evaluation methods | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 1.4.2.1 | Detailed methods without context | MUST | SDK | ✅ Full | — | web test | Web SDK |
| 1.4.3 | Details hold the value | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.4 | Condition: the language has generics | — | SDK | ➖ Applies | — | — | TypeScript |
| 1.4.4.1 | Details are generic in the type of the value | SHOULD | SDK | ✅ Full | — | code |  |
| 1.4.5 | Details hold the flag key | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.6 | Details hold the variant of the provider | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.7 | Details hold the reason of the provider | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.8 | A failure gives an error code | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.9 | A failure gives the reason `ERROR` | SHOULD | SDK | ✅ Full | — | Gherkin |  |
| 1.4.10 | Evaluation never throws, and gives the default value | MUST NOT | SDK | ✅ Full | — | Gherkin, test |  |
| 1.4.11 | Client methods write no log messages | SHOULD NOT | SDK | ✅ Full | — | test |  |
| 1.4.12 | Non-blocking evaluation | SHOULD | SDK | ✅ Full | — | code | Promises |
| 1.4.13 | Details may hold an error message | MAY | SDK | ✅ Full | — | test |  |
| 1.4.14 | Details hold the flag metadata, or an empty record | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.4.15 | Condition: data can be marked immutable | — | SDK | ➖ Applies | — | — |  |
| 1.4.15.1 | Flag metadata is immutable | MUST | SDK | ✅ Full | — | Gherkin | Frozen |
| 1.5.1 | Hooks of one evaluation run with the others | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.6.1 | A shutdown function reaches all providers | MUST | SDK | ✅ Full | — | test | `OpenFeature.close()` |
| 1.6.2 | Shutdown resets hooks, handlers, context, propagators and providers | MUST | SDK + Provider | 🧩 With a helper | unreleased | test, tests of the provider | `shutdown()`. `OpenFeature.close()` of the SDK shuts providers down only |
| 1.7.1 | The client tells the status of its provider | MUST | SDK | ✅ Full | — | Gherkin |  |
| 1.7.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 1.7.2.1 | The status can be `RECONCILING` | MUST | SDK | ✅ Full | — | web test | Web SDK, while the web provider fetches the values of the new context |
| 1.7.3 | `READY` after `PROVIDER_READY` | MUST | SDK | ✅ Full | — | Gherkin | The SDK takes it from the return of `initialize`, and later from events |
| 1.7.4 | `ERROR` after `PROVIDER_ERROR` | MUST | SDK | ✅ Full | — | Gherkin | As 1.7.3 |
| 1.7.5 | `FATAL` after `PROVIDER_ERROR` with `PROVIDER_FATAL` | MUST | SDK + Provider | ✅ Full | unreleased | test, Gherkin | The Biatec provider reports it when its settings cannot be used |
| 1.7.6 | `NOT_READY` once the provider is shut down | MUST | SDK + Provider | 🧩 With a helper | unreleased | test, tests of the provider | `NOT_READY` after `shutdown()`; after `OpenFeature.close()` of the SDK a client still says `READY` |
| 1.8.1 | A factory creates isolated API instances | MUST | SDK + Provider | 🧩 With a helper | unreleased | test, tests of the provider | `createOpenFeature()`; the SDK has none |
| 1.8.2 | Such instances have the same contract | MUST | SDK + Provider | 🧩 With a helper | unreleased | tests of the provider | They are instances of the class of the global one |
| 1.8.3 | The factory lives in its own module | SHOULD | SDK + Provider | 🧩 With a helper | unreleased | tests of the provider | `@biatec/feature-provider/isolated` |
| 1.8.4 | One provider instance is not registered with two API instances | SHOULD NOT | SDK + Provider | 🧩 With a helper | unreleased | tests of the provider | The factory makes its instances and the global one refuse a provider that another of them has. An instance made otherwise does not |

## 2. Providers

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/02-providers.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 2.1.1 | The provider has metadata with a name | MUST | Provider | ✅ Full | 1.0.0 | Gherkin | `Biatec Feature` |
| 2.2.1 | Methods that resolve a flag from key, default and context | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.2 | Condition: the language tells the types apart | — | Provider | ➖ Applies | — | — |  |
| 2.2.2.1 | Typed resolution: boolean, number, string, structure | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.3 | The resolution holds the value | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.4 | It holds the variant | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.5 | It holds the reason | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin | `STATIC`, `TARGETING_MATCH`, `SPLIT`, `DEFAULT`, `DISABLED`, and with the option `cache`, `CACHED` |
| 2.2.6 | No error code in normal execution | MUST NOT | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.7 | A failure has an error code | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.8 | Condition: the language has generics | — | Provider | ➖ Applies | — | — |  |
| 2.2.8.1 | The resolution is generic in the type of the value | SHOULD | Provider | ✅ Full | 1.0.0 | code |  |
| 2.2.9 | The resolution holds flag metadata | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.2.10 | Metadata values are boolean, string or number | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.3.1 | The provider can add hooks | MUST | Provider | ✅ Full | 1.0.0 | tests of the provider | Adds the context of the edge, reports exposures |
| 2.3.2 | No error message in normal execution | MUST NOT | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.3.3 | A failure may have an error message | MAY | Provider | ✅ Full | 1.0.0 | code |  |
| 2.4.1 | Initialization with the global context and domain | MAY | Provider | ✅ Full | 1.0.0 | Gherkin | `initialize` needs neither |
| 2.4.2 | Condition: the provider has `initialize` | — | Provider | ➖ Applies | — | — |  |
| 2.4.2.1 | `initialize` fails when the provider cannot evaluate | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin | A saved copy of the flags lets it start, as `STALE` |
| 2.4.3 | The provider may declare itself domain-scoped | MAY | Provider | ✅ Full | unreleased | tests of the provider, web test | Node.js: optional, `domainScoped`, off by default. Web: always |
| 2.4.4 | A domain-scoped provider takes the domain | MUST | Provider | ✅ Full | unreleased | tests of the provider, web test | The saved values are kept per domain |
| 2.5.1 | Graceful shutdown | MAY | Provider | ✅ Full | 1.0.0 | Gherkin | Delivers the last events |
| 2.5.2 | After shutdown the provider is uninitialized again | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.5.3 | Shutdown is idempotent | SHOULD | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 2.6.1 | `on context changed` | MAY | Provider | ✅ Full | unreleased | web test, tests of the web provider | The web provider fetches the values of the new context. The Node.js provider has no such function: it is for static context |
| 2.7.1 | The provider can track events | MAY | Provider | ✅ Full | 1.0.0 | tests of the provider | Needs the option `url`, and a targeting key |
| 2.8.1 | An event for every change of status | MUST | Provider | ✅ Full | unreleased | tests of the providers | Every change of status; see [lifecycle events](#lifecycle-events) |
| 2.8.2 | `PROVIDER_READY` is emitted before `initialize` returns | MUST | Provider | ✅ Full | unreleased | tests of the provider, web test | See [lifecycle events](#lifecycle-events) |
| 2.8.3 | `PROVIDER_ERROR` is emitted before `initialize` fails | MUST | Provider | ✅ Full | unreleased | tests of the provider, web test | `PROVIDER_FATAL` when the settings cannot be used, and in the browser when the edge refuses the key |
| 2.8.4 | Events of `on context changed` | MUST | Provider | ✅ Full | unreleased | web test | Web provider. The option `lifecycleEvents: false` leaves these events to the SDK |
| 2.8.5 | Condition: the provider has no `initialize` | — | Provider | ➖ Does not apply | — | — |  |
| 2.8.5.1 | The SDK treats such a provider as `READY` | MUST | SDK | ✅ Full | — | code |  |

## 3. Evaluation context

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/03-evaluation-context.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 3.1.1 | Optional targeting key | MUST | SDK + Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 3.1.2 | Custom fields: boolean, string, number, datetime, structure | MUST | SDK + Provider | ✅ Full | 1.1.0 | tests of the provider | In 1.0.0 and 1.0.1 partial: a `Date` never met a date condition of the Biatec provider. Dates are found in plain objects and arrays, not inside instances of classes |
| 3.1.3 | Read fields by key and all at once | MUST | SDK | ✅ Full | — | code | A plain object |
| 3.1.4 | Keys are unique | MUST | SDK | ✅ Full | — | code | A plain object |
| 3.2.1 | Condition: dynamic context | — | SDK | ➖ Applies | — | — |  |
| 3.2.1.1 | API, client and invocation take context | MUST | SDK | ✅ Full | — | Gherkin |  |
| 3.2.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 3.2.2.1 | Set the global context | MUST | SDK | ✅ Full | — | web test | `OpenFeature.setContext` |
| 3.2.2.2 | Client and invocation take no context | MUST NOT | SDK | ✅ Full | — | web test | The client has no method for it, and a context given to an evaluation is not used |
| 3.2.2.3 | Set context for a domain | MUST | SDK | ✅ Full | — | web test | Web SDK |
| 3.2.2.4 | Manage the context of a domain | MUST | SDK | ✅ Full | — | web test | Web SDK |
| 3.2.3 | Merge order: API, transaction, client, invocation, before hooks | MUST | SDK | ✅ Full | — | Gherkin | The context values of the edge are added by a hook of the provider, and win |
| 3.2.4 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 3.2.4.1 | Setting the global context runs `on context changed` | MUST | SDK | ✅ Full | — | web test | The web provider fetches the values of the new context |
| 3.2.4.2 | Setting the context of a domain runs it for its provider | MUST | SDK | ✅ Full | — | web test | Web SDK |
| 3.3.1 | Condition: dynamic context | — | SDK | ➖ Applies | — | — |  |
| 3.3.1.1 | Set a transaction context propagator | SHOULD | SDK | ✅ Full | — | Gherkin |  |
| 3.3.1.2 | Condition: the SDK propagates context | — | SDK | ➖ Applies | — | — |  |
| 3.3.1.2.1 | Set the context of the transaction through the API | MUST | SDK | ✅ Full | — | Gherkin |  |
| 3.3.1.2.2 | The propagator sets it | MUST | SDK | ✅ Full | — | code |  |
| 3.3.1.2.3 | The propagator reads it | MUST | SDK | ✅ Full | — | code |  |
| 3.3.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 3.3.2.1 | There is no propagator | MUST NOT | SDK | ✅ Full | — | web test | Web SDK |

## 4. Hooks

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/04-hooks.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 4.1.1 | Hook context: key, type, context, default, hook data | MUST | SDK | ✅ Full | — | code |  |
| 4.1.2 | Hook context: metadata of client and provider | SHOULD | SDK | ✅ Full | — | code |  |
| 4.1.3 | Key, type and default are immutable | MUST | SDK | ✅ Full | — | code | A write throws |
| 4.1.4 | Condition: dynamic context | — | SDK | ➖ Applies | — | — |  |
| 4.1.4.1 | Context is mutable only in `before` | MUST | SDK | ✅ Full | — | code |  |
| 4.1.5 | Hook data is mutable | MUST | SDK | ✅ Full | — | code |  |
| 4.2.1 | Hints are a map of values | MUST | SDK | ✅ Full | — | code |  |
| 4.2.2 | Condition: data can be marked immutable | — | SDK | ➖ Applies | — | — |  |
| 4.2.2.1 | Hints are immutable | MUST | SDK | ✅ Full | — | test |  |
| 4.2.2.2 | Client metadata in the hook context is immutable | MUST | SDK + Provider | 🧩 With a helper | unreleased | test, tests of the provider | `freezeMetadata(client)`; the SDK leaves it writable |
| 4.2.2.3 | Provider metadata in the hook context is immutable | MUST | SDK + Provider | 🧩 With a helper | unreleased | test, tests of the provider | The metadata of the Biatec provider is frozen; `freezeMetadata(client)` for others |
| 4.3.1 | A hook has at least one stage | MUST | SDK + Provider | ✅ Full | 0.1.0 | code | The hook of the events package has `after` |
| 4.3.2 | Hook data is created per hook and evaluation | MUST | SDK | ✅ Full | — | code |  |
| 4.3.2 | Condition: dynamic context | — | SDK | ➖ Applies | — | — | The specification uses this number twice |
| 4.3.2.1 | `before` runs first and may return context | MUST | SDK | ✅ Full | — | Gherkin |  |
| 4.3.3 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 4.3.3.1 | `before` returns nothing | MUST | SDK | ✅ Full | — | web test | What a hook returns does not reach the values |
| 4.3.4 | Context of a `before` hook reaches the next ones | MUST | SDK | ✅ Full | — | code |  |
| 4.3.5 | It is merged with the evaluation context | MUST | SDK | ✅ Full | — | Gherkin |  |
| 4.3.6 | `after` runs after resolution | MUST | SDK | ✅ Full | — | Gherkin |  |
| 4.3.7 | `error` runs on errors | MUST | SDK | ✅ Full | — | Gherkin, test |  |
| 4.3.8 | `finally` runs last, with the details | MUST | SDK | ✅ Full | — | Gherkin |  |
| 4.3.9 | Condition: `finally` is a reserved word | — | SDK | ➖ Does not apply | — | — | JavaScript allows it as the name of a property |
| 4.3.9.1 | Use `finallyAfter` instead | SHOULD | SDK | ➖ Does not apply | — | — |  |
| 4.4.1 | Register hooks on API, client, provider and invocation | MUST | SDK + Provider | ✅ Full | 1.0.0 | Gherkin, code |  |
| 4.4.2 | Stack-wise order of the hooks | MUST | SDK | ✅ Full | — | Gherkin, code | Gherkin checks the order within one invocation |
| 4.4.3 | A failing `finally` does not stop the others | MUST | SDK | ✅ Full | — | test |  |
| 4.4.4 | A failing `error` does not stop the others | MUST | SDK | ✅ Full | — | test |  |
| 4.4.5 | Errors of `before` and `after` run `error` | MUST | SDK | ✅ Full | — | test |  |
| 4.4.6 | After such an error no more hooks of that stage run | MUST NOT | SDK | ✅ Full | — | test |  |
| 4.4.7 | An error in `before` gives the default value | MUST | SDK | ✅ Full | — | test |  |
| 4.5.1 | Options may hold hints | MAY | SDK | ✅ Full | — | code |  |
| 4.5.2 | Hints reach every hook | MUST | SDK | ✅ Full | — | code |  |
| 4.5.3 | A hook cannot change the hints | MUST NOT | SDK | ✅ Full | — | test | Frozen |
| 4.6.1 | Hook data takes any value | MUST | SDK | ✅ Full | — | code |  |

## 5. Events

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/05-events.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 5.1.1 | The provider can signal events with details | MUST | Provider | ✅ Full | 1.0.0 | Gherkin |  |
| 5.1.2 | Handlers of the client and the API run | MUST | SDK | ✅ Full | — | Gherkin, test |  |
| 5.1.3 | Handlers of other clients do not run | MUST NOT | SDK | ✅ Full | — | test |  |
| 5.1.4 | Error events have a message | SHOULD | SDK + Provider | ✅ Full | 1.0.0 | code |  |
| 5.1.5 | Error events have an error code | SHOULD | SDK + Provider | 🟡 Partial | 1.0.0 | tests of the provider | The event of the provider has a code; the event that the SDK makes as well when `initialize` fails has none |
| 5.2.1 | Handlers on a client | MUST | SDK | ✅ Full | — | Gherkin |  |
| 5.2.2 | Handlers on the API | MUST | SDK | ✅ Full | — | test |  |
| 5.2.3 | Event details name the provider | MUST | SDK | ✅ Full | — | test |  |
| 5.2.4 | Handlers take the details | MUST | SDK | ✅ Full | — | Gherkin |  |
| 5.2.5 | A failing handler does not stop the others | MUST | SDK | ✅ Full | — | test |  |
| 5.2.6 | Handlers stay when the provider changes | MUST | SDK | ✅ Full | — | test |  |
| 5.2.7 | Handlers can be removed | MUST | SDK | ✅ Full | — | test |  |
| 5.3.1 | `PROVIDER_READY` runs its handlers | MUST | SDK | ✅ Full | — | Gherkin |  |
| 5.3.2 | `PROVIDER_ERROR` runs its handlers | MUST | SDK | ✅ Full | — | Gherkin |  |
| 5.3.3 | A late handler runs at once when the status fits | MUST | SDK | ✅ Full | — | Gherkin |  |
| 5.3.4 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 5.3.4.1 | `RECONCILING` handlers run | MUST | SDK | ✅ Full | — | web test | With the web provider a handler runs twice, see [lifecycle events](#lifecycle-events) |
| 5.3.4.2 | `PROVIDER_CONTEXT_CHANGED` handlers run | MUST | SDK | ✅ Full | — | web test | As 5.3.4.1 |
| 5.3.4.3 | `PROVIDER_ERROR` handlers run | MUST | SDK | ✅ Full | — | web test | As 5.3.4.1 |
| 5.3.5 | The status changes before the handlers run | MUST | SDK | ✅ Full | — | test |  |

## 6. Tracking

[The section of the specification](https://github.com/open-feature/spec/blob/v0.9.0/specification/sections/06-tracking.md)

| Number | Requirement (shortened) | Level | Answered by | Status | Biatec Feature | Checked by | Note |
|---|---|---|---|---|---|---|---|
| 6.1.1 | Condition: dynamic context | — | SDK | ➖ Applies | — | — |  |
| 6.1.1.1 | The client has `track` | MUST | SDK | ✅ Full | — | test |  |
| 6.1.2 | Condition: static context | — | SDK | ➖ Applies | — | — | Browser |
| 6.1.2.1 | `track` without context | MUST | SDK | ✅ Full | — | web test | The context of the API is used |
| 6.1.3 | Context of `track` is merged in order | MUST | SDK | ✅ Full | — | test |  |
| 6.1.4 | `track` does nothing when the provider cannot | MUST | SDK | ✅ Full | — | test | For the OFREP and flagd providers, `withTracking` of the events package adds tracking (1.0.0) |
| 6.2.1 | Optional numeric value | MUST | SDK + Provider | ✅ Full | 1.0.0 | tests of the provider |  |
| 6.2.2 | Custom fields of a tracked event | MUST | SDK + Provider | ✅ Full | unreleased | test, code | The provider and the events package send them, up to 20 fields and 2048 bytes; kept with the events that an experiment measures |

## Lifecycle events

Version 0.9.0 makes the provider emit `PROVIDER_READY` and `PROVIDER_ERROR` itself (2.8.2, 2.8.3; [Appendix E](https://github.com/open-feature/spec/blob/v0.9.0/specification/appendix-e-migrations.md)), and asks SDKs for a marker by which a provider says that it does. The Biatec provider emits them.

No released SDK for Node.js has the marker: 1.23.0, the latest, emits both events itself after `initialize` returns. So with it **every `READY` and `ERROR` handler of the application runs twice** for each initialization: after a start with flags from the edge, after a start from a copy (`READY` twice, then `STALE` once), and after a failed start (`ERROR` twice, the first with an error code, the second without; with settings that cannot be used, the first with `PROVIDER_FATAL`). Events while the provider runs are emitted once. Appendix E expects these duplicates of a provider without the marker. A handler should be safe to run twice.

The provider already carries the marker as it is proposed in [open-feature/js-sdk#1534](https://github.com/open-feature/js-sdk/pull/1534), `emitsLifecycleEvents = true`. That pull request is not merged, so the name may still change. When an SDK has it, the duplicates end, and 5.1.5 is met.

`FATAL` is reported only for settings that can never work. A key that the edge refuses is `ERROR`, and the provider keeps asking: an organization that is blocked has its keys taken from the edge, and gets them back when it is unblocked.

**In a browser.** `@openfeature/web-sdk` 1.10.0 also emits `READY`, `ERROR`, `RECONCILING` and `CONTEXT_CHANGED` itself, so with the web provider each handler of these four runs twice for one change. With the option `lifecycleEvents: false` the web provider leaves them to the SDK, and each runs once; 2.8.2 to 2.8.4 are then not met by the provider. `STALE`, `CONFIGURATION_CHANGED` and the `READY` after an outage come from the web provider only. Here a key that the edge refuses is `FATAL`: the values and the saved copy are dropped, and nothing is asked again.

## Appendices

| Appendix | Status | Biatec Feature | Note |
|---|---|---|---|
| A: in-memory provider | ➖ Does not apply | — | A duty of SDKs; SDK 1.23.0 has one |
| A: multi-provider | ✅ Full | unreleased | A duty of SDKs; SDK 1.23.0 has one. The Biatec provider is tested inside it |
| A: logging hook | 🧩 With a helper | unreleased | A duty of SDKs; SDK 1.23.0 exports none. The provider ships `loggingHook` |
| B: Gherkin suites | ✅ Full | 1.1.0 | Both providers, see [Gherkin suites](#gherkin-suites) |
| C: remote evaluation protocol (OFREP) | ✅ Full | 0.1.0 | The edge. [ofrep.test.mjs](../projects/e2e/tests/ofrep.test.mjs) compares its answers with the description of the protocol. Over OFREP the reason `DEFAULT` is sent as `UNKNOWN`, with `DEFAULT` in the metadata |
| D: observability | 🟡 Partial | 0.1.0 | The Node.js provider gives `flagSetId` and `version` (a hash of the flag set) and ships `telemetryHook`; the targeting key stands for `contextId`. The edge puts `flagSetId` and `revision` into the metadata of a bulk OFREP answer, not `version` or `contextId` |
| E: migrations | ✅ Full | unreleased | The provider emits its lifecycle events, see above |

## Gherkin suites

Run them with:

```bash
node scripts/fetch-conformance.mjs
(cd projects/events-js && npm ci)
(cd projects/provider-js && npm ci && npm run conformance)
(cd projects/provider-web && npm ci && npm run conformance)
```

CI runs the same. The files are downloaded at fixed commits, not copied into this repository. A scenario that fails, is not understood, or is skipped without being listed below fails the run.

| Suite | Version | Passed | Skipped | What is skipped, and why |
|---|---|---|---|---|
| [Appendix B](https://github.com/open-feature/spec/blob/v0.9.0/specification/appendix-b-gherkin-suites.md): `evaluation`, `evaluation_v2`, `hooks`, `metadata`, `contextMerging`, Node.js provider | 0.9.0 | 132 | 0 | None. The scenarios of `CACHED` run with the option `cache` |
| [Provider conformance](https://github.com/open-feature/spec/tree/specification/assets/provider-tck/v0.1.0/specification/assets/provider-tck), Node.js provider | 0.1.0, experimental, after 0.9.0 | 62 | 3 | `@numeric-coercion`: JavaScript has one number type, so a float flag cannot be refused as an integer |
| Appendix B, web provider | 0.9.0 | 103 | 29 | 23 rows of context merging that need a context of the client, the invocation, a transaction or a `before` hook, which a static context does not have; 4 that expect empty flag metadata, while the edge adds `revision` to every flag; 2 that expect `CACHED` for a second evaluation, while the web provider says `CACHED` only for saved values that the edge has not confirmed |
| Provider conformance, web provider | 0.1.0, experimental | 62 | 3 | `@numeric-coercion`, as above |

The suites run through the SDK and the Biatec provider. The following is about the Node.js provider; the web provider is run against [a server of its tests](../projects/provider-web/conformance/edge.mjs) that speaks OFREP, whose answers are checked against the description of the protocol. The provider in the state `FATAL` is one with a key that no header can hold. The edge in them is [a server of the test](../projects/provider-js/conformance/edge.mjs) that speaks the sync protocol, so that it can refuse, disappear and change; it is not the edge of the product. Appendix B writes the rules of its flags in CEL, and the [harness](../projects/provider-js/conformance/appendix-b/steps.mjs) has the same rules in the language of flagd. The harness also adds the flag `context-aware`, which the deprecated `evaluation.feature` asks for and `test-flags.json` does not have.

The [evaluator suite of flagd](https://github.com/open-feature/flagd-testbed) is another one, not part of the specification. It runs against the engine and the flagd services of the edge ([conformance.rs](../projects/engine/tests/conformance.rs), since 0.1.0).
