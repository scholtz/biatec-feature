package io.github.scholtz.biatec.feature.conformance.appendixb;

import static io.github.scholtz.biatec.feature.conformance.Spec.same;
import static io.github.scholtz.biatec.feature.conformance.Spec.typed;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.FlagEvaluationOptions;
import dev.openfeature.sdk.Hook;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.ThreadLocalTransactionContextPropagator;
import dev.openfeature.sdk.Value;
import io.cucumber.datatable.DataTable;
import io.cucumber.java.After;
import io.cucumber.java.AfterAll;
import io.cucumber.java.Before;
import io.cucumber.java.BeforeAll;
import io.cucumber.java.en.Given;
import io.cucumber.java.en.Then;
import io.cucumber.java.en.When;
import io.github.scholtz.biatec.feature.BiatecFeatureOptions;
import io.github.scholtz.biatec.feature.BiatecFeatureProvider;
import io.github.scholtz.biatec.feature.Edge;
import io.github.scholtz.biatec.feature.conformance.Spec;
import io.grpc.Status;
import java.time.Duration;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;

/** The suites of Appendix B, through the SDK and the Biatec provider. */
public class Steps {
    private static Edge edge;
    private static Edge refusing;
    private static Edge silent;

    private final OpenFeatureAPI api = OpenFeatureAPI.createIsolated();
    private Client client;
    // The context that reaches the provider, as a hook sees it after the before hooks.
    private EvaluationContext seen;
    private boolean cache;
    private final Map<String, Value> context = new LinkedHashMap<>();
    private final Map<String, Map<String, Value>> levels = new HashMap<>();
    private final Map<String, Object> calls = new HashMap<>();
    private final List<String> order = new ArrayList<>();
    private FlagEvaluationOptions options = FlagEvaluationOptions.builder().build();
    private FlagEvaluationDetails<?> details;
    private CompletableFuture<Void> pending;
    private String type;
    private String key;
    private Object fallback;
    private Object value;
    private Map<String, Value> original;
    private List<String> precedence;

    // The flags of the suite say targeting in CEL. These are the same rules in the language of flagd.
    private static ObjectNode testFlags() {
        String macrosoft = "{\"==\":[{\"var\":\"email\"},\"ballmer@macrosoft.com\"]}";
        Map<String, String> cel = Map.of(
                "email == 'ballmer@macrosoft.com' ? 'zero' : ''",
                "{\"if\":[" + macrosoft + ",\"zero\",null]}",
                "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''",
                "{\"if\":[{\"and\":[{\"!\":[{\"var\":\"customer\"}]}," + macrosoft
                        + ",{\">\":[{\"var\":\"age\"},10]}]},\"internal\",null]}");
        ObjectNode flags = Spec.JSON.createObjectNode();
        for (Iterator<Map.Entry<String, JsonNode>> i = Spec.file("gherkin/test-flags.json").fields(); i.hasNext(); ) {
            Map.Entry<String, JsonNode> entry = i.next();
            JsonNode source = entry.getValue();
            ObjectNode flag = flags.putObject(entry.getKey());
            flag.put("state", source.path("disabled").asBoolean() ? "DISABLED" : "ENABLED");
            flag.set("variants", source.get("variants"));
            if (source.hasNonNull("defaultVariant")) {
                flag.set("defaultVariant", source.get("defaultVariant"));
            }
            if (source.hasNonNull("contextEvaluator") && !source.get("contextEvaluator").asText().isEmpty()) {
                String rule = cel.get(source.get("contextEvaluator").asText());
                assertNotNull(rule, "no translation for the rule of " + entry.getKey());
                flag.set("targeting", parse(rule));
            }
            if (source.hasNonNull("flagMetadata")) {
                flag.set("metadata", source.get("flagMetadata"));
            }
        }
        // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
        flags.set("context-aware", parse("{\"state\":\"ENABLED\",\"variants\":{\"internal\":\"INTERNAL\",\"external\":\"EXTERNAL\"},"
                + "\"defaultVariant\":\"external\",\"targeting\":{\"if\":[{\"and\":[{\"==\":[{\"var\":\"fn\"},\"Sulisław\"]},"
                + "{\"==\":[{\"var\":\"ln\"},\"Świętopełk\"]},{\"==\":[{\"var\":\"age\"},29]},"
                + "{\"==\":[{\"var\":\"customer\"},\"false\"]}]},\"internal\",null]}}"));
        ObjectNode document = Spec.JSON.createObjectNode();
        document.set("flags", flags);
        return document;
    }

