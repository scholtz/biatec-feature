package io.github.scholtz.biatec.feature;

import static io.github.scholtz.biatec.feature.Fakes.FLAGS;
import static io.github.scholtz.biatec.feature.Fakes.flag;
import static io.github.scholtz.biatec.feature.Fakes.options;
import static io.github.scholtz.biatec.feature.Fakes.pause;
import static io.github.scholtz.biatec.feature.Fakes.until;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.ErrorCode;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.EvaluationEvent;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.Hook;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.ImmutableStructure;
import dev.openfeature.sdk.ImmutableTrackingEventDetails;
import dev.openfeature.sdk.MutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ProviderEvent;
import dev.openfeature.sdk.ProviderState;
import dev.openfeature.sdk.Value;
import dev.openfeature.sdk.exceptions.FatalError;
import dev.openfeature.sdk.exceptions.GeneralError;
import dev.openfeature.sdk.multiprovider.MultiProvider;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

class ProviderTest {
    private final Fakes.Source source = new Fakes.Source();
    private final Fakes.Store store = new Fakes.Store();
    private final Fakes.MutableClock clock = new Fakes.MutableClock();
    private final Fakes.Collector collector = new Fakes.Collector();
    private Fakes.App app;

    @AfterEach
    void close() {
        if (app != null) {
            app.close();
        }
    }

    private BiatecFeatureProvider make(BiatecFeatureOptions.Builder options) {
        return new BiatecFeatureProvider(options.build(),
                new BiatecFeatureProvider.Parts().source(source).store(store).clock(clock));
    }

    private Fakes.App app(BiatecFeatureProvider provider) {
        app = new Fakes.App(provider);
        return app;
    }

    /** A provider that is ready with the flags. */
    private Client ready(BiatecFeatureOptions.Builder options, String flags) {
        app(make(options));
        CompletableFuture<Void> started = app.start();
        source.snapshot(flags);
        started.join();
        return app.client;
    }

    private Client ready() {
        return ready(options(), FLAGS);
    }

    private static EvaluationContext context(Map<String, Value> values) {
        return new ImmutableContext("user-1", values);
    }

    @Test
    void startsWithTheFlagsOfTheEdgeAndKeepsACopy() {
        Client client = ready();
        assertEquals(ProviderState.READY, client.getProviderState());
        assertEquals("hello", client.getStringValue("text", "code"));
        assertTrue(client.getBooleanValue("on", false));
        assertTrue(client.getBooleanValue("missing", true));
        until(() -> store.writes.size() == 1);
        assertEquals(new Snapshot(FLAGS, null), store.writes.get(0));
    }

    @Test
    void typedValues() {
        Client client = ready();
        assertEquals(7, client.getIntegerValue("count", 1));
        assertEquals(7.0, client.getDoubleValue("count", 1.5));
        assertEquals(9007199254740993L, client.getLongValue("big", 1L));
        assertEquals(ErrorCode.TYPE_MISMATCH, client.getIntegerDetails("big", 1).getErrorCode());
        assertEquals(ErrorCode.TYPE_MISMATCH, client.getIntegerDetails("ratio", 1).getErrorCode());
        assertEquals(ErrorCode.TYPE_MISMATCH, client.getLongDetails("ratio", 1L).getErrorCode());
        assertEquals(2.5, client.getDoubleValue("ratio", 1.0));
        Value shape = client.getObjectValue("shape", new Value());
        assertEquals(1, shape.asStructure().getValue("n").asInteger());
        List<Value> list = shape.asStructure().getValue("l").asList();
        assertEquals(1.5, list.get(0).asDouble());
        assertEquals("x", list.get(1).asString());
        assertTrue(list.get(2).isNull());
        assertTrue(list.get(3).asBoolean());
        assertEquals(9007199254740993L, list.get(4).asObject());
        assertEquals(ErrorCode.TYPE_MISMATCH, client.getObjectDetails("text", new Value()).getErrorCode());
        assertEquals(ErrorCode.FLAG_NOT_FOUND, client.getStringDetails("nothing", "x").getErrorCode());
    }

