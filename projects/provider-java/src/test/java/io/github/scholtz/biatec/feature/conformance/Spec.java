package io.github.scholtz.biatec.feature.conformance;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import dev.openfeature.sdk.Value;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** What the step definitions share. */
public final class Spec {
    public static final ObjectMapper JSON = new ObjectMapper();

    private Spec() {}

    public static JsonNode file(String path) {
        try {
            return JSON.readTree(Path.of("../../.conformance/openfeature/assets", path).toFile());
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }

    public static Value value(JsonNode node) {
        try {
            if (node.isNull()) {
                return new Value();
            }
            if (node.isBoolean()) {
                return new Value(node.booleanValue());
            }
            if (node.isTextual()) {
                return new Value(node.textValue());
            }
            if (node.isInt()) {
                return new Value(node.intValue());
            }
            if (node.isNumber()) {
                return new Value(node.doubleValue());
            }
            if (node.isArray()) {
                List<Value> list = new ArrayList<>();
                node.forEach(item -> list.add(value(item)));
                return new Value(list);
            }
            Map<String, Value> map = new LinkedHashMap<>();
            for (Iterator<Map.Entry<String, JsonNode>> i = node.fields(); i.hasNext(); ) {
                Map.Entry<String, JsonNode> entry = i.next();
                map.put(entry.getKey(), value(entry.getValue()));
            }
            return new Value(new dev.openfeature.sdk.ImmutableStructure(map));
        } catch (RuntimeException e) {
            throw e;
        }
    }

    /** The text of a step as a value of the type that it names. */
    public static Object typed(String type, String text) {
        String plain = text.replace("\\\"", "\"");
        switch (type.toLowerCase(java.util.Locale.ROOT)) {
            case "boolean":
                return Boolean.valueOf(plain);
            case "integer":
                // The Integer of Java has 32 bits; a larger whole number is a Long.
                long number = Long.parseLong(plain);
                if (number == (int) number) {
                    return Integer.valueOf((int) number);
                }
                return Long.valueOf(number);
            case "float":
                return Double.valueOf(plain);
            case "object":
                try {
                    return value(JSON.readTree(plain));
                } catch (IOException e) {
                    throw new UncheckedIOException(e);
                }
            default:
                return plain;
        }
    }

    /** A value of the SDK as JSON, to compare with what a step says. */
    public static JsonNode json(Object value) {
        if (!(value instanceof Value)) {
            return JSON.valueToTree(value);
        }
        Value wrapped = (Value) value;
        if (wrapped.isStructure()) {
            var node = JSON.createObjectNode();
            wrapped.asStructure().asUnmodifiableMap().forEach((name, member) -> node.set(name, json(member)));
            return node;
        }
        if (wrapped.isList()) {
            var node = JSON.createArrayNode();
            wrapped.asList().forEach(item -> node.add(json(item)));
            return node;
        }
        return JSON.valueToTree(wrapped.asObject());
    }

    /** Whether they are the same, numbers by their value. */
    public static boolean same(Object actual, Object expected) {
        return json(actual).equals(
                (a, b) -> a.equals(b) || a.isNumber() && b.isNumber() && a.doubleValue() == b.doubleValue() ? 0 : 1,
                json(expected));
    }
}
