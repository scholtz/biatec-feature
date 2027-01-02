package io.github.scholtz.biatec.feature.conformance.tck;

import static io.github.scholtz.biatec.feature.conformance.Spec.same;
import static io.github.scholtz.biatec.feature.conformance.Spec.typed;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.EventDetails;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ProviderEvent;
import dev.openfeature.sdk.Value;
import io.cucumber.datatable.DataTable;
import io.cucumber.java.After;
import io.cucumber.java.AfterAll;
import io.cucumber.java.Before;
import io.cucumber.java.BeforeAll;
import io.cucumber.java.en.Given;
import io.cucumber.java.en.Then;
import io.cucumber.java.en.When;
import io.github.scholtz.biatec.feature.BiatecFeatureProvider;
import io.github.scholtz.biatec.feature.Edge;
import io.github.scholtz.biatec.feature.conformance.Spec;
import java.time.Duration;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.BooleanSupplier;

/**
 * The provider conformance suite of the specification (experimental). It checks the provider against an
 * edge that serves the canonical flags over the sync protocol, and that can be lost and changed.
 */
public class Steps {
    private static Edge edge;
    private static Edge gone;

    private final OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
    private BiatecFeatureProvider provider;
    private Client client;
    private final Map<String, List<EventDetails>> events = new HashMap<>();
    private final Map<String, Value> context = new LinkedHashMap<>();
    private final List<Exception> thrown = new ArrayList<>();
    private FlagEvaluationDetails<?> details;
    private String type;
    private String key;
    private Object fallback;
    private Object remembered;
    private long shutdownMs;

    private static ObjectNode canonical() {
        ObjectNode document = Spec.JSON.createObjectNode();
        document.set("flags", Spec.file("provider-tck/flags/canonical-flags.json").get("flags"));
        return document;
    }

    @BeforeAll
    public static void startEdges() {
        edge = new Edge(canonical().toString());
        // A port on which nothing listens.
        gone = new Edge(null);
        gone.stop();
    }

    @AfterAll
    public static void stopEdges() {
        edge.stop();
    }

    @Before
    public void restore() {
        edge.flags = canonical().toString();
    }

    @After
    public void shutdown() {
        api.shutdown();
        restoreConnection();
    }

    private boolean lost;

    private void restoreConnection() {
        if (lost) {
            edge.start();
            lost = false;
        }
    }

    private void use(BiatecFeatureProvider used) {
        provider = used;
        client = api.getClient("suite");
        try {
            api.setProviderAndWait("suite", used);
        } catch (dev.openfeature.sdk.exceptions.OpenFeatureError e) {
            // A provider that cannot start.
        }
    }

    @Given("a stable provider")
    public void stable() {
        use(new BiatecFeatureProvider(edge.options().build()));
    }

    @Given("a unavailable provider")
    public void unavailable() {
        use(new BiatecFeatureProvider(gone.options().connectTimeout(Duration.ofMillis(500)).build()));
    }