    private static JsonNode parse(String text) {
        try {
            return Spec.JSON.readTree(text);
        } catch (java.io.IOException e) {
            throw new java.io.UncheckedIOException(e);
        }
    }

    @BeforeAll
    public static void startEdges() {
        edge = new Edge(testFlags().toString());
        refusing = new Edge(null);
        refusing.refuse = Status.UNAUTHENTICATED.withDescription("the key is not valid");
        silent = new Edge(null);
    }

    @AfterAll
    public static void stopEdges() {
        edge.stop();
        refusing.stop();
        silent.stop();
    }

    @Before
    public void propagator() {
        api.setTransactionContextPropagator(new ThreadLocalTransactionContextPropagator());
    }

    // The cache is an option, off by default: only the scenarios that ask for CACHED have it.
    @Before("@reason-codes-cached")
    public void cached() {
        cache = true;
    }

    @After
    public void shutdown() {
        api.shutdown();
    }

    private void use(Edge to, BiatecFeatureOptions.Builder builder, boolean wait) {
        if (cache) {
            builder.cache();
        }
        BiatecFeatureProvider provider = new BiatecFeatureProvider(builder.build());
        client = api.getClient("suite");
        if (wait) {
            try {
                api.setProviderAndWait("suite", provider);
            } catch (dev.openfeature.sdk.exceptions.OpenFeatureError e) {
                // Some scenarios ask for a provider that fails.
            }
        } else {
            api.setProvider("suite", provider);
        }
    }

    @Given("^a stable provider(?: with retrievable context is registered)?$")
    public void stable() {
        use(edge, edge.options(), true);
    }

    @Given("a not ready provider")
    public void notReady() {
        // The edge accepts the stream and sends nothing.
        use(silent, silent.options().connectTimeout(Duration.ofSeconds(60)), false);
    }

    @Given("a error provider")
    public void error() {
        use(refusing, refusing.options(), true);
    }

    @Given("a stale provider")
    public void stale() {
        Edge own = new Edge(testFlags().toString());
        use(own, own.options(), true);
        own.stop();
        until(() -> "STALE".equals(client.getProviderState().name()));
    }

    // A key that no header can hold: the settings can never work, so the provider is FATAL.
    @Given("a fatal provider")
    public void fatal() {
        use(edge, BiatecFeatureOptions.builder(edge.address(), "a\nkey"), true);
    }

