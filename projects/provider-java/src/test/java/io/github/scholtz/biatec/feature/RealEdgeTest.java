package io.github.scholtz.biatec.feature;

import static io.github.scholtz.biatec.feature.Fakes.until;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ProviderState;
import dev.openfeature.sdk.Value;
import java.io.IOException;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Path;
import java.time.Duration;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/**
 * The provider against the real Biatec Feature, such as its all-in-one image with
 * {@code FLAGD_ADDR=0.0.0.0:8013}. {@code E2E_HOST} is where its ports are, {@code E2E_PASSWORD} the
 * password of {@code admin}. The workflow of this package says how it is started.
 */
@Tag("e2e")
class RealEdgeTest {
    private final HttpClient http = HttpClient.newHttpClient();
    private final String host = System.getenv("E2E_HOST");
    private String cookie;

    private JsonNode call(String method, int port, String path, Object body, String authorization) throws Exception {
        HttpRequest.Builder request = HttpRequest.newBuilder(URI.create("http://" + host + ":" + port + path))
                .header("Content-Type", "application/json")
                .header("X-Biatec-Client", "java-e2e")
                .method(method, body == null
                        ? HttpRequest.BodyPublishers.noBody()
                        : HttpRequest.BodyPublishers.ofString(body instanceof String ? (String) body : Json.write(body)));
        if (cookie != null) {
            request.header("Cookie", cookie);
        }
        if (authorization != null) {
            request.header("Authorization", authorization);
        }
        HttpResponse<String> response = http.send(request.build(), HttpResponse.BodyHandlers.ofString());
        assertTrue(response.statusCode() < 300, method + " " + path + ": " + response.statusCode() + " " + response.body());
        response.headers().firstValue("set-cookie").ifPresent(value -> cookie = value.split(";")[0]);
        return response.body().isEmpty() ? null : Json.read(response.body());
    }

    private JsonNode api(String method, String path, Object body) throws Exception {
        return call(method, 8080, "/api/v1" + path, body, null);
    }

    private void configure(String project, String flag, String config) throws Exception {
        String path = "/projects/" + project + "/flags/" + flag;
        int version = api("GET", path, null).get("environments").get("development").get("version").asInt();
        api("PUT", path + "/environments/development?version=" + version, config);
    }

