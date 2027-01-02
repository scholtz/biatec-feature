# The engine as a WebAssembly module

Providers that evaluate flags inside the application have to answer exactly as the edge does. No
other flagd evaluator does that in every case, so Biatec's providers run the engine of the edge
([projects/engine](../projects/engine)): the one for Rust uses the crate, the others a WebAssembly
module built from it ([projects/engine-wasm](../projects/engine-wasm)). The module imports nothing,
reads no clock and does no input or output. The host gets the flags from the edge, merges the
context and passes the time.

## Where the module is

| Path | Used by |
| --- | --- |
| `projects/engine-wasm/module/biatec_engine.wasm` | Every provider that is packaged from this repository. Its build copies this file into the package: no Rust and no Docker needed. |
| `projects/provider-go/biatec_engine.wasm` | The Go provider. A Go module is the files in Git, and `//go:embed` cannot reach outside of the module. |

Both are committed and are the same file. After a change of the engine, of its dependencies or of
the module, run `bash scripts/build-engine-wasm.sh` (needs Docker) and commit the result. The
workflow [engine-wasm.yml](../.github/workflows/engine-wasm.yml) builds the module again and fails
when a committed copy differs, or when Git holds a `.wasm` file that is not in the list of the
script. A new place that holds a copy goes into that list.

The build runs in an image that is pinned by its digest, so that the same source gives the same
bytes on Windows, Linux and macOS. The crates `biatec-engine` and `biatec-engine-wasm` have a
version of their own (1.0.0): the version of a crate changes the bytes, and a release must not. Leave
them when the versions of the release are raised; `cargo update --workspace` does so by itself.

How each language gets the engine:

