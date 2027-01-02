// What the suites share: an edge that serves flags over the real sync protocol, so that the
// provider is tested through its own transport, and the files of the specification.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import * as grpc from '@grpc/grpc-js';
import * as loader from '@grpc/proto-loader';
import { BiatecFeatureProvider } from '../dist/index.js';

const here = dirname(fileURLToPath(import.meta.url));

/** A file of the specification, which `node scripts/fetch-conformance.mjs` downloads. */
export const specFile = (path) => {
  try {
    return readFileSync(join(here, '../../../.conformance/openfeature/assets', path), 'utf8');
  } catch (error) {
    throw new Error(`the specification is missing, run: node scripts/fetch-conformance.mjs (${error.message})`);
  }
};

const proto = loader.loadSync(join(here, '../proto/sync.proto'), { defaults: true, oneofs: true });
const { FlagSyncService } = grpc.loadPackageDefinition(proto).flagd.sync.v1;

export class Edge {
  streams = new Set();
  /** @param flags flags in the format of flagd; without them the edge never sends any */
  constructor(flags, { refuse = false } = {}) {
    this.flags = flags;
    this.refuse = refuse;
  }

  async start(port = 0) {
    this.server = new grpc.Server();
    this.server.addService(FlagSyncService.service, {
      syncFlags: (call) => {
        if (this.refuse) return void call.emit('error', { code: grpc.status.UNAUTHENTICATED, details: 'the key is not valid' });
        this.streams.add(call);
        call.on('cancelled', () => this.streams.delete(call));
        this.send(call);
      },
    });
    this.port = await new Promise((resolve, reject) => this.server.bindAsync(
      `127.0.0.1:${port}`, grpc.ServerCredentials.createInsecure(), (error, bound) => (error ? reject(error) : resolve(bound))));
    return this;
  }

  send(call) {
    if (this.flags) call.write({ flagConfiguration: JSON.stringify({ flags: this.flags }) });
  }

  change(flags) {
    this.flags = flags;
    for (const call of this.streams) this.send(call);
  }

  stop() {
    this.server?.forceShutdown();
    this.server = undefined;
    this.streams.clear();
  }

  restart() {
    return this.start(this.port);
  }

  get address() {
    return `127.0.0.1:${this.port}`;
  }

  provider(Provider = BiatecFeatureProvider, options = {}) {
    return new Provider({ address: this.address, key: 'server-key', backoff: 50, maxBackoff: 200, ...options });
  }
}

export async function until(check, ms = 5000) {
  for (const end = Date.now() + ms; Date.now() < end;) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error(`nothing happened within ${ms} ms`);
}
