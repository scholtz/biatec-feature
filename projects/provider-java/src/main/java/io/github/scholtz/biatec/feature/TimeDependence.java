package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.Arrays;
import java.util.HashSet;
import java.util.Iterator;
import java.util.Map;
import java.util.Set;

/**
 * The flags whose targeting can answer differently for the same context: it reads the time, a name
 * that is only known when it runs, or uses an operator that is not known here (docs/PROVIDERS.md, 7).
 */
final class TimeDependence {
    private static final Set<String> PURE = new HashSet<>(Arrays.asList(
            "var", "missing", "missing_some", "if", "==", "===", "!=", "!==", "!", "!!", "or", "and", ">", ">=", "<",
            "<=", "max", "min", "+", "-", "*", "/", "%", "map", "filter", "reduce", "all", "none", "some", "merge", "in",
            "cat", "substr", "log", "starts_with", "ends_with", "sem_ver", "fractional", "resolve"));

    private TimeDependence() {}

    /** @param invalid flags that the engine cannot use, which are not looked at */
    static Set<String> flags(JsonNode definition, Set<String> invalid) {
        JsonNode evaluators = definition.path("$evaluators");
        Set<String> timed = new HashSet<>();
        // A reference is judged once: evaluators that use one another many times would take for ever.
        Map<String, Boolean> known = new java.util.HashMap<>();
        for (Iterator<Map.Entry<String, JsonNode>> i = definition.path("flags").fields(); i.hasNext(); ) {
            Map.Entry<String, JsonNode> flag = i.next();
            if (!invalid.contains(flag.getKey())
                    && flag.getValue().isObject()
                    && timed(flag.getValue().path("targeting"), evaluators, new HashSet<>(), known)) {
                timed.add(flag.getKey());
            }
        }
        return timed;
    }

    private static boolean fixed(JsonNode name) {
        if (name == null) {
            return false;
        }
        if (name.isNumber()) {
            return true;
        }
        String text = name.textValue();
        return text != null && !text.isEmpty() && (!text.startsWith("$flagd") || text.equals("$flagd.flagKey"));
    }

    private static boolean timed(JsonNode node, JsonNode evaluators, Set<String> path, Map<String, Boolean> known) {
        if (node.isArray()) {
            for (JsonNode item : node) {
                if (timed(item, evaluators, path, known)) {
                    return true;
                }
            }
            return false;
        }
        for (Iterator<Map.Entry<String, JsonNode>> i = node.fields(); i.hasNext(); ) {
            Map.Entry<String, JsonNode> entry = i.next();
            String operator = entry.getKey();
            JsonNode argument = entry.getValue();
            if (operator.equals("var")) {
                if (!fixed(argument.isArray() ? argument.get(0) : argument)) {
                    return true;
                }
                for (int item = 1; argument.isArray() && item < argument.size(); item++) {
                    if (timed(argument.get(item), evaluators, path, known)) {
                        return true;
                    }
                }
            } else if (operator.equals("$ref") && argument.isTextual()) {
                String name = argument.textValue();
                Boolean before = known.get(name);
                if (before != null) {
                    if (before) {
                        return true;
                    }
                } else if (evaluators.has(name) && path.add(name)) {
                    // A circle reads nothing by itself.
                    boolean result = timed(evaluators.get(name), evaluators, path, known);
                    path.remove(name);
                    known.put(name, result);
                    if (result) {
                        return true;
                    }
                }
            } else if (!PURE.contains(operator) || timed(argument, evaluators, path, known)) {
                return true;
            }
        }
        return false;
    }
}
