package io.github.scholtz.biatec.feature;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.node.ArrayNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.jupiter.api.Test;

class EngineTest {
    private static String file(String path) throws Exception {
        return new String(Files.readAllBytes(Path.of(path)), StandardCharsets.UTF_8);
    }

    /** Numbers by their value: 3.0 is 3. */
    private static final Comparator<JsonNode> BY_VALUE = (a, b) -> a.equals(b)
            || a.isNumber() && b.isNumber() && a.decimalValue().compareTo(b.decimalValue()) == 0 ? 0 : 1;

    private static JsonNode comparable(String answer) throws Exception {
        ObjectNode node = (ObjectNode) Json.read(answer);
        node.remove("errorMessage");
        if (node.has("error")) {
            return node.objectNode().put("error", node.get("error").get("code").asText());
        }
        if (node.has("invalid")) {
            List<String> keys = new ArrayList<>();
            node.get("invalid").fieldNames().forEachRemaining(keys::add);
            keys.sort(null);
            ArrayNode sorted = node.putArray("invalid");
            keys.forEach(sorted::add);
        }
        return node;
    }

    /** The vectors that every host of the module runs (docs/ENGINE-WASM.md). */
    @Test
    void sharedVectors() throws Exception {
        String source = file("../engine-wasm/tests/vectors.json");
        JsonNode vectors = Json.read(source);
        assertEquals(1, vectors.get("abi").asInt());
        int cases = 0;
        for (JsonNode suite : vectors.get("suites")) {
            WasmEngine engine = new WasmEngine();
            int index = 0;
            for (JsonNode step : suite.get("steps")) {
                String answer;
                if (step.has("load")) {
                    answer = engine.load(step.get("load").toString());
                } else if (step.has("loadText")) {
                    answer = engine.load(step.get("loadText").textValue());
                } else if (step.has("evaluateText")) {
                    answer = engine.evaluate(step.get("evaluateText").textValue());
                } else {
                    assertTrue(step.has("evaluate"), "a step of another kind");
                    answer = engine.evaluate(step.get("evaluate").toString());
                }
                JsonNode actual = comparable(answer);
                assertTrue(step.get("expect").equals(BY_VALUE, actual),
                        suite.get("name").asText() + " #" + index + ": " + actual + " is not " + step.get("expect"));
                index++;
                cases++;
            }
        }
        assertTrue(cases > 50, String.valueOf(cases));
    }

    @Test
    void whatTheModuleRefuses() throws Exception {
        WasmEngine engine = new WasmEngine();
        assertEquals("PARSE_ERROR", Json.read(engine.load("")).get("error").get("code").asText());
        assertThrows(WasmEngine.TooLarge.class, () -> engine.load(" ".repeat(4 * 1024 * 1024 + 1)));
        assertNotNull(engine.load("{\"flags\":{}}"));
    }

    @Test
    void aDocumentThatCannotBeUsedKeepsTheOneBefore() {
        Engine engine = new Engine();
        assertEquals(7, engine.load(Fakes.FLAGS).size());
        assertThrows(IllegalArgumentException.class, () -> engine.load("[]"));
        assertEquals(List.of(), engine.load(Fakes.FLAGS));
        // An invalid flag is logged; the others work.
        assertEquals(8, engine.load("{\"flags\":{\"bad\":{\"state\":\"NO\"}}}").size());
        engine.forget();
        assertEquals(7, engine.load(Fakes.FLAGS).size());
    }

    private static FlagSet set(String definition) {
        return new FlagSet(definition, null, new ArrayList<>(), java.util.Set.of(), null);
    }

    @Test
    void anInstanceThatTrapsIsReplaced() {
        // The first instances have so little memory that a large context traps.
        AtomicInteger made = new AtomicInteger();
        Engine engine = new Engine(() -> made.incrementAndGet() <= 2 ? new WasmEngine(40) : new WasmEngine(), 1);
        engine.load(Fakes.FLAGS);
        String large = "{\"flag\":\"on\",\"now\":0,\"context\":{\"c\":[" + "{\"a\":1},".repeat(200_000) + "1]}}";
        FlagSet flags = set(Fakes.FLAGS);
        assertThrows(RuntimeException.class, () -> engine.evaluate(flags, large));
        assertThrows(RuntimeException.class, () -> engine.load("{\"flags\":{},\"x\":\"" + "y".repeat(2_000_000) + "\"}"));
        assertTrue(engine.evaluate(flags, "{\"flag\":\"on\",\"now\":0}").get("value").booleanValue());
        assertEquals(List.of(), engine.load(Fakes.FLAGS));
    }

    @Test
    void evaluatesFromManyThreadsWhileTheFlagsChange() {
        Engine engine = new Engine();
        engine.load(Fakes.FLAGS);
        FlagSet first = set(Fakes.FLAGS);
        FlagSet second = set("{\"flags\":{\"on\":" + Fakes.flag("{\"off\":false}", "off", null) + "}}");
        List<CompletableFuture<Void>> runs = new ArrayList<>();
        for (int thread = 0; thread < 8; thread++) {
            boolean one = thread % 2 == 0;
            runs.add(CompletableFuture.runAsync(() -> {
                for (int i = 0; i < 200; i++) {
                    JsonNode answer = engine.evaluate(one ? first : second, "{\"flag\":\"on\",\"now\":0}");
                    assertEquals(one, answer.get("value").booleanValue());
                }
            }));
        }
        runs.forEach(CompletableFuture::join);
    }
}
