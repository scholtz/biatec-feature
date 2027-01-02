package io.github.scholtz.biatec.feature;

import static io.github.scholtz.biatec.feature.Fakes.FLAGS;
import static io.github.scholtz.biatec.feature.Fakes.pause;
import static io.github.scholtz.biatec.feature.Fakes.until;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.google.protobuf.ListValue;
import com.google.protobuf.NullValue;
import com.google.protobuf.Struct;
import com.google.protobuf.Value;
import io.grpc.Metadata;
import io.grpc.Status;
import java.time.Duration;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import org.junit.jupiter.api.Test;

class GrpcSourceTest {
    private static final class Seen implements FlagSource.Listener {
        final List<Snapshot> snapshots = new CopyOnWriteArrayList<>();
        final List<FlagSource.Failure> failures = new CopyOnWriteArrayList<>();

        @Override
        public void snapshot(Snapshot snapshot) {
            snapshots.add(snapshot);
        }

        @Override
        public void failure(FlagSource.Failure failure) {
            failures.add(failure);
        }
    }

    private static String header(Metadata headers, String name) {
        return headers.get(Metadata.Key.of(name, Metadata.ASCII_STRING_MARSHALLER));
    }

    private static Value text(String value) {
        return Value.newBuilder().setStringValue(value).build();
    }

    @Test
    void sendsTheKeyAndTheProjectAndReceivesFlagsAndContext() {
        Value none = Value.newBuilder().setNullValue(NullValue.NULL_VALUE).build();
        Value number = Value.newBuilder().setNumberValue(2).build();
        try (Edge edge = new Edge(FLAGS)) {
            edge.context = Struct.newBuilder()
                    .putFields("region", text("eu"))
                    .putFields("n", number)
                    .putFields("b", Value.newBuilder().setBoolValue(true).build())
                    .putFields("none", none)
                    .putFields("unset", Value.getDefaultInstance())
                    .putFields("list", Value.newBuilder()
                            .setListValue(ListValue.newBuilder().addValues(number)).build())
                    .putFields("map", Value.newBuilder()
                            .setStructValue(Struct.newBuilder().putFields("a", text("b"))).build())
                    .build();
            Seen seen = new Seen();
            try (FlagSource.Subscription subscription =
                    new GrpcSource(BiatecFeatureOptions.builder(edge.address(), " server-key\n").project("shop").build()).watch(seen)) {
                until(() -> seen.snapshots.size() == 1);
                Map<String, Object> context = new LinkedHashMap<>();
                context.put("region", "eu");
                context.put("n", 2.0);
                context.put("b", true);
                context.put("none", null);
                context.put("unset", null);
                context.put("list", Arrays.asList(2.0));
                context.put("map", Map.of("a", "b"));
                assertEquals(new Snapshot(FLAGS, context), seen.snapshots.get(0));
                assertEquals("Bearer server-key", header(edge.calls.get(0), "authorization"));
                assertEquals("flagSetId=shop", header(edge.calls.get(0), "flagd-selector"));
            }
        }
    }

    @Test
    void noSelectorAndNoContextWithoutThem() {
        try (Edge edge = new Edge(FLAGS)) {
            Seen seen = new Seen();
            FlagSource.Subscription subscription = new GrpcSource(edge.options().build()).watch(seen);
            until(() -> seen.snapshots.size() == 1);
            assertNull(header(edge.calls.get(0), "flagd-selector"));
            assertNull(seen.snapshots.get(0).context());
            subscription.close();
            pause(100);
            edge.stop();
            assertTrue(seen.failures.isEmpty());
        }
    }

    @Test
    void aRefusalIsToldApartAndBothAreTriedAgain() {
        try (Edge edge = new Edge(FLAGS)) {
            for (Status status : List.of(Status.UNAUTHENTICATED, Status.PERMISSION_DENIED, Status.NOT_FOUND,
                    Status.INVALID_ARGUMENT)) {
                assertTrue(GrpcSource.refused(status.getCode()));
            }
            assertTrue(!GrpcSource.refused(Status.Code.UNAVAILABLE) && !GrpcSource.refused(Status.Code.RESOURCE_EXHAUSTED));
            edge.refuse = Status.UNAUTHENTICATED.withDescription("the key is not valid");
            Seen seen = new Seen();
            try (FlagSource.Subscription subscription = new GrpcSource(edge.options().build()).watch(seen)) {
                until(() -> seen.failures.size() >= 3);
                assertTrue(seen.failures.get(0).isRefused());
                assertTrue(!seen.failures.get(0).isFatal());
                assertEquals("the key is not valid", seen.failures.get(0).message());
                edge.refuse = Status.RESOURCE_EXHAUSTED;
                until(() -> seen.failures.stream().anyMatch(f -> !f.isRefused()));
                edge.refuse = null;
                edge.complete = true;
                until(() -> seen.failures.stream().anyMatch(f -> f.message().contains("closed the stream")));
                edge.complete = false;
                until(() -> !seen.snapshots.isEmpty());
            }
        }
    }

    @Test
    void anAddressWhereNobodyListensAndAStreamThatWasStable() {
        Edge edge = new Edge(FLAGS);
        Seen seen = new Seen();
        try (FlagSource.Subscription subscription =
                new GrpcSource(edge.options().build(), Duration.ZERO).watch(seen)) {
            until(() -> seen.snapshots.size() == 1);
            edge.stop();
            until(() -> seen.failures.size() >= 3);
            assertTrue(seen.failures.stream().noneMatch(FlagSource.Failure::isRefused));
            edge.start();
            until(() -> seen.snapshots.size() >= 2);
        } finally {
            edge.stop();
        }
    }

    @Test
    void settingsThatCannotBeUsedAreFatal() {
        for (BiatecFeatureOptions options : List.of(
                BiatecFeatureOptions.builder("localhost:1", "a\nkey").build(),
                BiatecFeatureOptions.builder("localhost:1", "k").project("ž").build(),
                BiatecFeatureOptions.builder("localhost:1", "k").tls("not a certificate".getBytes()).build())) {
            Seen seen = new Seen();
            new GrpcSource(options).watch(seen).close();
            assertTrue(seen.failures.get(0).isFatal(), seen.failures.get(0).message());
        }
    }

    @Test
    void tlsAgainstAServerWithoutItIsUnreachable() {
        try (Edge edge = new Edge(FLAGS)) {
            Seen seen = new Seen();
            try (FlagSource.Subscription subscription = new GrpcSource(edge.options().tls(true).build()).watch(seen)) {
                until(() -> !seen.failures.isEmpty());
                assertTrue(!seen.failures.get(0).isRefused());
            }
        }
    }
}
