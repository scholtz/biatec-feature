package io.github.scholtz.biatec.feature;

import com.google.protobuf.Struct;
import io.github.scholtz.biatec.feature.sync.FlagSyncServiceGrpc;
import io.github.scholtz.biatec.feature.sync.SyncFlagsRequest;
import io.github.scholtz.biatec.feature.sync.SyncFlagsResponse;
import io.grpc.Metadata;
import io.grpc.Server;
import io.grpc.ServerCall;
import io.grpc.ServerCallHandler;
import io.grpc.ServerInterceptor;
import io.grpc.Status;
import io.grpc.netty.shaded.io.grpc.netty.NettyServerBuilder;
import io.grpc.stub.ServerCallStreamObserver;
import io.grpc.stub.StreamObserver;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.time.Duration;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;

/** An edge that serves flags over the real sync protocol. */
public final class Edge implements AutoCloseable {
    public volatile String flags;
    public volatile Struct context;
    public volatile Status refuse;
    public volatile boolean complete;
    final List<Metadata> calls = new CopyOnWriteArrayList<>();
    final Set<StreamObserver<SyncFlagsResponse>> streams = ConcurrentHashMap.newKeySet();
    private Server server;
    private int port;

    public Edge(String flags) {
        this.flags = flags;
        start();
    }

    public void start() {
        try {
            server = NettyServerBuilder.forAddress(new InetSocketAddress("127.0.0.1", port))
                    .addService(new Service())
                    .intercept(new ServerInterceptor() {
                        @Override
                        public <Q, A> ServerCall.Listener<Q> interceptCall(
                                ServerCall<Q, A> call, Metadata headers, ServerCallHandler<Q, A> next) {
                            calls.add(headers);
                            return next.startCall(call, headers);
                        }
                    })
                    .build()
                    .start();
            port = server.getPort();
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
    }

    private final class Service extends FlagSyncServiceGrpc.FlagSyncServiceImplBase {
        @Override
        public void syncFlags(SyncFlagsRequest request, StreamObserver<SyncFlagsResponse> response) {
            if (refuse != null) {
                response.onError(refuse.asRuntimeException());
                return;
            }
            if (complete) {
                response.onCompleted();
                return;
            }
            streams.add(response);
            ((ServerCallStreamObserver<SyncFlagsResponse>) response).setOnCancelHandler(() -> streams.remove(response));
            send(response);
        }
    }

    private void send(StreamObserver<SyncFlagsResponse> stream) {
        if (flags == null) {
            return;
        }
        SyncFlagsResponse.Builder message = SyncFlagsResponse.newBuilder().setFlagConfiguration(flags);
        if (context != null) {
            message.setSyncContext(context);
        }
        synchronized (stream) {
            stream.onNext(message.build());
        }
    }

    public void change(String changed) {
        flags = changed;
        streams.forEach(this::send);
    }

    public String address() {
        return "127.0.0.1:" + port;
    }

    public BiatecFeatureOptions.Builder options() {
        return BiatecFeatureOptions.builder(address(), "server-key")
                // A busy build machine can take long over the first connection.
                .connectTimeout(Duration.ofSeconds(20))
                .backoff(Duration.ofMillis(50), Duration.ofMillis(200));
    }

    public void stop() {
        if (server != null) {
            server.shutdownNow();
            try {
                server.awaitTermination(5, TimeUnit.SECONDS);
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
            server = null;
            streams.clear();
        }
    }

    @Override
    public void close() {
        stop();
    }
}