    @Test
    void evaluatesAsTheEdgeDoesReportsEventsAndStartsFromTheCopy(@TempDir Path directory) throws Exception {
        String project = "java" + System.currentTimeMillis();
        api("POST", "/auth/login", Map.of(
                "username", "admin", "password", System.getenv("E2E_PASSWORD"), "method", "local"));
        api("POST", "/projects", Map.of("key", project, "name", project));
        api("POST", "/projects/" + project + "/flags", "{\"key\":\"text\",\"type\":\"string\",\"variants\":{\"hello\":\"hello\",\"bye\":\"bye\"}}");
        api("POST", "/projects/" + project + "/flags", "{\"key\":\"plan\",\"type\":\"boolean\"}");
        api("POST", "/projects/" + project + "/flags", "{\"key\":\"ab\",\"type\":\"string\",\"variants\":{\"a\":\"A\",\"b\":\"B\"}}");
        configure(project, "text", "{\"enabled\":true,\"fallthrough\":{\"variant\":\"hello\"}}");
        configure(project, "plan", "{\"enabled\":true,\"fallthrough\":{\"variant\":\"off\"},\"rules\":[{\"conditions\":"
                + "[{\"attribute\":\"plan\",\"operator\":\"one_of\",\"values\":[\"pro\"]}],\"serve\":{\"variant\":\"on\"}}]}");
        configure(project, "ab", "{\"enabled\":true,\"fallthrough\":{\"split\":[{\"variant\":\"a\",\"weight\":50000},"
                + "{\"variant\":\"b\",\"weight\":50000}]}}");
        String key = api("POST", "/projects/" + project + "/sdk-keys",
                Map.of("environment", "development", "kind", "server", "name", "java")).get("key").asText();

        Relay relay = new Relay(host, 8013);
        BiatecFeatureOptions options = BiatecFeatureOptions.builder("127.0.0.1:" + relay.port(), key)
                .project(project)
                .url("http://" + host + ":8016")
                .copy(CopyOptions.directory(directory))
                .flushInterval(Duration.ofMillis(200))
                .backoff(Duration.ofMillis(100), Duration.ofMillis(500))
                .connectTimeout(Duration.ofSeconds(5))
                .build();
        HttpEventCollector events = new HttpEventCollector(options.url(), key, Duration.ofHours(1), Duration.ofSeconds(5));
        OpenFeatureAPI sdk = OpenFeatureAPI.createIsolated();
        // The edge has a new key a moment after the control plane.
        BiatecFeatureProvider provider =
                new BiatecFeatureProvider(options, new BiatecFeatureProvider.Parts().collector(() -> events));
        try {
            sdk.setProviderAndWait(provider);
        } catch (dev.openfeature.sdk.exceptions.OpenFeatureError notYet) {
            // It keeps asking.
        }
        Client client = sdk.getClient();
        until(() -> client.getProviderState() == ProviderState.READY
                && client.getStringValue("text", "code").equals("hello"));

        for (int user = 0; user < 40; user++) {
            for (String plan : List.of("pro", "free")) {
                EvaluationContext context = new ImmutableContext("user-" + user, Map.of("plan", new Value(plan)));
                for (String flag : List.of("text", "plan", "ab")) {
                    Map<String, Object> request = new LinkedHashMap<>();
                    request.put("context", Map.of("targetingKey", "user-" + user, "plan", plan));
                    JsonNode edge = call("POST", 8016, "/ofrep/v1/evaluate/flags/" + flag, request, "Bearer " + key);
                    FlagEvaluationDetails<?> own = flag.equals("plan")
                            ? client.getBooleanDetails(flag, false, context)
                            : client.getStringDetails(flag, "code", context);
                    assertEquals(edge.get("value").asText(), String.valueOf(own.getValue()), flag);
                    assertEquals(edge.get("variant").asText(), own.getVariant(), flag);
                    // OFREP has no DEFAULT in its list of reasons; the exact one is in the metadata.
                    String reason = edge.path("metadata").path("reason").asText(edge.get("reason").asText());
                    assertEquals(reason, own.getReason(), flag);
                }
            }
        }
        client.track("purchase", new ImmutableContext("user-1"));
        events.flush();
        assertEquals(0, events.dropped.get());

        // A change reaches the provider.
        configure(project, "text", "{\"enabled\":true,\"fallthrough\":{\"variant\":\"bye\"}}");
        until(() -> client.getStringValue("text", "code").equals("bye"));
        sdk.shutdown();

        // A start while the edge cannot be reached, from the copy. The address is part of the copy's
        // identity, so the relay is where the provider was.
        relay.close();
        OpenFeatureAPI alone = OpenFeatureAPI.createIsolated();
        alone.setProviderAndWait(new BiatecFeatureProvider(options));
        until(() -> alone.getClient().getProviderState() == ProviderState.STALE);
        assertEquals("bye", alone.getClient().getStringValue("text", "code"));
        alone.shutdown();
    }

    /** A way to the edge that the test can cut. */
    private static final class Relay implements AutoCloseable {
        private final ServerSocket server;
        private final List<Socket> sockets = new CopyOnWriteArrayList<>();

        Relay(String host, int port) throws IOException {
            server = new ServerSocket(0);
            Threads.daemon("relay").newThread(() -> {
                try {
                    while (true) {
                        Socket client = server.accept();
                        Socket upstream = new Socket(host, port);
                        sockets.add(client);
                        sockets.add(upstream);
                        pipe(client, upstream);
                        pipe(upstream, client);
                    }
                } catch (IOException e) {
                    // Closed.
                }
            }).start();
        }

        private static void pipe(Socket from, Socket to) {
            Threads.daemon("relay-pipe").newThread(() -> {
                try {
                    from.getInputStream().transferTo(to.getOutputStream());
                } catch (IOException e) {
                    // Cut.
                }
            }).start();
        }

        int port() {
            return server.getLocalPort();
        }

        @Override
        public void close() throws IOException {
            server.close();
            for (Socket socket : sockets) {
                socket.close();
            }
        }
    }
}
