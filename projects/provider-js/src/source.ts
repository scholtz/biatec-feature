import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import * as grpc from '@grpc/grpc-js';
import * as loader from '@grpc/proto-loader';

/** All flags of a project, in the format of flagd, and what the edge adds to every evaluation. */
export interface Snapshot {
  flags: string;
  context?: Record<string, unknown>;
}

export interface Failure {
  /**
   * The edge answered and said no: the key is not valid, or the project is not known.
   * Otherwise it could not be reached, and a saved copy may be used.
   */
  refused: boolean;
  /** Nothing will ever make it work, such as settings that cannot be used. The provider is then `FATAL`. */
  fatal?: boolean;
  message: string;
}

export interface SourceListener {
  snapshot(snapshot: Snapshot): void;
  failure(failure: Failure): void;
}

/** Where the flags come from. The provider takes this, so a test can pass its own. */
export interface FlagSource {
  /** Delivers snapshots and failures until `signal` is aborted. Does not throw. */
  watch(listener: SourceListener, signal: AbortSignal): void;
}

export interface GrpcSourceOptions {
  /** `host:port` of the flagd port of the edge. */
  address: string;
  key: string;
  /** Name of the project. Not needed when the key belongs to one. */
  project?: string;
  /**
   * `true` trusts the certificate authorities that Node.js trusts: its own list, with `NODE_EXTRA_CA_CERTS`,
   * and that of the operating system only with `--use-system-ca`. Or the certificates that the edge uses.
   */
  tls?: boolean | { rootCerts?: Buffer };
  /** Pause before the first retry, in milliseconds. Doubles up to `maxBackoff`. */
  backoff?: number;
  maxBackoff?: number;
}

// The status codes with which the edge says that it will not serve this key or project.
const REFUSED = new Set<number>([
  grpc.status.INVALID_ARGUMENT,
  grpc.status.NOT_FOUND,
  grpc.status.PERMISSION_DENIED,
  grpc.status.UNAUTHENTICATED,
]);

// The flags of a large project; the default of 4 MiB would let it fail for good.
const MAX_MESSAGE = 128 * 1024 * 1024;
// A stream that lasted this long was working: the next failure starts again with the short pause.
const STABLE = 10_000;

const definition = loader.loadSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'proto', 'sync.proto'), {
  keepCase: false,
  defaults: true,
  oneofs: true,
});
const { FlagSyncService } = (grpc.loadPackageDefinition(definition).flagd as any).sync.v1 as { FlagSyncService: grpc.ServiceClientConstructor };

interface ProtoValue { kind?: string; [field: string]: any }
interface ProtoStruct { fields: Record<string, ProtoValue> }

/** What the loader makes of a `google.protobuf.Struct`, as an object. */
function fromStruct(struct: ProtoStruct): Record<string, unknown> {
  return Object.fromEntries(Object.entries(struct.fields).map(([name, value]) => [name, fromValue(value)]));
}

function fromValue(value: ProtoValue): unknown {
  switch (value.kind) {
    case 'structValue': return fromStruct(value.structValue);
    case 'listValue': return value.listValue.values.map(fromValue);
    case 'nullValue': case undefined: return null;
    default: return value[value.kind];
  }
}

/** The sync stream of flagd, which the edge offers to in-process providers. */
export class GrpcSource implements FlagSource {
  constructor(private readonly options: GrpcSourceOptions) {}

  watch(listener: SourceListener, signal: AbortSignal): void {
    const { options } = this;
    let client: grpc.Client;
    const metadata = new grpc.Metadata();
    try {
      const credentials = options.tls
        ? grpc.credentials.createSsl(typeof options.tls === 'object' ? options.tls.rootCerts : undefined)
        : grpc.credentials.createInsecure();
      client = new FlagSyncService(options.address, credentials, { 'grpc.keepalive_time_ms': 30_000, 'grpc.max_receive_message_length': MAX_MESSAGE });
      // A key from a file often ends with a line break, which a header cannot hold.
      metadata.set('authorization', `Bearer ${options.key.trim()}`);
      if (options.project) metadata.set('flagd-selector', `flagSetId=${options.project}`);
    } catch (error) {
      // The settings are wrong, and nothing will make them right. Not a matter of the network.
      listener.failure({ refused: true, fatal: true, message: `the settings cannot be used: ${(error as Error).message}` });
      return;
    }

    let stream: grpc.ClientReadableStream<unknown> | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let pause = options.backoff ?? 500;
    const stop = () => {
      clearTimeout(timer);
      stream?.cancel();
      client.close();
    };
    const retry = () => {
      if (signal.aborted) return;
      timer = setTimeout(open, pause);
      pause = Math.min(pause * 2, options.maxBackoff ?? 30_000);
    };
    const open = () => {
      if (signal.aborted) return;
      const current = (client as unknown as { syncFlags(request: object, metadata: grpc.Metadata): grpc.ClientReadableStream<unknown> }).syncFlags({ providerId: '' }, metadata);
      stream = current;
      const opened = Date.now();
      // An error is followed by the end of the stream: one failure, one retry.
      let over = false;
      const fail = (failure: Failure) => {
        if (over || signal.aborted) return;
        over = true;
        if (Date.now() - opened >= STABLE) pause = options.backoff ?? 500;
        listener.failure(failure);
        retry();
      };
      current.on('data', (message: { flagConfiguration: string; syncContext?: unknown }) => {
        if (over) return;
        const context = message.syncContext ? fromStruct(message.syncContext as ProtoStruct) : undefined;
        listener.snapshot({ flags: message.flagConfiguration, context });
      });
      current.on('error', (error: grpc.ServiceError) => fail({ refused: REFUSED.has(error.code), message: error.details || error.message }));
      current.on('end', () => fail({ refused: false, message: 'the edge closed the stream' }));
    };
    signal.addEventListener('abort', stop, { once: true });
    open();
  }
}