    private static void until(java.util.function.BooleanSupplier check) {
        long end = System.nanoTime() + 10_000_000_000L;
        while (!check.getAsBoolean()) {
            assertTrue(System.nanoTime() < end, "nothing happened within 10 s");
            try {
                Thread.sleep(5);
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
        }
    }

    @Then("the provider status should be {string}")
    public void status(String status) {
        until(() -> status.equals(client.getProviderState().name()));
    }

    // ---- typed flags, detailed evaluation

    @Given("^an? (\\w+)-flag with key \"(.*)\" and a fallback value \"(.*)\"$")
    public void flag(String type, String key, String fallback) {
        this.type = type.substring(0, 1).toUpperCase() + type.substring(1);
        this.key = key;
        this.fallback = typed(this.type, fallback);
    }

    @Given("a context containing a key {string}, with type {string} and with value {string}")
    public void contextValue(String name, String kind, String text) throws Exception {
        Object typed = typed(kind, text);
        context.put(name, typed instanceof Value ? (Value) typed : new Value(typed));
    }

    @Given("a context containing a key {string} with null value")
    public void contextNull(String name) {
        context.put(name, new Value());
    }

    @Given("an evaluation context with modifiable data")
    public void modifiable() {
        context.put("email", new Value("someone@example.com"));
        context.put("nested", Spec.value(parse("{\"a\":1}")));
        original = new LinkedHashMap<>(context);
    }

    private EvaluationContext context() {
        return new ImmutableContext(context);
    }

    private void evaluate() {
        switch (type) {
            case "Boolean":
                details = client.getBooleanDetails(key, (Boolean) fallback, context(), options);
                break;
            case "String":
                details = client.getStringDetails(key, (String) fallback, context(), options);
                break;
            case "Integer":
                details = client.getIntegerDetails(key, (Integer) fallback, context(), options);
                break;
            case "Float":
                details = client.getDoubleDetails(key, (Double) fallback, context(), options);
                break;
            default:
                details = client.getObjectDetails(key, (Value) fallback, context(), options);
        }
    }

    @When("the flag was evaluated with details")
    public void evaluated() {
        evaluate();
    }

    @When("the flag was evaluated with details asynchronously")
    public void evaluatedAsync() {
        pending = CompletableFuture.runAsync(this::evaluate);
    }

    @Then("the evaluation should complete without blocking")
    public void completes() throws Exception {
        pending.get(5, java.util.concurrent.TimeUnit.SECONDS);
        assertNotNull(details);
    }

    @Then("the resolved details value should be {string}")
    public void detailsValue(String expected) {
        assertTrue(same(details.getValue(), typed(type, expected)), String.valueOf(details.getValue()));
    }

    @Then("the reason should be {string}")
    public void reason(String reason) {
        assertEquals(reason, details.getReason());
    }

    @Then("the error-code should be {string}")
    public void errorCode(String code) {
        assertEquals(code, details.getErrorCode() == null ? "" : details.getErrorCode().name());
    }

    @Then("the variant should be {string}")
    public void variant(String variant) {
        assertEquals(variant, details.getVariant());
    }

    @Then("the flag key should be {string}")
    public void flagKey(String expected) {
        assertEquals(expected, details.getFlagKey());
    }

    @Then("the resolved metadata is empty")
    public void noMetadata() {
        assertTrue(details.getFlagMetadata().isEmpty(), details.getFlagMetadata().asUnmodifiableMap().toString());
    }

    @Then("the resolved metadata should contain")
    public void metadata(DataTable table) {
        for (Map<String, String> row : table.asMaps()) {
            Object actual = details.getFlagMetadata().asUnmodifiableMap().get(row.get("key"));
            assertTrue(same(actual, typed(row.get("metadata_type"), row.get("value"))), row.get("key") + " " + actual);
        }
    }

    @Then("the original evaluation context should remain unmodified")
    public void unmodified() {
        assertEquals(original, context);
    }

    @Then("the evaluation details should be immutable")
    public void immutable() {
        assertThrows(UnsupportedOperationException.class,
                () -> details.getFlagMetadata().asUnmodifiableMap().put("x", "y"));
    }

    // ---- hooks

    /** A hook that notes what each stage was given. */
    private Hook<Object> recorder(Map<String, Object> calls, List<String> order, String name) {
        return new Hook<Object>() {
            private void note(String stage, Object given) {
                order.add(name + ":" + stage);
                calls.put(stage, given);
            }

            @Override
            public Optional<EvaluationContext> before(HookContext<Object> context, Map<String, Object> hints) {
                note("before", context);
                return Optional.empty();
            }

            @Override
            public void after(HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
                note("after", details);
            }

            @Override
            public void error(HookContext<Object> context, Exception error, Map<String, Object> hints) {
                note("error", error);
            }

            @Override
            public void finallyAfter(HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
                note("finally", details);
            }
        };
    }

    @Given("evaluation options containing specific hooks")
    public void optionHooks() {
        options = FlagEvaluationOptions.builder()
                .hook(recorder(calls, order, "first"))
                .hook(recorder(new HashMap<>(), order, "second"))
                .build();
    }

    @When("the flag was evaluated with details using the evaluation options")
    public void evaluatedWithOptions() {
        evaluate();
    }

    @Then("the specified hooks should execute during evaluation")
    public void hooksRan() {
        assertTrue(order.contains("first:before") && order.contains("second:before"), order.toString());
    }

    @Then("the hook order should be maintained")
    public void hookOrder() {
        assertEquals(
                List.of("first:before", "second:before", "second:after", "first:after", "second:finally", "first:finally"),
                order);
    }

    @Given("a client with added hook")
    public void clientHook() {
        client.addHooks(recorder(calls, order, "client"));
    }

    @Then("the {string} hook should have been executed")
    public void executed(String stage) {
        assertTrue(calls.containsKey(stage), stage + " did not run");
    }

    @Then("^the \"(.*)\" hooks should be called with evaluation details$")
    public void calledWith(String stages, DataTable table) {
        for (String stage : stages.split(", ")) {
            FlagEvaluationDetails<?> given = (FlagEvaluationDetails<?>) calls.get(stage);
            assertNotNull(given, stage + " did not run");
            for (Map<String, String> row : table.asMaps()) {
                Object actual;
                switch (row.get("key")) {
                    case "flag_key":
                        actual = given.getFlagKey();
                        break;
                    case "value":
                        actual = given.getValue();
                        break;
                    case "variant":
                        actual = given.getVariant();
                        break;
                    case "reason":
                        actual = given.getReason();
                        break;
                    default:
                        actual = given.getErrorCode() == null ? null : given.getErrorCode().name();
                }
                if (row.get("value").equals("null")) {
                    assertNull(actual, stage + " " + row.get("key"));
                } else {
                    assertTrue(same(actual, typed(row.get("data_type"), row.get("value"))),
                            stage + " " + row.get("key") + " " + actual);
                }
            }
        }
    }

    // ---- the deprecated evaluation.feature

    private Object evaluateValue(String kind, String name, String text) {
        switch (kind) {
            case "boolean":
                return client.getBooleanValue(name, Boolean.valueOf(text));
            case "integer":
                return client.getIntegerValue(name, Integer.valueOf(text));
            case "float":
                return client.getDoubleValue(name, Double.valueOf(text));
            default:
                return client.getStringValue(name, text);
        }
    }

    private FlagEvaluationDetails<?> evaluateDetails(String kind, String name, String text) {
        switch (kind) {
            case "boolean":
                return client.getBooleanDetails(name, Boolean.valueOf(text));
            case "integer":
                return client.getIntegerDetails(name, Integer.valueOf(text));
            case "float":
                return client.getDoubleDetails(name, Double.valueOf(text));
            default:
                return client.getStringDetails(name, text);
        }
    }

    @When("^an? (boolean|string|integer|float) flag with key \"(.*)\" is evaluated with default value \"?(.*?)\"?$")
    public void plainEvaluation(String kind, String name, String text) {
        value = evaluateValue(kind, name, text);
    }

    @Then("^the resolved (boolean|string|integer|float) value should be \"?(.*?)\"?$")
    public void plainValue(String kind, String text) {
        assertTrue(same(value, typed(kind, text)), String.valueOf(value));
    }

    @When("an object flag with key {string} is evaluated with a null default value")
    public void objectValue(String name) {
        value = client.getObjectValue(name, new Value());
    }

    private static void assertFields(Object actual, String a, String b, String c, String show, String title, int page) {
        Map<String, Object> expected = Map.of(a, Boolean.valueOf(show), b, title, c, page);
        assertTrue(same(actual, expected), String.valueOf(actual));
    }

    @Then("^the resolved object value should be contain fields \"(\\w+)\", \"(\\w+)\", and \"(\\w+)\", with values \"(.*)\", \"(.*)\" and (\\d+), respectively$")
    public void objectFields(String a, String b, String c, String show, String title, int page) {
        assertFields(value, a, b, c, show, title, page);
    }

    @When("^an? (boolean|string|integer|float) flag with key \"(.*)\" is evaluated with details and default value \"?(.*?)\"?$")
    public void plainDetails(String kind, String name, String text) {
        details = evaluateDetails(kind, name, text);
    }

    @Then("^the resolved (boolean|string|integer|float) details value should be \"?(.*?)\"?, the variant should be \"(.*)\", and the reason should be \"(.*)\"$")
    public void plainDetailsAre(String kind, String text, String variant, String reason) {
        assertTrue(same(details.getValue(), typed(kind, text)), String.valueOf(details.getValue()));
        assertEquals(variant, details.getVariant());
        assertEquals(reason, details.getReason());
    }

    @When("an object flag with key {string} is evaluated with details and a null default value")
    public void objectDetails(String name) {
        details = client.getObjectDetails(name, new Value());
    }

    @Then("^the resolved object details value should be contain fields \"(\\w+)\", \"(\\w+)\", and \"(\\w+)\", with values \"(.*)\", \"(.*)\" and (\\d+), respectively$")
    public void objectDetailsFields(String a, String b, String c, String show, String title, int page) {
        assertFields(details.getValue(), a, b, c, show, title, page);
    }

    @Then("the variant should be {string}, and the reason should be {string}")
    public void variantAndReason(String variant, String reason) {
        assertEquals(variant, details.getVariant());
        assertEquals(reason, details.getReason());
    }

    @When("^context contains keys \"fn\", \"ln\", \"age\", \"customer\" with values \"(.*)\", \"(.*)\", (\\d+), \"(.*)\"$")
    public void contextKeys(String fn, String ln, int age, String customer) {
        context.put("fn", new Value(fn));
        context.put("ln", new Value(ln));
        context.put("age", new Value(age));
        context.put("customer", new Value(customer));
    }

    @When("a flag with key {string} is evaluated with default value {string}")
    public void stringWithContext(String name, String text) {
        key = name;
        fallback = text;
        value = client.getStringValue(name, text, context());
    }

    @Then("the resolved string response should be {string}")
    public void stringResponse(String expected) {
        assertEquals(expected, value);
    }

    @Then("the resolved flag value is {string} when the context is empty")
    public void emptyContext(String expected) {
        assertEquals(expected, client.getStringValue(key, (String) fallback, new ImmutableContext()));
    }

    @When("a non-existent string flag with key {string} is evaluated with details and a fallback value {string}")
    public void missing(String name, String text) {
        fallback = text;
        details = client.getStringDetails(name, text);
    }

    @When("a string flag with key {string} is evaluated as an integer, with details and a fallback value {int}")
    public void wrongType(String name, int number) {
        fallback = number;
        details = client.getIntegerDetails(name, number);
    }

    @Then("^the default (string|integer) value should be returned$")
    public void defaultReturned(String kind) {
        assertEquals(fallback, details.getValue());
    }

    @Then("^the reason should indicate an error and the error code should indicate .* with \"(.*)\"$")
    public void errorReason(String code) {
        assertEquals("ERROR", details.getReason());
        assertEquals(code, details.getErrorCode().name());
    }

    // ---- context merging

    @Given("A table with levels of increasing precedence")
    public void levels(DataTable table) {
        precedence = table.asList();
    }

    private void add(String level, String name, String text) {
        levels.computeIfAbsent(level, k -> new LinkedHashMap<>()).put(name, new Value(text));
    }

    @Given("A context entry with key {string} and value {string} is added to the {string} level")
    public void entry(String name, String text, String level) {
        add(level, name, text);
    }

    @Given("Context entries for each level from API level down to the {string} level, with key {string} and value {string}")
    public void entries(String level, String name, String ignored) {
        // The value of each level is its name.
        for (String each : precedence.subList(0, precedence.indexOf(level) + 1)) {
            add(each, name, each);
        }
    }

    @When("Some flag was evaluated")
    public void someFlag() {
        if (levels.containsKey("API")) {
            api.setEvaluationContext(new ImmutableContext(levels.get("API")));
        }
        if (levels.containsKey("Client")) {
            client.setEvaluationContext(new ImmutableContext(levels.get("Client")));
        }
        if (levels.containsKey("Before Hooks")) {
            Map<String, Value> before = levels.get("Before Hooks");
            client.addHooks(new Hook<Object>() {
                @Override
                public Optional<EvaluationContext> before(HookContext<Object> context, Map<String, Object> hints) {
                    return Optional.of(new ImmutableContext(before));
                }
            });
        }
        if (levels.containsKey("Transaction")) {
            api.setTransactionContext(new ImmutableContext(levels.get("Transaction")));
        }
        api.addHooks(new Hook<Object>() {
            @Override
            public void after(HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
                seen = context.getCtx();
            }
        });
        client.getBooleanValue("boolean-flag", false,
                new ImmutableContext(levels.getOrDefault("Invocation", Map.of())));
    }

    @Then("The merged context contains an entry with key {string} and value {string}")
    public void merged(String name, String text) {
        assertEquals(text, seen.getValue(name).asString());
    }
}