| Language | How | Runtime |
| --- | --- | --- |
| Rust | The crate `biatec-engine`, no module | none |
| Go | Embeds `projects/provider-go/biatec_engine.wasm` | [wazero](https://wazero.io) |
| Java | The build copies the module into the resources of the jar | [Chicory](https://chicory.dev) |
| .NET | The project includes the module as an embedded resource | [Wasmtime](https://github.com/bytecodealliance/wasmtime-dotnet) |
| Python | The build copies the module into the package, so that wheel and sdist have it | [wasmtime](https://github.com/bytecodealliance/wasmtime-py) |
| JavaScript | The build copies the module into the package (listed in `files`) | `WebAssembly`, built in |
| Others | Copy the module into the package | any WebAssembly runtime |

The copy into a package is a step of that package's build. It is not committed, except for Go. The
runtimes are suggestions. [provider-js](../projects/provider-js) today evaluates with
`@openfeature/flagd-core` and does not use the module.

## ABI, version 1

The module exports its `memory` and these functions. Pointers and lengths are unsigned 32 bit.
Texts are UTF-8.

| Export | Meaning |
| --- | --- |
| `biatec_abi_version() -> u32` | `1`. Check it after instantiating. |
| `biatec_alloc(len: u32) -> u32` | Memory for an input. `0` means refused: `len` is 0 or above 4 MiB, or there is no memory. Do not write there; report an error. |
| `biatec_free(ptr: u32, len: u32)` | Frees it, with the same length. |
| `biatec_load(ptr: u32, len: u32) -> u64` | Takes a flag definition document. |
| `biatec_evaluate(ptr: u32, len: u32) -> u64` | Takes a request for one flag. |

`biatec_load` and `biatec_evaluate` return the place of a JSON answer: the address in the upper
32 bits, the length in the lower. A call is: `biatec_alloc`, write the input, call, `biatec_free`
the input, read the answer. For an empty input do not allocate: call with `(0, 0)`. A `len` above
the limit is read as empty. The `u64` is unsigned: where the host has signed numbers only, such as
`BigInt` in JavaScript or `long` in Java, convert it (`BigInt.asUintN(64, x)`, `x >>> 32`). The answer belongs to the module and is valid until the next
`biatec_load` or `biatec_evaluate`. After `biatec_alloc` and after a call the memory may have
grown, so take the view of the memory again.

### Load

The input is the flagd document as it came from the edge, not wrapped in anything. The answer:

```json
{ "changed": ["a", "b"], "invalid": { "b": "why" }, "metadata": { "flagSetId": "shop" } }
```

- `changed`: the flags that are new, gone, or different than before, also through an evaluator they
  use or through the metadata of the document. Sorted. For `PROVIDER_CONFIGURATION_CHANGED`.
- `invalid`: flags that cannot be used. They answer `PARSE_ERROR`, the others work.
- `metadata`: of the document.

When the document cannot be used at all, the flags before stay and the answer is
`{ "error": { "code": "PARSE_ERROR", "message": "..." } }`.

### Evaluate

```json
{ "flag": "checkout", "type": "boolean", "context": { "targetingKey": "u1" }, "now": 1767225600 }
```

- `now`: unix time in seconds, which rules read as `$flagd.timestamp`. Required, and an integer:
  written without a point or an exponent.
- `context`: an object; `null` or absent is an empty one. Whole numbers in it are integers however
  they are written (`1.0` is `1`), as on the edge for flagd providers.
- `type`: `boolean`, `string`, `integer` (a whole number that fits in 64 bit), `float` or `number`
  (any number), `object` (an object, not a list, as on the edge for flagd providers) or `any`, the
  default.

The answer has `reason` and `flagMetadata`, and `value` and `variant` when there are any:

```json
{ "value": true, "variant": "on", "reason": "SPLIT", "flagMetadata": { "flagSetId": "shop" } }
```

Without `value` the application uses its own default (reason `DISABLED` or `DEFAULT`). A variant
can have the value `null`: then `value` is there and is `null`, which is not the same as absent.
Only the type `any` accepts it. Reasons are
`STATIC`, `DEFAULT`, `TARGETING_MATCH`, `SPLIT`, `DISABLED` and `ERROR`. An error has `errorCode`
(`PROVIDER_NOT_READY`, `FLAG_NOT_FOUND`, `PARSE_ERROR`, `TYPE_MISMATCH`, `INVALID_CONTEXT`,
`GENERAL`) and `errorMessage`.

`flagMetadata` keeps `biatecExposure` and `biatecMeasurement`, which answers of the edge do not
have: a provider needs them to report exposures for experiments. In Rust, the same is
`FlagSet::load_with(json, LoadOptions { keep_provider_markers: true, .. })`.

## What the host does

1. Merge the context: the `sync_context` of the edge wins over what the application passes, as in
   flagd.
2. Write dates as ISO 8601 text, which is what date conditions compare. JSON has no `NaN` and no
   infinity: write `null`.
3. Pass `now`.
4. Use one instance from one thread at a time. For parallel evaluation use several instances.
5. **Create a new instance after a trap**, and load the last document that loaded without an
   `error`, not the one that may have caused the trap. After a trap every later `biatec_load` and
   `biatec_evaluate` of that instance traps too. The limits below are there so that flags cannot
   cause a trap, but a host with little memory, or a very large context, still can.
6. Cap the linear memory of the instance in the runtime (for example 1.5 GiB), so that an instance
   cannot take all the memory of the application. An instance that reaches the cap traps. Inputs
   within the limits below stay under 1.5 GiB.

## Limits

| Limit | Value |
| --- | --- |
| Input of one call | 4 MiB |
| Flag definition document | 2 MiB, 5000 flags |
| Rules after each reference was replaced by its target (estimated memory) | 200 MiB, lower than the 1 GiB of the edge, so that an instance stays below 1 GiB while it holds the old flags and loads new ones |
| Copies of the metadata of the document, one per flag | 64 MiB |
| Depth of a rule | 64, where each object and each list is a level |
| Steps of one evaluation | 500 000 (`GENERAL` above) |
| Names and texts in the message of an invalid flag | cut after 200 bytes, so that `invalid` stays small: at most 5000 messages, with keys from a document of at most 2 MiB |

Flags beyond the memory limits are in `invalid`. The memory of an instance does not shrink.
Edge and control plane limit a hosted project to 1 MiB of rules, far below all of this.

## Vectors every host runs

[projects/engine-wasm/tests/vectors.json](../projects/engine-wasm/tests/vectors.json) is the
contract. Every host runs all of it with its own code:

- `abi` is the version of the ABI.
- Each entry of `suites` starts with a new instance and runs its `steps` in order.
- A step is `{"load": <document>}` or `{"loadText": "<input>"}` for `biatec_load`, or
  `{"evaluate": <request>}` or `{"evaluateText": "<input>"}` for `biatec_evaluate`, each with
  `expect`. Send the text of `loadText` and `evaluateText` byte for byte: parsing it and writing it
  again would turn `1.0` into `1`, which is what these steps test. A step of another kind is a
  failure, not something to skip.
- Compare the whole answer with `expect`, as JSON with numbers by their value (`3.0` is `3`), after removing `errorMessage`, replacing
  `invalid` by its sorted keys, and replacing an `error` object by `{"error": "<code>"}`.

The file is written by `node scripts/generate-wasm-vectors.mjs`, from the vectors of the engine for
reasons and bucketing and from cases in the script. [tests/wasm.mjs](../projects/engine-wasm/tests/wasm.mjs)
is the reference host, in JavaScript.

## Where evaluators differ

These follow the engine of the edge, and are in the vectors:

- **An attribute name with a dot.** `{"var": "a.b"}` reads the attribute named `a.b` when the
  context has one, else `b` inside `a`. Other flagd evaluators only look inside `a`. Neither flagd
  nor JsonLogic says what a literal name with a dot means.
- **A whole number of 9e15 or more in the context**, for example a 64-bit ID. The module keeps it
  exact. The edge receives it from flagd providers as a floating point number, which can round it,
  so a `fractional` that buckets by it can put the unit into another group than here.
- **A `null` weight in `fractional`** counts as 1, as in the Go evaluator of flagd. Some flagd
  providers answer with the default variant instead. The specification says that weights are
  integers and that the default applies when none is given, and nothing about `null`.