    /** reasons-vectors.json, which the engine of the edge is tested with, through the SDK. */
    @Test
    void theReasonsAreThoseOfTheEngineOfTheEdge() throws Exception {
        JsonNode vectors = Json.read(new String(
                Files.readAllBytes(Path.of("../engine/tests/reasons-vectors.json")), StandardCharsets.UTF_8));
        Client client = ready(options().cache(), vectors.get("definition").toString());
        vectors.get("definition").get("flags").fieldNames().forEachRemaining(key -> {
            boolean covered = false;
            for (JsonNode each : vectors.get("cases")) {
                covered |= each.get("flag").asText().equals(key);
            }
            assertTrue(covered, "no case for " + key);
        });
        for (JsonNode each : vectors.get("cases")) {
            MutableContext context = new MutableContext();
            each.get("context").fields().forEachRemaining(member -> {
                if (member.getKey().equals("targetingKey")) {
                    context.setTargetingKey(member.getValue().asText());
                } else {
                    context.add(member.getKey(), member.getValue().asText());
                }
            });
            FlagEvaluationDetails<String> details =
                    client.getStringDetails(each.get("flag").asText(), "code", context);
            JsonNode expect = each.get("expect");
            String message = each.toString();
            assertEquals(expect.get("value").isNull() ? "code" : expect.get("value").asText(), details.getValue(), message);
            assertEquals(expect.get("variant").asText(null), details.getVariant(), message);
            assertEquals(expect.get("reason").asText(), details.getReason(), message);
        }
    }

    @Test
    void valuesFromTheEdgeWinAlsoWithoutTheSdk() throws Exception {
        BiatecFeatureProvider provider = make(options());
        app(provider);
        CompletableFuture<Void> started = app.start();
        source.snapshot(FLAGS, Map.of("region", "eu"));
        started.join();
        EvaluationContext us = context(Map.of("region", new Value("us")));
        assertEquals("b", app.client.getStringValue("region", "code", us));
        assertEquals("b", provider.getStringEvaluation("region", "code", us).getValue());
        assertEquals("b", provider.getStringEvaluation("region", "code", null).getValue());
        List<String> seen = new ArrayList<>();
        app.client.addHooks(new Hook<Object>() {
            @Override
            public void after(HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
                seen.add(context.getCtx().getValue("region").asString());
            }
        });
        app.client.getStringValue("region", "code", us);
        assertEquals(List.of("eu"), seen);
    }

    @Test
    void datesInTheContextAreIsoTexts() {
        String flags = "{\"flags\":{\"late\":" + flag("{\"a\":\"a\",\"b\":\"b\"}", "a",
                "{\"if\":[{\"==\":[{\"var\":\"at.0.when\"},\"2027-01-02T15:04:05.000Z\"]},\"b\",\"a\"]}") + "}}";
        Client client = ready(options(), flags);
        Value at = new Value(List.of(new Value(new ImmutableStructure(
                Map.of("when", new Value(Instant.parse("2027-01-02T15:04:05Z")))))));
        assertEquals("b", client.getStringValue("late", "code", context(Map.of("at", at))));
        assertEquals("2027-01-02T15:04:05.120Z", Values.date(Instant.parse("2027-01-02T15:04:05.120999Z")));
    }

    @Test
    void aChangeIsReportedAndTheSameFlagsAreNotWrittenAgain() {
        Client client = ready();
        until(() -> store.writes.size() == 1);
        source.snapshot(FLAGS);
        source.snapshot(FLAGS.replace("hello", "changed"));
        until(() -> app.count(ProviderEvent.PROVIDER_CONFIGURATION_CHANGED) == 1);
        assertEquals("changed", client.getStringValue("text", "code"));
        assertEquals(List.of("text"), app.details.get(app.events.indexOf(ProviderEvent.PROVIDER_CONFIGURATION_CHANGED)).getFlagsChanged());
        until(() -> store.writes.size() == 2);
    }

    @Test
    void flagsThatCannotBeReadDoNotReplaceTheOnesBefore() {
        Client client = ready();
        source.snapshot("[]");
        source.snapshot("null");
        source.snapshot("{ nope");
        source.snapshot("{}");
        source.snapshot("{\"flags\":[]}");
        source.snapshot("{\"flags\":{}}", Map.of("x", new Object()));
        source.snapshot(FLAGS.replace("hello", "last"));
        until(() -> client.getStringValue("text", "code").equals("last"));
    }

