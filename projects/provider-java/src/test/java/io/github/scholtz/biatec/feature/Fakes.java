package io.github.scholtz.biatec.feature;

import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.EventDetails;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ProviderEvent;
import dev.openfeature.sdk.ProviderState;
import java.time.Clock;
import java.time.Duration;
import java.time.Instant;
import java.time.ZoneId;
import java.time.ZoneOffset;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;

final class Fakes {
    private Fakes() {}

    static String flag(String variants, String defaultVariant, String targeting) {
        return "{\"state\":\"ENABLED\",\"variants\":" + variants + ",\"defaultVariant\":\"" + defaultVariant + "\""
                + (targeting == null ? "" : ",\"targeting\":" + targeting) + "}";
    }

    static final String FLAGS = "{\"flags\":{"
            + "\"text\":" + flag("{\"a\":\"hello\",\"b\":\"bye\"}", "a", null) + ","
            + "\"on\":" + flag("{\"on\":true,\"off\":false}", "on", null) + ","
            + "\"count\":" + flag("{\"a\":7}", "a", null) + ","
            + "\"big\":" + flag("{\"a\":9007199254740993}", "a", null) + ","
            + "\"ratio\":" + flag("{\"a\":2.5}", "a", null) + ","
            + "\"shape\":" + flag("{\"a\":{\"n\":1,\"l\":[1.5,\"x\",null,true,9007199254740993]}}", "a", null) + ","
            + "\"region\":" + flag("{\"a\":\"a\",\"b\":\"b\"}", "a",
                    "{\"if\":[{\"==\":[{\"var\":\"region\"},\"eu\"]},\"b\",\"a\"]}")
            + "}}";

    static void until(BooleanSupplier check) {
        long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(10);
        while (!check.getAsBoolean()) {
            if (System.nanoTime() > end) {
                throw new AssertionError("nothing happened within 10 s");
            }
            pause(5);
        }
    }

    static void pause(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException e) {
            throw new IllegalStateException(e);
        }
    }

    static final class Source implements FlagSource {
        volatile Listener listener;
        volatile int watches;
        volatile int closed;
        RuntimeException fail;

        @Override
        public Subscription watch(Listener listener) {
            if (fail != null) {
                throw fail;
            }
            watches++;
            this.listener = listener;
            return () -> closed++;
        }

        void snapshot(String flags) {
            snapshot(flags, null);
        }

        void snapshot(String flags, Map<String, Object> context) {
            until(() -> listener != null);
            listener.snapshot(new Snapshot(flags, context));
        }

        void failure(Failure failure) {
            until(() -> listener != null);
            listener.failure(failure);
        }

        void unreachable() {
            failure(Failure.unreachable("away"));
        }

        void refused() {
            failure(Failure.refused("no"));
        }
    }

    static final class Store implements CopyStore {
        volatile Saved saved;
        final List<Snapshot> writes = new CopyOnWriteArrayList<>();
        volatile int reads;
        volatile int clears;
        volatile Exception failWrite;
        volatile RuntimeException failRead;
        volatile long readDelay;
        volatile CompletableFuture<Void> hold;

        @Override
        public Saved read() {
            reads++;
            pause(readDelay);
            if (failRead != null) {
                throw failRead;
            }
            return saved;
        }

        @Override
        public void write(Snapshot snapshot) throws Exception {
            if (hold != null) {
                hold.get();
            }
            if (failWrite != null) {
                Exception error = failWrite;
                failWrite = null;
                throw error;
            }
            writes.add(snapshot);
        }

        @Override
        public void clear() {
            clears++;
            saved = null;
        }
    }

    static final class Collector implements EventCollector {
        final List<String> tracked = new CopyOnWriteArrayList<>();
        final List<String> exposures = new CopyOnWriteArrayList<>();
        volatile int closed;
        volatile long closeDelay;

        @Override
        public void exposure(HookContext<Object> context, FlagEvaluationDetails<Object> details) {
            exposures.add(details.getFlagKey() + "=" + details.getVariant() + " " + details.getReason());
        }

        @Override
        public void track(String name, EvaluationContext context, double value, Map<String, Object> fields) {
            tracked.add(name + " " + context.getTargetingKey() + " " + value + " " + fields.keySet());
        }

        @Override
        public void close() {
            closed++;
            pause(closeDelay);
        }
    }

    static final class MutableClock extends Clock {
        volatile long millis = 1_798_900_000_000L;

        @Override
        public ZoneId getZone() {
            return ZoneOffset.UTC;
        }

        @Override
        public Clock withZone(ZoneId zone) {
            return this;
        }

        @Override
        public Instant instant() {
            return Instant.ofEpochMilli(millis);
        }
    }

    static BiatecFeatureOptions.Builder options() {
        return BiatecFeatureOptions.builder("edge:8013", "server-key").connectTimeout(Duration.ofMillis(100));
    }

    /** A provider registered with an API of its own, without waiting. */
    static final class App implements AutoCloseable {
        final OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        final Client client = api.getClient();
        final List<ProviderEvent> events = new CopyOnWriteArrayList<>();
        final List<EventDetails> details = new CopyOnWriteArrayList<>();
        final BiatecFeatureProvider provider;

        App(BiatecFeatureProvider provider) {
            this.provider = provider;
            for (ProviderEvent event : ProviderEvent.values()) {
                api.on(event, detail -> {
                    events.add(event);
                    details.add(detail);
                });
            }
        }

        CompletableFuture<Void> start() {
            CompletableFuture<Void> started = new CompletableFuture<>();
            new Thread(() -> {
                try {
                    api.setProviderAndWait(provider);
                    started.complete(null);
                } catch (Throwable e) {
                    started.completeExceptionally(e);
                }
            }).start();
            return started;
        }

        int count(ProviderEvent event) {
            return (int) events.stream().filter(event::equals).count();
        }

        void state(ProviderState state) {
            try {
                until(() -> client.getProviderState() == state);
            } catch (AssertionError e) {
                throw new AssertionError("the state is " + client.getProviderState() + ", not " + state);
            }
        }

        @Override
        public void close() {
            api.shutdown();
        }
    }

    static List<String> list(String... items) {
        return new ArrayList<>(List.of(items));
    }
}
