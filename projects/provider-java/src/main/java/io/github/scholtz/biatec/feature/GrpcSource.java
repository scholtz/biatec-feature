package io.github.scholtz.biatec.feature;

import com.google.protobuf.Struct;
import io.github.scholtz.biatec.feature.sync.FlagSyncServiceGrpc;
import io.github.scholtz.biatec.feature.sync.SyncFlagsRequest;
import io.github.scholtz.biatec.feature.sync.SyncFlagsResponse;
import io.grpc.ChannelCredentials;
import io.grpc.Context;
import io.grpc.Grpc;
import io.grpc.InsecureChannelCredentials;
import io.grpc.ManagedChannel;
import io.grpc.Metadata;
import io.grpc.Status;
import io.grpc.TlsChannelCredentials;
import io.grpc.stub.MetadataUtils;
import io.grpc.stub.StreamObserver;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.time.Duration;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/** The sync stream of flagd, which the edge offers to in-process providers. */
final class GrpcSource implements FlagSource {
    // The flags of a large project; the default of 4 MiB would let it fail for good.
    private static final int MAX_MESSAGE = 128 * 1024 * 1024;
    // A stream that lasted this long was working: the next failure starts again with the short pause.
    private static final Duration STABLE = Duration.ofSeconds(10);
    private static final Metadata.Key<String> AUTHORIZATION = key("authorization");
    private static final Metadata.Key<String> SELECTOR = key("flagd-selector");

    private final BiatecFeatureOptions options;
    private final long stableNanos;

    GrpcSource(BiatecFeatureOptions options) {
        this(options, STABLE);
    }

    GrpcSource(BiatecFeatureOptions options, Duration stable) {
        this.options = options;
        this.stableNanos = stable.toNanos();
    }

    private static Metadata.Key<String> key(String name) {
        return Metadata.Key.of(name, Metadata.ASCII_STRING_MARSHALLER);
    }

    private static String header(String value) {
        // gRPC would change such a value without saying so, and the edge would refuse the key.
        if (!value.chars().allMatch(c -> c >= 0x20 && c <= 0x7e)) {
            throw new IllegalArgumentException("a header cannot hold the key or the project");
        }
        return value;
    }

    @Override
    public Subscription watch(Listener listener) {
        ManagedChannel channel;
        Metadata metadata = new Metadata();
        try {
            metadata.put(AUTHORIZATION, header("Bearer " + Texts.trim(options.key())));
            if (options.project() != null) {
                metadata.put(SELECTOR, header("flagSetId=" + options.project()));
            }
            ChannelCredentials credentials = credentials();
            channel = Grpc.newChannelBuilder(options.address(), credentials)
                    .keepAliveTime(30, TimeUnit.SECONDS)
                    .maxInboundMessageSize(MAX_MESSAGE)
                    .build();
        } catch (IOException | RuntimeException e) {
            // The settings are wrong, and nothing will make them right. Not a matter of the network.
            listener.failure(Failure.fatal("the settings cannot be used: " + e.getMessage()));
            return () -> {};
        }
        Stream stream = new Stream(listener, channel, metadata);
        stream.open();
        return stream::close;
    }

    private ChannelCredentials credentials() throws IOException {
        if (!options.tls()) {
            return InsecureChannelCredentials.create();
        }
        byte[] roots = options.rootCertificates();
        if (roots == null) {
            return TlsChannelCredentials.create();
        }
        return TlsChannelCredentials.newBuilder().trustManager(new ByteArrayInputStream(roots)).build();
    }

    /** What the protocol makes of a {@code google.protobuf.Struct}, as a map. */
    static Map<String, Object> fromStruct(Struct struct) {
        Map<String, Object> map = new LinkedHashMap<>();
        struct.getFieldsMap().forEach((name, value) -> map.put(name, fromValue(value)));
        return map;
    }

    private static Object fromValue(com.google.protobuf.Value value) {
        switch (value.getKindCase()) {
            case STRUCT_VALUE:
                return fromStruct(value.getStructValue());
            case LIST_VALUE:
                List<Object> list = new ArrayList<>();
                value.getListValue().getValuesList().forEach(item -> list.add(fromValue(item)));
                return list;
            case NUMBER_VALUE:
                return value.getNumberValue();
            case STRING_VALUE:
                return value.getStringValue();
            case BOOL_VALUE:
                return value.getBoolValue();
            default:
                return null;
        }
    }

    /** One subscription: a stream at a time, opened again after each failure. */
    private final class Stream {
        private final Listener listener;
        private final ManagedChannel channel;
        private final Metadata metadata;
        private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(Threads.daemon("biatec-sync"));
        private Context.CancellableContext call;
        private long pause = options.backoff().toMillis();
        private boolean closed;

        Stream(Listener listener, ManagedChannel channel, Metadata metadata) {
            this.listener = listener;
            this.channel = channel;
            this.metadata = metadata;
        }

        synchronized void open() {
            if (closed) {
                return;
            }
            Context.CancellableContext context = Context.ROOT.withCancellation();
            call = context;
            long opened = System.nanoTime();
            context.run(() -> FlagSyncServiceGrpc.newStub(channel)
                    .withInterceptors(MetadataUtils.newAttachHeadersInterceptor(metadata))
                    .syncFlags(SyncFlagsRequest.getDefaultInstance(), new Observer(opened)));
        }

        private synchronized void failed(Failure failure, long opened) {
            if (closed) {
                return;
            }
            call.cancel(null);
            if (System.nanoTime() - opened >= stableNanos) {
                pause = options.backoff().toMillis();
            }
            listener.failure(failure);
            timer.schedule(
                    () -> {
                        // The channel has pauses of its own, which can grow to minutes.
                        channel.resetConnectBackoff();
                        open();
                    },
                    pause,
                    TimeUnit.MILLISECONDS);
            pause = Math.min(pause * 2, options.maxBackoff().toMillis());
        }

        private synchronized void received(SyncFlagsResponse message) {
            if (closed) {
                return;
            }
            listener.snapshot(new Snapshot(
                    message.getFlagConfiguration(),
                    message.hasSyncContext() ? fromStruct(message.getSyncContext()) : null));
        }

        synchronized void close() {
            closed = true;
            timer.shutdownNow();
            if (call != null) {
                call.cancel(null);
            }
            channel.shutdownNow();
        }

        private final class Observer implements StreamObserver<SyncFlagsResponse> {
            private final long opened;
            // An error is the end of the stream: one failure, one retry.
            private boolean over;

            Observer(long opened) {
                this.opened = opened;
            }

            @Override
            public void onNext(SyncFlagsResponse message) {
                if (!over) {
                    received(message);
                }
            }

            @Override
            public void onError(Throwable error) {
                Status status = Status.fromThrowable(error);
                String message = status.getDescription() != null ? status.getDescription() : status.getCode().name();
                end(refused(status.getCode()) ? Failure.refused(message) : Failure.unreachable(message));
            }

            @Override
            public void onCompleted() {
                end(Failure.unreachable("the edge closed the stream"));
            }

            private void end(Failure failure) {
                if (!over) {
                    over = true;
                    failed(failure, opened);
                }
            }
        }
    }

    /** The status codes with which the edge says that it will not serve this key or project. */
    static boolean refused(Status.Code code) {
        return code == Status.Code.UNAUTHENTICATED
                || code == Status.Code.PERMISSION_DENIED
                || code == Status.Code.NOT_FOUND
                || code == Status.Code.INVALID_ARGUMENT;
    }
}
