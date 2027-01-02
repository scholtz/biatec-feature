package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.ImmutableStructure;
import dev.openfeature.sdk.Structure;
import dev.openfeature.sdk.Value;
import java.time.Instant;
import java.time.ZoneOffset;
import java.time.format.DateTimeFormatter;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Between the values of the OpenFeature SDK and those of JSON. */
final class Values {
    // Three digits of a fraction, always: date conditions compare texts.
    private static final DateTimeFormatter ISO =
            DateTimeFormatter.ofPattern("uuuu-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(ZoneOffset.UTC);

    private Values() {}

    static String date(Instant instant) {
        return ISO.format(instant);
    }

    /** A value of the SDK as maps, lists and plain values; dates as ISO 8601 text. */
    static Object plain(Value value) {
        return plain(value, 0);
    }

    private static Object plain(Value value, int depth) {
        if (depth > 256) {
            throw new IllegalArgumentException("too deep to be read");
        }
        if (value == null || value.isNull()) {
            return null;
        }
        if (value.isInstant()) {
            return date(value.asInstant());
        }
        if (value.isStructure()) {
            return structure(value.asStructure(), depth + 1);
        }
        if (value.isList()) {
            List<Object> list = new ArrayList<>();
            for (Value item : value.asList()) {
                list.add(plain(item, depth + 1));
            }
            return list;
        }
        return value.asObject();
    }

    private static Map<String, Object> structure(Structure structure, int depth) {
        Map<String, Object> map = new LinkedHashMap<>();
        for (Map.Entry<String, Value> entry : structure.asUnmodifiableMap().entrySet()) {
            map.put(entry.getKey(), plain(entry.getValue(), depth));
        }
        return map;
    }

    static Map<String, Object> plain(Map<String, Value> values) {
        Map<String, Object> map = new LinkedHashMap<>();
        for (Map.Entry<String, Value> entry : values.entrySet()) {
            map.put(entry.getKey(), plain(entry.getValue(), 1));
        }
        return map;
    }

    /** A value of the SDK from JSON. Whole numbers are integers, or longs, and others are doubles. */
    static Value value(JsonNode node) {
        if (node == null || node.isNull()) {
            return new Value();
        }
        if (node.isBoolean()) {
            return new Value(node.booleanValue());
        }
        if (node.isTextual()) {
            return new Value(node.textValue());
        }
        if (node.isNumber()) {
            if (node.isIntegralNumber() && node.canConvertToInt()) {
                return new Value(node.intValue());
            }
            if (node.isIntegralNumber() && node.canConvertToLong()) {
                return new Value(node.longValue());
            }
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
        return new Value(new ImmutableStructure(map));
    }

    /** An evaluation context with these members, for the values that the edge adds. */
    static ImmutableContext context(JsonNode object) {
        Map<String, Value> map = new LinkedHashMap<>();
        for (Iterator<Map.Entry<String, JsonNode>> i = object.fields(); i.hasNext(); ) {
            Map.Entry<String, JsonNode> entry = i.next();
            map.put(entry.getKey(), value(entry.getValue()));
        }
        return new ImmutableContext(map);
    }
}
