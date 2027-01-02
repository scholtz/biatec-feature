package io.github.scholtz.biatec.feature;

import static io.github.scholtz.biatec.feature.Fakes.flag;
import static io.github.scholtz.biatec.feature.Fakes.until;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import com.sun.net.httpserver.HttpServer;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.ImmutableTrackingEventDetails;
import dev.openfeature.sdk.Value;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CopyOnWriteArrayList;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

class EventsTest {
    private final List<JsonNode> requests = new CopyOnWriteArrayList<>();
    private final List<String> keys = new CopyOnWriteArrayList<>();
    private volatile int status = 202;
    private HttpServer server;

    @BeforeEach
    void start() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/v1/events", exchange -> {
            String body = new String(exchange.getRequestBody().readAllBytes(), StandardCharsets.UTF_8);
            try {
                requests.add(Json.read(body));
            } catch (IOException e) {
                throw new IllegalStateException(e);
            }
            keys.add(exchange.getRequestHeaders().getFirst("Authorization"));
            exchange.sendResponseHeaders(status, -1);
            exchange.close();
        });
        server.start();
    }

    @AfterEach
    void stop() {
        server.stop(0);
    }

    private String url() {
        return "http://127.0.0.1:" + server.getAddress().getPort() + "/";
    }

    private static final String FLAGS = "{\"flags\":{"
            + "\"local\":{\"state\":\"ENABLED\",\"variants\":{\"a\":\"a\"},\"defaultVariant\":\"a\",\"metadata\":{\"biatecExposure\":true,\"biatecMeasurement\":\"m1\"}},"
            + "\"decided\":{\"state\":\"ENABLED\",\"variants\":{\"a\":\"a\"},\"defaultVariant\":\"a\",\"metadata\":{\"experiment\":\"e1\"}},"
            + "\"plain\":" + flag("{\"a\":\"a\"}", "a", null) + "}}";

    private static EvaluationContext user(String key, Map<String, Value> values) {
        return new ImmutableContext(key, values);
    }

    @Test
    void exposuresAndMetricsReachTheEdge() {
        Fakes.Source source = new Fakes.Source();
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("edge:8013", "server-key\n")
                .url(url())
                .flushInterval(Duration.ofHours(1))
                .build();
        try (Fakes.App app = new Fakes.App(new BiatecFeatureProvider(options,
                new BiatecFeatureProvider.Parts().source(source)))) {
            CompletableFuture<Void> started = app.start();
            source.snapshot(FLAGS);
            started.join();
            Client client = app.client;
            EvaluationContext one = user("u1", Map.of("plan", new Value("pro")));
            client.getStringValue("local", "d", one);
            client.getStringValue("local", "d", one);
            client.getStringValue("decided", "d", one);
            client.getStringValue("decided", "d", user("u1", Map.of("plan", new Value("free"))));
            client.getStringValue("plain", "d", one);
            client.getStringValue("local", "d", user("", Map.of()));
            client.getStringValue("local", "d");
            client.track("purchase", one, new ImmutableTrackingEventDetails(49.9,
                    Map.of("currency", new Value("EUR"), "items", new Value(3))));
            client.track("visit", one);
            client.track("nobody", new ImmutableContext());
        }
        // The shutdown delivered what was left.
        assertEquals(1, requests.size());
        assertEquals("Bearer server-key", keys.get(0));
        assertEquals(
                "{\"exposures\":[{\"flag\":\"local\",\"variant\":\"a\",\"targetingKey\":\"u1\",\"context\":{\"plan\":\"pro\",\"targetingKey\":\"u1\"}},"
                        + "{\"flag\":\"decided\",\"variant\":\"a\",\"targetingKey\":\"u1\"}],"
                        + "\"metrics\":[{\"name\":\"purchase\",\"targetingKey\":\"u1\",\"value\":49.9,\"fields\":{\"currency\":\"EUR\",\"items\":3}},"
                        + "{\"name\":\"visit\",\"targetingKey\":\"u1\",\"value\":1}]}",
                sorted(requests.get(0)));
    }

    /** The order of the members of a context is not kept by the SDK. */
    private static String sorted(JsonNode node) {
        JsonNode context = node.get("exposures").get(0).get("context");
        Map<String, Object> members = new java.util.TreeMap<>();
        context.fields().forEachRemaining(member -> members.put(member.getKey(), Json.plain(member.getValue())));
        ((com.fasterxml.jackson.databind.node.ObjectNode) node.get("exposures").get(0))
                .set("context", tree(Json.write(members)));
        JsonNode fields = node.get("metrics").get(0).get("fields");
        Map<String, Object> ordered = new java.util.TreeMap<>();
        fields.fields().forEachRemaining(member -> ordered.put(member.getKey(), Json.plain(member.getValue())));
        ((com.fasterxml.jackson.databind.node.ObjectNode) node.get("metrics").get(0))
                .set("fields", tree(Json.write(ordered)));
        return node.toString().replace("1.0}", "1}");
    }

    private static JsonNode tree(String text) {
        try {
            return Json.read(text);
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
    }

    private HttpEventCollector collector(Duration interval) {
        return new HttpEventCollector(url(), "k", interval, Duration.ofSeconds(2));
    }

    private int sent(String kind) {
        return requests.stream().mapToInt(r -> r.get(kind).size()).sum();
    }

    @Test
    void whatTheEdgeWouldRefuseIsNotSent() {
        HttpEventCollector events = collector(Duration.ofHours(1));
        EvaluationContext user = user("u", Map.of());
        events.track("", user, 1, Map.of());
        events.track(null, user, 1, Map.of());
        events.track("x".repeat(101), user, 1, Map.of());
        events.track("a\0", user, 1, Map.of());
        events.track("a", user, Double.NaN, Map.of());
        events.track("a", user, 2e15, Map.of());
        events.track("a", user("\ud800", Map.of()), 1, Map.of());
        events.track("a", null, 1, Map.of());
        events.flush();
        assertEquals(0, requests.size());
        Map<String, Object> many = new LinkedHashMap<>();
        for (int i = 0; i < 21; i++) {
            many.put("f" + i, i);
        }
        Object deep = 1;
        for (int i = 0; i < 5; i++) {
            deep = List.of(deep);
        }
        List<Map<String, Object>> beyond = List.of(
                many,
                Map.of("n".repeat(101), 1),
                Map.of("a", Map.of("ž".repeat(51), 1)),
                Map.of("deep", deep),
                Map.of("big", "x".repeat(2048)),
                Map.of("nul", "\0"),
                Map.of("half", List.of("\udc00")),
                Map.of("object", new Object()));
        beyond.forEach(fields -> events.track("m", user, 1, fields));
        Object fine = 1;
        for (int i = 0; i < 4; i++) {
            fine = List.of(fine);
        }
        events.track("fine", user, 1, Map.of("deep", fine));
        events.flush();
        assertEquals(beyond.size(), events.droppedFields.get());
        assertEquals(beyond.size() + 1, sent("metrics"));
        assertEquals(1, requests.get(0).get("metrics").findValues("fields").size());
        events.close();
    }

    @Test
    void failuresKeepTheEventsAndOtherAnswersDropThem() {
        HttpEventCollector events = collector(Duration.ofMillis(20));
        status = 503;
        events.track("a", user("u", Map.of()), 1, Map.of());
        until(() -> requests.size() >= 2);
        status = 429;
        int before = requests.size();
        until(() -> requests.size() >= before + 2);
        status = 400;
        int failed = requests.size();
        until(() -> requests.size() > failed);
        Fakes.pause(100);
        int dropped = requests.size();
        Fakes.pause(100);
        assertEquals(dropped, requests.size());
        events.close();
        // A server that is not there.
        server.stop(0);
        HttpEventCollector nobody = collector(Duration.ofHours(1));
        nobody.track("a", user("u", Map.of()), 1, Map.of());
        nobody.close();
        nobody.flush();
    }

    @Test
    void batchesAreBoundedAndAMetricWaitsForTheExposuresBeforeIt() {
        Fakes.Source source = new Fakes.Source();
        HttpEventCollector events = collector(Duration.ofHours(1));
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("edge:8013", "k").build();
        try (Fakes.App app = new Fakes.App(new BiatecFeatureProvider(options,
                new BiatecFeatureProvider.Parts().source(source).collector(() -> events)))) {
            CompletableFuture<Void> started = app.start();
            source.snapshot(FLAGS);
            started.join();
            EvaluationContext one = user("u", Map.of());
            events.track("before", one, 1, Map.of());
            for (int i = 0; i < 120; i++) {
                app.client.getStringValue("local", "d", user("u" + i, Map.of()));
            }
            events.track("after", one, 1, Map.of());
            // Three contexts for one person and flag, and no more.
            for (int i = 0; i < 5; i++) {
                app.client.getStringValue("local", "d", user("same", Map.of("i", new Value(i))));
            }
            // Too large, and not readable.
            app.client.getStringValue("local", "d", user("large", Map.of("x", new Value("y".repeat(9000)))));
            app.client.getStringValue("local", "d", user("half", Map.of("x", new Value("\ud800"))));
            for (int i = 0; i < 1100; i++) {
                events.track("many", one, 1, Map.of());
            }
            events.flush();
        }
        assertEquals(2, events.dropped.get());
        assertEquals(123, sent("exposures"));
        assertEquals(1102, sent("metrics"));
        List<String> order = new ArrayList<>();
        for (JsonNode request : requests) {
            assertTrue(request.get("exposures").size() <= 50);
            assertTrue(request.get("exposures").size() + request.get("metrics").size() <= 1000);
            request.get("metrics").forEach(m -> order.add(m.get("name").asText()));
        }
        assertEquals(List.of("before", "after"), order.subList(0, 2));
        assertEquals("before", requests.get(0).get("metrics").get(0).get("name").asText());
        assertTrue(requests.get(0).get("metrics").findValuesAsText("name").equals(Collections.singletonList("before")));
    }

    @Test
    void theQueuesAreBounded() {
        HttpEventCollector events = collector(Duration.ofHours(1));
        EvaluationContext one = user("u", Map.of());
        for (int i = 0; i < 10_100; i++) {
            events.track("many", one, 1, Map.of());
        }
        events.close();
        assertEquals(10_000, sent("metrics"));
        assertTrue(requests.size() >= 10);
    }

    @Test
    void halfACharacterDoesNotStopDelivery() {
        HttpEventCollector events = collector(Duration.ofMillis(20));
        events.track("a", user("\ud800", Map.of()), 1, Map.of());
        events.track("\udc00", user("u", Map.of()), 1, Map.of());
        events.track("fields", user("u", Map.of()), 1, Map.of("\ud800", "\udc00"));
        until(() -> sent("metrics") == 1);
        events.track("later", user("u", Map.of()), 1, Map.of());
        until(() -> sent("metrics") == 2);
        events.close();
    }

    @Test
    void anExposureThatFoundTheQueueFullIsSentTheNextTime() {
        Fakes.Source source = new Fakes.Source();
        HttpEventCollector events = collector(Duration.ofHours(1));
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("edge:8013", "k").build();
        try (Fakes.App app = new Fakes.App(new BiatecFeatureProvider(options,
                new BiatecFeatureProvider.Parts().source(source).collector(() -> events)))) {
            CompletableFuture<Void> started = app.start();
            source.snapshot(FLAGS);
            started.join();
            for (int i = 0; i <= 10_000; i++) {
                app.client.getStringValue("decided", "d", user("u" + i, Map.of()));
            }
            events.flush();
            assertEquals(10_000, sent("exposures"));
            app.client.getStringValue("decided", "d", user("u10000", Map.of()));
            events.flush();
            assertEquals(10_001, sent("exposures"));
        }
    }
}
