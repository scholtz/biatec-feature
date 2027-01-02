package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Answers of the engine in memory, the least recently used dropped first. */
final class EvaluationCache {
    // A longer context is rarely repeated, and would fill the memory.
    private static final int MAX_KEY = 4096;
    private static final int MAX_DEPTH = 32;

    private final Map<String, JsonNode> entries;

    EvaluationCache(int max) {
        this.entries = Collections.synchronizedMap(new LinkedHashMap<String, JsonNode>(16, 0.75f, true) {
            private static final long serialVersionUID = 1L;

            @Override
            protected boolean removeEldestEntry(Map.Entry<String, JsonNode> eldest) {
                return size() > max;
            }
        });
    }

    /** What an evaluation is kept under, or {@code null} if it cannot be kept. */
    String key(String type, String flag, Map<String, Object> context) {
        StringBuilder text = new StringBuilder();
        if (!canonical(context, text, 0)) {
            return null;
        }
        List<Object> key = new ArrayList<>();
        key.add(type);
        key.add(flag);
        key.add(text.toString());
        return Json.write(key);
    }

    /** The context with sorted keys; false as soon as it cannot be written faithfully or is too long. */
    private static boolean canonical(Object value, StringBuilder out, int depth) {
        if (out.length() > MAX_KEY) {
            return false;
        }
        if (value instanceof Map || value instanceof List) {
            if (depth >= MAX_DEPTH) {
                return false;
            }
            if (value instanceof List) {
                out.append('[');
                for (Object item : (List<?>) value) {
                    if (!canonical(item, out, depth + 1)) {
                        return false;
                    }
                    out.append(',');
                }
                out.append(']');
            } else {
                List<Map.Entry<?, ?>> members = new ArrayList<>(((Map<?, ?>) value).entrySet());
                members.sort((a, b) -> String.valueOf(a.getKey()).compareTo(String.valueOf(b.getKey())));
                out.append('{');
                for (Map.Entry<?, ?> member : members) {
                    String name = String.valueOf(member.getKey());
                    if (name.length() > MAX_KEY - out.length()) {
                        return false;
                    }
                    Json.string(name, out);
                    out.append(':');
                    if (!canonical(member.getValue(), out, depth + 1)) {
                        return false;
                    }
                    out.append(',');
                }
                out.append('}');
            }
        } else if (value instanceof String) {
            if (((String) value).length() > MAX_KEY - out.length()) {
                return false;
            }
            Json.string((String) value, out);
        } else if (value instanceof Number) {
            double number = ((Number) value).doubleValue();
            if (Double.isNaN(number) || Double.isInfinite(number)) {
                return false;
            }
            Json.number((Number) value, out);
        } else {
            out.append(value);
        }
        return out.length() <= MAX_KEY;
    }

    JsonNode get(String key) {
        return entries.get(key);
    }

    void put(String key, JsonNode answer) {
        entries.put(key, answer);
    }

    int size() {
        return entries.size();
    }
}