    private static void until(long millis, BooleanSupplier check) {
        long end = System.nanoTime() + millis * 1_000_000;
        while (!check.getAsBoolean()) {
            assertTrue(System.nanoTime() < end, "nothing happened within " + millis + " ms");
            try {
                Thread.sleep(5);
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
        }
    }

    // ---- events

    private static ProviderEvent event(String kind) {
        switch (kind) {
            case "ready":
                return ProviderEvent.PROVIDER_READY;
            case "stale":
                return ProviderEvent.PROVIDER_STALE;
            case "error":
                return ProviderEvent.PROVIDER_ERROR;
            default:
                return ProviderEvent.PROVIDER_CONFIGURATION_CHANGED;
        }
    }

    private List<EventDetails> seen(String kind) {
        return events.computeIfAbsent(kind, k -> new CopyOnWriteArrayList<>());
    }

    @Given("^an? (ready|stale|error|change) event handler$")
    public void handler(String kind) {
        List<EventDetails> list = seen(kind);
        client.on(event(kind), list::add);
    }

    @Then("^the (ready|stale|error|change) event handler should have been executed(?: within (\\d+)ms)?$")
    public void executed(String kind, Integer millis) {
        until(millis == null ? 5000 : millis, () -> !seen(kind).isEmpty());
    }

    @When("a ready event was fired")
    public void readyFired() {
        until(5000, () -> !seen("ready").isEmpty());
        seen("ready").clear();
    }

    @When("the connection is lost")
    public void lost() {
        edge.stop();
        lost = true;
    }

    @When("the connection is restored")
    public void restored() {
        seen("ready").clear();
        restoreConnection();
    }

    @Then("^the client should be in (\\w+) state$")
    public void state(String state) {
        until(5000, () -> client.getProviderState().name().equalsIgnoreCase(state));
    }

    @When("the flag was modified")
    public void modified() {
        ObjectNode document = canonical();
        ObjectNode flag = (ObjectNode) document.get("flags").get("changing-flag");
        String current = flag.get("defaultVariant").asText();
        for (Iterator<String> names = flag.get("variants").fieldNames(); names.hasNext(); ) {
            String name = names.next();
            if (!name.equals(current)) {
                flag.put("defaultVariant", name);
                break;
            }
        }
        edge.change(document.toString());
    }

    @Then("the flag should be part of the event payload")
    public void inPayload() {
        List<EventDetails> changes = seen("change");
        assertTrue(changes.get(changes.size() - 1).getFlagsChanged().contains(key));
    }

    // ---- evaluation

    @Given("^an? (\\w+)-flag with key \"(.*)\" and a default value \"(.*)\"$")
    public void flag(String type, String key, String fallback) {
        this.type = type;
        this.key = key;
        this.fallback = typed(type, fallback);
    }

    @Given("a context containing a targeting key with value {string}")
    public void targetingKey(String value) {
        context.put("targetingKey", new Value(value));
    }

    @When("the flag was evaluated with details")
    public void evaluated() {
        ImmutableContext merged = new ImmutableContext(context);
        try {
            switch (type) {
                case "Boolean":
                    details = client.getBooleanDetails(key, (Boolean) fallback, merged);
                    break;
                case "String":
                    details = client.getStringDetails(key, (String) fallback, merged);
                    break;
                case "Integer":
                    // The Integer accessor has no room for it; the SDK has one for Long as well.
                    details = key.equals("huge-integer-flag")
                            ? client.getLongDetails(key, ((Integer) fallback).longValue(), merged)
                            : client.getIntegerDetails(key, (Integer) fallback, merged);
                    break;
                case "Float":
                    details = client.getDoubleDetails(key, (Double) fallback, merged);
                    break;
                default:
                    details = client.getObjectDetails(key, (Value) fallback, merged);
            }
        } catch (Exception e) {
            thrown.add(e);
        }
    }

    @When("the resolved value is remembered")
    public void remember() {
        remembered = details.getValue();
    }

    @Then("the resolved details value should have changed")
    public void changed() {
        assertFalse(same(details.getValue(), remembered));
    }

    @Then("the resolved details value should be {string}")
    public void value(String expected) {
        assertTrue(same(details.getValue(), typed(type, expected)), String.valueOf(details.getValue()));
    }

    @Then("the resolved object value should contain")
    public void contains(DataTable table) {
        JsonNode actual = Spec.json(details.getValue());
        for (Map<String, String> row : table.asMaps()) {
            assertTrue(same(actual.get(row.get("key")), typed(row.get("type"), row.get("value"))), row.get("key"));
        }
    }

    @Then("the variant should be {string}")
    public void variant(String variant) {
        assertEquals(variant, details.getVariant());
    }

    @Then("the reason should be {string}")
    public void reason(String reason) {
        assertEquals(reason, details.getReason());
    }

    @Then("the error-code should be {string}")
    public void errorCode(String code) {
        assertEquals(code, details.getErrorCode() == null ? "" : details.getErrorCode().name());
    }

    @Then("the error message should be empty")
    public void noMessage() {
        assertTrue(details.getErrorMessage() == null || details.getErrorMessage().isEmpty(), details.getErrorMessage());
    }

    @Then("no exception should have been thrown")
    public void nothingThrown() {
        assertEquals(List.of(), thrown);
    }

    // ---- lifecycle and metadata

    @When("the provider is shut down")
    public void shutDown() {
        long started = System.nanoTime();
        try {
            provider.shutdown();
        } catch (Exception e) {
            thrown.add(e);
        }
        shutdownMs = (System.nanoTime() - started) / 1_000_000;
    }

    @When("the provider is initialized again")
    public void again() throws Exception {
        provider.initialize(new ImmutableContext());
    }

    @Then("the shutdown should have completed within {int}ms")
    public void within(int millis) {
        assertTrue(shutdownMs <= millis, shutdownMs + " ms");
    }

    @Then("the provider metadata name should not be empty")
    public void name() {
        assertFalse(provider.getMetadata().getName().isEmpty());
    }
}