    @Test
    void theNetworkAwayWhileRunningMakesTheFlagsStale() {
        Client client = ready();
        source.unreachable();
        source.unreachable();
        app.state(ProviderState.STALE);
        assertEquals("hello", client.getStringValue("text", "code"));
        source.snapshot(FLAGS);
        app.state(ProviderState.READY);
        pause(100);
        assertEquals(1, app.count(ProviderEvent.PROVIDER_STALE));
        // The copy is written again when the edge is back, although the flags are the same.
        until(() -> store.writes.size() == 2);
    }

    @Test
    void startsFromTheCopyAndStaysStale() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, Map.of("region", "eu")), clock.millis);
        app(make(options().cache()));
        CompletableFuture<Void> started = app.start();
        source.unreachable();
        started.join();
        app.state(ProviderState.STALE);
        until(() -> app.count(ProviderEvent.PROVIDER_STALE) == 1);
        pause(200);
        assertEquals(ProviderState.STALE, app.client.getProviderState());
        assertEquals("b", app.client.getStringValue("region", "code"));
        source.snapshot(FLAGS);
        app.state(ProviderState.READY);
        until(() -> store.writes.size() == 1);
    }

    @Test
    void aStartFromTheCopyIsStaleAlsoWithoutWaiting() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        app(make(options()));
        app.api.setProvider(app.provider);
        source.unreachable();
        app.state(ProviderState.STALE);
        pause(300);
        assertEquals(ProviderState.STALE, app.client.getProviderState());
    }

    @Test
    void anAnswerRightAfterTheStartFromTheCopyIsNotTurnedStale() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        app(make(options()));
        CompletableFuture<Void> started = app.start();
        source.unreachable();
        started.join();
        source.snapshot(FLAGS);
        pause(300);
        app.state(ProviderState.READY);
        assertEquals(0, app.count(ProviderEvent.PROVIDER_STALE));
    }

    @Test
    void withoutAnAnswerTheCopyIsUsedWhenTheTimeIsUp() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        app(make(options()));
        app.start().join();
        app.state(ProviderState.STALE);
    }

    @Test
    void withoutEdgeAndCopyTheStartFailsAndTheProviderRecovers() {
        app(make(options()));
        CompletionException error = assertThrows(CompletionException.class, () -> app.start().join());
        assertTrue(error.getCause() instanceof GeneralError);
        assertTrue(error.getCause().getMessage().contains("no usable copy"));
        app.state(ProviderState.ERROR);
        // Read when the time is up.
        assertEquals(1, store.reads);
        assertEquals(ErrorCode.FLAG_NOT_FOUND,
                app.provider.getStringEvaluation("text", "x", null).getErrorCode());
        source.snapshot(FLAGS);
        app.state(ProviderState.READY);
    }

    @Test
    void theCopyIsReadOnceMoreWhenAnEarlyReadFoundNothing() {
        app(make(options()));
        CompletableFuture<Void> started = app.start();
        source.unreachable();
        until(() -> store.reads == 1);
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        started.join();
        assertEquals(2, store.reads);
    }

    @Test
    void aSlowReadOfTheCopyIsWaitedFor() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        store.readDelay = 300;
        app(make(options()));
        app.start().join();
        assertEquals(1, store.reads);
    }

    @Test
    void anOldCopyAndOneFromTheFutureAreNotUsed() {
        for (long age : new long[] {1001, -60_001}) {
            store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis - age);
            try (Fakes.App other = new Fakes.App(make(options()
                    .copy(CopyOptions.directory(Path.of("unused")).withMaxAge(Duration.ofSeconds(1)))))) {
                assertThrows(CompletionException.class, () -> other.start().join());
            }
        }
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis - 999);
        app(make(options().copy(CopyOptions.directory(Path.of("unused")).withMaxAge(Duration.ofSeconds(1)))));
        app.start().join();
    }

    @Test
    void aCopyThatCannotBeReadIsNoCopy() {
        store.saved = new CopyStore.Saved(new Snapshot("[]", null), clock.millis);
        app(make(options()));
        assertThrows(CompletionException.class, () -> app.start().join());
        store.failRead = new IllegalStateException("broken");
        try (Fakes.App other = new Fakes.App(make(options()))) {
            assertThrows(CompletionException.class, () -> other.start().join());
        }
    }

    @Test
    void aRefusalIsNotServedFromTheCopyAndRemovesIt() {
        store.saved = new CopyStore.Saved(new Snapshot(FLAGS, null), clock.millis);
        app(make(options()));
        CompletableFuture<Void> started = app.start();
        source.refused();
        CompletionException error = assertThrows(CompletionException.class, started::join);
        assertEquals(ErrorCode.GENERAL, ((GeneralError) error.getCause()).getErrorCode());
        app.state(ProviderState.ERROR);
        until(() -> store.clears == 1);
        assertEquals(0, store.reads);
        until(() -> app.count(ProviderEvent.PROVIDER_ERROR) == 2);
        // Refused keys may be accepted later.
        source.snapshot(FLAGS);
        app.state(ProviderState.READY);
    }

    @Test
    void aRefusalWhileRunningDropsTheFlagsAndTheCache() {
        Client client = ready(options().cache(), FLAGS);
        assertEquals("hello", client.getStringValue("text", "code"));
        source.refused();
        source.refused();
        app.state(ProviderState.ERROR);
        FlagEvaluationDetails<String> details = client.getStringDetails("text", "code");
        assertEquals(ErrorCode.FLAG_NOT_FOUND, details.getErrorCode());
        assertEquals("code", details.getValue());
        until(() -> store.clears >= 1);
        pause(50);
        assertEquals(1, app.count(ProviderEvent.PROVIDER_ERROR));
        source.unreachable();
        source.snapshot(FLAGS);
        app.state(ProviderState.READY);
    }

    @Test
    void aCopyBeingWrittenWhenTheEdgeRefusesDoesNotComeBack() {
        store.hold = new CompletableFuture<>();
        ready();
        source.snapshot(FLAGS.replace("hello", "one"));
        source.refused();
        app.state(ProviderState.ERROR);
        store.hold.complete(null);
        until(() -> store.clears == 1);
        pause(50);
        // The write that was waiting is gone.
        assertEquals(1, store.writes.size());
    }

    @Test
    void aCopyThatCannotBeSavedDoesNotDisturbAndIsTriedAgain() {
        store.failWrite = new java.io.IOException("full");
        Client client = ready();
        pause(100);
        assertEquals(0, store.writes.size());
        source.snapshot(FLAGS);
        until(() -> store.writes.size() == 1);
        assertEquals("hello", client.getStringValue("text", "code"));
    }

    @Test
    void theCopyIsWrittenAgainWhileReady() {
        ready(options().copy(CopyOptions.directory(Path.of("unused")).withRefresh(Duration.ofMillis(1))), FLAGS);
        until(() -> store.writes.size() >= 2);
        assertEquals(1000, BiatecFeatureProvider.refreshInterval(CopyOptions.directory(Path.of("x")).withMaxAge(Duration.ofSeconds(2))));
        assertEquals(300_000, BiatecFeatureProvider.refreshInterval(CopyOptions.directory(Path.of("x"))));
        assertEquals(300_000, BiatecFeatureProvider.refreshInterval(null));
        assertEquals(60_000, BiatecFeatureProvider.refreshInterval(CopyOptions.directory(Path.of("x")).withMaxAge(Duration.ofMinutes(4))));
    }

    @Test
    void settingsThatCanNeverWorkAreFatal() {
        app(make(options()));
        CompletableFuture<Void> started = app.start();
        source.failure(FlagSource.Failure.fatal("bad"));
        CompletionException error = assertThrows(CompletionException.class, started::join);
        assertTrue(error.getCause() instanceof FatalError);
        app.state(ProviderState.FATAL);
        source.snapshot(FLAGS);
        source.refused();
        pause(50);
        assertEquals(ProviderState.FATAL, app.client.getProviderState());
        assertEquals(ErrorCode.PROVIDER_FATAL, app.client.getStringDetails("text", "x").getErrorCode());
        assertEquals(ErrorCode.PROVIDER_FATAL, app.provider.getStringEvaluation("text", "x", null).getErrorCode());
    }

    @Test
    void aFatalFailureWhileRunning() {
        ready();
        source.failure(FlagSource.Failure.fatal("bad"));
        app.state(ProviderState.FATAL);
    }

    /** Specification 2.8.2 and 2.8.3; server SDKs for Java have no marker, so handlers run twice. */
    @Test
    void theProviderAndTheSdkBothEmitTheEventsOfTheStart() {
        ready();
        until(() -> app.count(ProviderEvent.PROVIDER_READY) == 2);
        try (Fakes.App other = new Fakes.App(make(options()))) {
            assertThrows(CompletionException.class, () -> other.start().join());
            until(() -> other.count(ProviderEvent.PROVIDER_ERROR) == 2);
            other.details.forEach(detail -> assertEquals(ErrorCode.GENERAL, detail.getErrorCode()));
        }
    }

    @Test
    void withoutTheSdkItSaysWhenItIsNotReady() {
        BiatecFeatureProvider provider = make(options());
        assertEquals(ErrorCode.PROVIDER_NOT_READY, provider.getBooleanEvaluation("on", true, null).getErrorCode());
        provider.shutdown();
        provider.track("nothing", null, null);
    }

    @Test
    void shutdownLeavesTheProviderAsNew() throws Exception {
        Client client = ready();
        app.provider.shutdown();
        app.provider.shutdown();
        assertEquals(1, source.closed);
        assertEquals(ErrorCode.PROVIDER_NOT_READY,
                app.provider.getStringEvaluation("text", "x", null).getErrorCode());
        CompletableFuture<Void> again = CompletableFuture.runAsync(() -> {
            try {
                app.provider.initialize(new ImmutableContext());
            } catch (Exception e) {
                throw new CompletionException(e);
            }
        });
        until(() -> source.watches == 2);
        source.snapshot(FLAGS);
        again.join();
        assertEquals("hello", client.getStringValue("text", "code"));
        // A second call while ready returns.
        app.provider.initialize(new ImmutableContext());
        assertEquals(2, source.watches);
        app.provider.shutdown();
    }

    @Test
    void shutdownDuringTheStartEndsIt() {
        app(make(options().connectTimeout(Duration.ofSeconds(30))));
        CompletableFuture<Void> started = app.start();
        until(() -> source.watches == 1);
        FlagSource.Listener before = source.listener;
        app.provider.shutdown();
        CompletionException error = assertThrows(CompletionException.class, started::join);
        assertTrue(error.getCause().getMessage().contains("shut down"));
        // Nothing of the run that is closed has an effect.
        before.snapshot(new Snapshot(FLAGS, null));
        before.failure(FlagSource.Failure.unreachable("late"));
        pause(50);
        assertEquals(ErrorCode.PROVIDER_NOT_READY,
                app.provider.getStringEvaluation("text", "x", null).getErrorCode());
        until(() -> app.count(ProviderEvent.PROVIDER_ERROR) == 2);
    }

    @Test
    void aSourceThatCannotStartLeavesNothingRunning() {
        source.fail = new IllegalStateException("no");
        app(make(options()));
        assertThrows(CompletionException.class, () -> app.start().join());
        source.fail = null;
        assertEquals(ErrorCode.PROVIDER_NOT_READY,
                app.provider.getStringEvaluation("text", "x", null).getErrorCode());
    }

    @Test
    void shutdownDoesNotWaitForEver() {
        app(new BiatecFeatureProvider(options().closeTimeout(Duration.ofMillis(100)).build(),
                new BiatecFeatureProvider.Parts().source(source).store(store).collector(() -> collector)));
        CompletableFuture<Void> started = app.start();
        store.hold = new CompletableFuture<>();
        source.snapshot(FLAGS);
        started.join();
        collector.closeDelay = 30_000;
        long begun = System.nanoTime();
        app.provider.shutdown();
        assertTrue(System.nanoTime() - begun < TimeUnit.SECONDS.toNanos(5));
        assertEquals(1, collector.closed);
        store.hold.complete(null);
    }

    @Test
    void domainScopedOnRequestWithACopyForEachDomain() throws Exception {
        Path directory = Files.createTempDirectory("biatec");
        BiatecFeatureOptions built = options().domainScoped(true).copy(CopyOptions.directory(directory)).build();
        BiatecFeatureProvider provider =
                new BiatecFeatureProvider(built, new BiatecFeatureProvider.Parts().source(source));
        assertTrue(provider.isDomainScoped());
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        CompletableFuture<Void> started = CompletableFuture.runAsync(() -> api.setProviderAndWait("shop", provider));
        source.snapshot(FLAGS);
        started.join();
        assertThrows(IllegalArgumentException.class, () -> api.setProvider("other", provider));
        String name = CopyFormat.id("edge:8013", null, "server-key", "shop").substring(0, 24) + ".json";
        until(() -> Files.exists(directory.resolve(name)));
        api.shutdown();
        assertFalse(make(options()).isDomainScoped());
    }

    @Test
    void theCacheAnswersWithCachedUntilTheFlagsChange() {
        Client client = ready(options().cache(), FLAGS);
        EvaluationContext one = context(Map.of("b", new Value(1), "a", new Value("x")));
        assertEquals("STATIC", client.getStringDetails("text", "code", one).getReason());
        FlagEvaluationDetails<String> hit = client.getStringDetails("text", "code", one);
        assertEquals("CACHED", hit.getReason());
        assertEquals("a", hit.getVariant());
        assertEquals("STATIC", client.getStringDetails("text", "code", context(Map.of())).getReason());
        client.getObjectValue("shape", new Value());
        assertEquals("CACHED", client.getObjectDetails("shape", new Value()).getReason());
        source.snapshot(FLAGS.replace("hello", "new"));
        until(() -> client.getStringValue("text", "code", one).equals("new"));
        // Errors are not kept.
        client.getStringDetails("nothing", "x");
        assertEquals("ERROR", client.getStringDetails("nothing", "x").getReason());
    }

    @Test
    void theCacheLeavesOutWhatItCannotCompareOrKeep() {
        String flags = "{\"$evaluators\":{\"now\":{\"var\":\"$flagd.timestamp\"},\"loop\":{\"$ref\":\"loop\"},\"plan\":{\"var\":\"plan\"}},\"flags\":{"
                + "\"off\":{\"state\":\"DISABLED\",\"variants\":{\"a\":\"a\"},\"defaultVariant\":\"a\"},"
                + "\"time\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\">\":[{\"$ref\":\"now\"},0]},\"a\",\"a\"]}") + ","
                + "\"time2\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\">\":[{\"$ref\":\"now\"},0]},\"a\",\"a\"]}") + ","
                + "\"plain\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\"$ref\":\"plan\"},{\"var\":[\"x\",\"a\"]},\"a\"]}") + ","
                + "\"all\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\"var\":\"\"},\"a\",\"a\"]}") + ","
                + "\"computed\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\"var\":{\"cat\":[\"p\"]}},\"a\",\"a\"]}") + ","
                + "\"fallback\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\"var\":[\"x\",{\"var\":\"$flagd.timestamp\"}]},\"a\",\"a\"]}") + ","
                + "\"unknown\":" + flag("{\"a\":\"a\"}", "a", "{\"if\":[{\"nope\":[1]},\"a\",\"a\"]}")
                + "}}";
        Client client = ready(options().cache(), flags);
        for (String key : List.of("off", "time", "time2", "all", "computed", "fallback", "unknown")) {
            client.getStringValue(key, "d");
            assertFalse("CACHED".equals(client.getStringDetails(key, "d").getReason()), key);
        }
        client.getStringValue("plain", "d");
        assertEquals("CACHED", client.getStringDetails("plain", "d").getReason());
        assertEquals("d", client.getStringValue("off", "d"));
        assertEquals("DISABLED", client.getStringDetails("off", "d").getReason());
    }

    @Test
    void theCacheKeyIsBoundedInLengthAndDepth() {
        EvaluationCache cache = new EvaluationCache(1);
        String short1 = cache.key("string", "f", Map.of("b", List.of(1, 2.0), "a", true));
        assertEquals(short1, cache.key("string", "f", new java.util.LinkedHashMap<>(Map.of("a", true, "b", List.of(1, 2)))));
        // {"aaa…":,} : the name with quotes, colon, comma and braces counts.
        assertTrue(cache.key("s", "f", Map.of("a".repeat(4087), "bbbb")) == null);
        assertTrue(cache.key("s", "f", Map.of("a".repeat(5000), 1)) == null);
        assertTrue(cache.key("s", "f", Map.of("a", "b".repeat(5000))) == null);
        assertTrue(cache.key("s", "f", Map.of("a", "\n".repeat(2100))) == null);
        assertTrue(cache.key("s", "f", Map.of("a", Double.NaN)) == null);
        assertTrue(cache.key("s", "f", Map.of("a", Double.POSITIVE_INFINITY)) == null);
        Object deep = 1;
        for (int i = 0; i < 32; i++) {
            deep = List.of(deep);
        }
        assertNull(cache.key("s", "f", Map.of("d", deep)));
        cache.put("one", Json.MISSING);
        cache.put("two", Json.MISSING);
        assertEquals(1, cache.size());
        assertThrows(IllegalArgumentException.class, () -> options().cache(-1));
        ready(options().cache(0), FLAGS);
        app.client.getStringValue("text", "code");
        assertEquals("STATIC", app.client.getStringDetails("text", "code").getReason());
    }

    @Test
    void aContextThatIsTooDeepIsAGeneralErrorNotAThrow() {
        ready();
        Value deep = new Value(1);
        for (int i = 0; i < 300; i++) {
            deep = new Value(List.of(deep));
        }
        FlagEvaluationDetails<String> details =
                app.client.getStringDetails("text", "code", context(Map.of("d", deep)));
        assertEquals(ErrorCode.GENERAL, details.getErrorCode());
        assertEquals("code", details.getValue());
        assertEquals(ErrorCode.GENERAL, BiatecFeatureProvider.errorCode("SOMETHING"));
    }

    @Test
    void theMetadataTellsTheFlagSetAndItsVersion() {
        String flags = "{\"metadata\":{\"flagSetId\":\"shop\",\"owner\":\"me\",\"n\":3,\"big\":9007199254740993,\"r\":0.5,\"b\":true},\"flags\":{\"text\":"
                + flag("{\"a\":\"a\"}", "a", null) + "}}";
        Client client = ready(options(), flags);
        var metadata = client.getStringDetails("text", "x").getFlagMetadata();
        assertEquals("shop", metadata.getString("flagSetId"));
        assertEquals(Texts.sha256(flags).substring(0, 16), metadata.getString("version"));
        assertEquals(3, metadata.getInteger("n"));
        assertEquals(9007199254740993L, metadata.getLong("big"));
        assertEquals(0.5, metadata.getDouble("r"));
        assertTrue(metadata.getBoolean("b"));
    }

    @Test
    void trackingAndExposureReachTheCollector() {
        app(new BiatecFeatureProvider(options().cache().build(),
                new BiatecFeatureProvider.Parts().source(source).collector(() -> collector)));
        CompletableFuture<Void> started = app.start();
        source.snapshot(FLAGS);
        started.join();
        app.client.getStringValue("text", "code");
        app.client.getStringValue("text", "code");
        assertEquals(List.of("text=a STATIC", "text=a CACHED"), collector.exposures);
        EvaluationContext user = context(Map.of());
        app.client.track("bought", user);
        app.client.track("paid", user, new ImmutableTrackingEventDetails(9.5, Map.of("currency", new Value("EUR"))));
        Value deep = new Value(1);
        for (int i = 0; i < 300; i++) {
            deep = new Value(List.of(deep));
        }
        app.client.track("deep", user, new ImmutableTrackingEventDetails(2, Map.of("d", deep)));
        assertEquals(List.of("bought user-1 1.0 []", "paid user-1 9.5 [currency]", "deep user-1 2.0 []"), collector.tracked);
        app.provider.shutdown();
        assertEquals(1, collector.closed);
    }

    @Test
    void withoutAUrlNothingIsSent() {
        String flags = "{\"flags\":{\"x\":{\"state\":\"ENABLED\",\"variants\":{\"a\":\"a\"},\"defaultVariant\":\"a\",\"metadata\":{\"biatecExposure\":true}}}}";
        Client client = ready(options(), flags);
        client.getStringValue("x", "d", context(Map.of()));
        client.getStringValue("x", "d", context(Map.of()));
        client.track("bought", context(Map.of()));
        BiatecFeatureProvider other = make(options());
        other.track("before", context(Map.of()), null);
    }

    @Test
    void aCollectorThatCannotBeMadeDoesNotStopTheStart() {
        app(new BiatecFeatureProvider(options().url("::not a url::").build(), new BiatecFeatureProvider.Parts().source(source)));
        CompletableFuture<Void> started = app.start();
        source.snapshot(FLAGS);
        started.join();
        app.client.track("x", context(Map.of()));
        assertTrue(new BiatecFeatureProvider(options().url("http://localhost:1").build()).getMetadata().getName().startsWith("Biatec"));
    }

    @Test
    void insideTheMultiProviderOfTheSdk() throws Exception {
        BiatecFeatureProvider provider = make(options());
        MultiProvider multi = new MultiProvider(List.of(provider));
        OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
        CompletableFuture<Void> started = CompletableFuture.runAsync(() -> api.setProviderAndWait(multi));
        source.snapshot(FLAGS, Map.of("region", "eu"));
        started.join();
        assertEquals("b", api.getClient().getStringValue("region", "code"));
        assertEquals(7L, api.getClient().getLongValue("count", 0L));
        api.shutdown();
    }

    @Test
    void theTelemetryHook() {
        Client client = ready();
        List<EvaluationEvent> events = new ArrayList<>();
        client.addHooks(new TelemetryHook(events::add));
        List<EvaluationEvent> bare = new ArrayList<>();
        client.addHooks(new TelemetryHook(bare::add, true, true));
        client.getStringValue("text", "code", context(Map.of()));
        client.getStringValue("nothing", "code", context(Map.of()));
        client.getStringValue("nothing", "code");
        assertEquals("feature_flag.evaluation", events.get(0).getName());
        assertEquals("user-1", events.get(0).getAttributes().get("feature_flag.context.id"));
        assertEquals("a", events.get(0).getAttributes().get("feature_flag.result.variant"));
        assertEquals("code", events.get(1).getAttributes().get("feature_flag.result.value"));
        assertFalse(bare.get(1).getAttributes().containsKey("feature_flag.result.value"));
        assertFalse(bare.get(0).getAttributes().containsKey("feature_flag.context.id"));
        // An emitter that fails does not change the evaluation.
        client.addHooks(new TelemetryHook(event -> {
            throw new IllegalStateException("broken");
        }));
        assertEquals("hello", client.getStringValue("text", "code"));
    }

    @Test
    void aRefusedStartFailsOnlyWhenTheCopyIsDeleted() {
        Fakes.Store slow = new Fakes.Store() {
            @Override
            public void clear() {
                pause(300);
                super.clear();
            }
        };
        app(new BiatecFeatureProvider(options().build(),
                new BiatecFeatureProvider.Parts().source(source).store(slow)));
        CompletableFuture<Void> started = app.start();
        source.refused();
        assertThrows(CompletionException.class, started::join);
        assertEquals(1, slow.clears);
    }

    @Test
    void aStoreThatHangsDoesNotHoldARefusedStartForEver() {
        CompletableFuture<Void> hang = new CompletableFuture<>();
        Fakes.Store stuck = new Fakes.Store() {
            @Override
            public void clear() {
                hang.join();
            }
        };
        app(new BiatecFeatureProvider(options().closeTimeout(Duration.ofMillis(200)).build(),
                new BiatecFeatureProvider.Parts().source(source).store(stuck)));
        CompletableFuture<Void> started = app.start();
        source.refused();
        assertThrows(CompletionException.class, () -> started.orTimeout(5, TimeUnit.SECONDS).join());
        assertEquals(ProviderState.ERROR, app.client.getProviderState());
        hang.complete(null);
    }

    @Test
    void aStartAfterAFailedOneAsksAgain() throws Exception {
        BiatecFeatureProvider provider = make(options());
        CompletableFuture<Void> first = CompletableFuture.runAsync(() -> start(provider));
        until(() -> source.watches == 1);
        source.refused();
        assertThrows(CompletionException.class, first::join);
        CompletableFuture<Void> second = CompletableFuture.runAsync(() -> start(provider));
        until(() -> source.watches == 2);
        source.snapshot(FLAGS);
        second.join();
        assertEquals("hello", provider.getStringEvaluation("text", "code", null).getValue());
        provider.shutdown();
    }

    private static void start(BiatecFeatureProvider provider) {
        try {
            provider.initialize(new ImmutableContext());
        } catch (Exception e) {
            throw new CompletionException(e);
        }
    }

    @Test
    void evaluatorsThatUseOneAnotherManyTimesAreReadOnce() {
        StringBuilder flags = new StringBuilder("{\"$evaluators\":{");
        for (int i = 0; i < 60; i++) {
            String next = "{\"$ref\":\"e" + (i + 1) + "\"}";
            flags.append("\"e" + i + "\":{\"and\":[" + next + "," + next + "]},");
        }
        flags.append("\"e60\":true},\"flags\":{\"deep\":")
                .append(flag("{\"true\":\"a\"}", "true", "{\"$ref\":\"e0\"}"))
                .append("}}");
        JsonNode definition;
        try {
            definition = Json.read(flags.toString());
        } catch (java.io.IOException e) {
            throw new IllegalStateException(e);
        }
        org.junit.jupiter.api.Assertions.assertTimeoutPreemptively(
                Duration.ofSeconds(5),
                () -> assertTrue(TimeDependence.flags(definition, java.util.Set.of()).isEmpty()));
    }
}
