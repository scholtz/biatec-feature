# Comparison

Runs the same OpenFeature checks against Biatec Feature and seven other products that you can run yourself. The website shows the results from [comparison.json](../website/src/comparison.json).

```sh
docker compose -f ../../compose.yaml build control-plane-1 edge-1 admin-ui
(cd ../.. && node scripts/fetch-conformance.mjs)
(cd ../events-js && npm ci) && (cd ../provider-js && npm ci) && (cd ../e2e && npm ci && npm run up)
npm ci && npm start               # everything, about 45 minutes
npm start -- flagd flipt          # only some products
RAW=1 node product.mjs flagd      # shows every OFREP answer
KEEP=1 node product.mjs unleash   # leaves the containers for a look inside
```

The workflow *Comparison* does the same on GitHub when you start it. It is not part of the normal builds, because it depends on images and packages of others.

## Rules

- Each adapter in `products/` creates the flags that are listed in `checks.mjs` in the way its product is made for, through its API or file, without the GUI.
- The checks only use the OpenFeature SDK for Node.js and the provider that the product documents. Where a provider can evaluate inside the application or receive changes, this is turned on. Refresh intervals are the ones of the provider.
- The page names every extra library, such as our own `@biatec/feature-events` for tracking.
- `differs` is an observation with the value that was seen. It is not a verdict: the standard leaves some of these points open. `unsupported` needs a link to the documentation, or to the code of the tested version.
- If the setup of a product fails, the program fails. It never writes a failed setup as a result.
- “Starts during an outage” runs in a new process, because some libraries keep flags in memory. The same process has to work once while the servers still run.
- Before you publish a new `differs`, look at the raw answer and at the code of the provider.

## What we saw behind the results

- **Unleash**: the Node.js SDK saves the flags to disk and reads them at the start. The OpenFeature provider 1.0.1 refuses to use them until the server has answered once. The library can also receive changes as a stream, but the open source server 8.4.0 has no address for it (`/api/client/streaming` answers 404), so the library asks every 15 seconds. The adapter stops when a newer server has one.
- **GrowthBook**: a self-hosted installation sends changes to running applications only through the GrowthBook Proxy, so the test includes it. Node.js has no `EventSource`, so the adapter adds the one that the library asks for, to the CommonJS copy of the library that the provider loads.
- **Unleash and Flagsmith**: a true/false flag is the switch itself. Switched off it is `false`, whatever the default in the code is.
- **FeatBit**: a disabled flag serves a variation that is configured on the server, by design.
- **Flipt**: the OpenFeature provider for Node.js asks the server for every flag. Flipt also has clients that evaluate in the application; they are not part of this test.
- **Flagsmith**: a flag without a type is both a switch and a text. A boolean evaluation returns the switch, which is the default of the provider.
- **flagd, Flipt and GO Feature Flag**: all three send the reason `DEFAULT` over OFREP. The published description of OFREP does not list this reason, although the OpenFeature specification knows it.
- **flagd**: the in-process provider says `TARGETING_MATCH` for a percentage split. Biatec Feature says `SPLIT` over OFREP, and its own provider for Node.js (which the test uses) says it too. The tracking, copy and exposure of that provider need no second package.
