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
  /** `true` for the certificates of the system, or the certificates that the edge uses. */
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
    const credentials = options.tls
      ? grpc.credentials.createSsl(typeof options.tls === 'object' ? options.tls.rootCerts : undefined)
      : grpc.credentials.createInsecure();
    const client = new FlagSyncService(options.address, credentials, { 'grpc.keepalive_time_ms': 30_000 });
    const metadata = new grpc.Metadata();
    metadata.set('authorization', `Bearer ${options.key}`);
    if (options.project) metadata.set('flagd-selector', `flagSetId=${options.project}`);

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
      const current = client.syncFlags({ providerId: '' }, metadata) as grpc.ClientReadableStream<unknown>;
      stream = current;
      // An error is followed by the end of the stream: one failure, one retry.
      let over = false;
      const fail = (failure: Failure) => {
        if (over || signal.aborted) return;
        over = true;
        listener.failure(failure);
        retry();
      };
      current.on('data', (message: { flagConfiguration: string; syncContext?: unknown }) => {
        if (over) return;
        pause = options.backoff ?? 500;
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
