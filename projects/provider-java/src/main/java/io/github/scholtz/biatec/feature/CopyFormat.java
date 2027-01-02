package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** The identity and the content of a saved copy (docs/PROVIDERS.md, section 6). */
final class CopyFormat {
    private CopyFormat() {}

    /**
     * Tells which flags a copy holds: of which edge, project, key and domain. Only a hash is kept.
     *
     * @param domain {@code null} unless the provider is domain-scoped
     */
    static String id(String address, String project, String key, String domain) {
        List<Object> parts = new ArrayList<>();
        parts.add(address);
        parts.add(project == null ? "" : project);
        parts.add(Texts.sha256(Texts.trim(key)));
        if (domain != null) {
            parts.add(domain);
        }
        return Texts.sha256(Json.write(parts));
    }

    /** The members that a file and the body of a value in Redis share. */
    static Map<String, Object> content(Map<String, Object> first, Snapshot snapshot, long savedAt) {
        first.put("flags", snapshot.flags());
        if (snapshot.context() != null) {
            first.put("context", snapshot.context());
        }
        first.put("savedAt", savedAt);
        return first;
    }

    static Map<String, Object> members(String name, Object value) {
        Map<String, Object> map = new LinkedHashMap<>();
        map.put(name, value);
        return map;
    }

    /** The copy in this object, or {@code null} when it is of other flags or not as described. */
    @SuppressWarnings("unchecked")
    static CopyStore.Saved saved(JsonNode content, String id) {
        if (!content.path("id").asText().equals(id)
                || !content.path("flags").isTextual()
                || !content.path("savedAt").isNumber()
                || !content.path("savedAt").canConvertToLong()
                || content.path("savedAt").longValue() < 0) {
            return null;
        }
        JsonNode context = content.path("context");
        return new CopyStore.Saved(
                new Snapshot(
                        content.get("flags").textValue(),
                        context.isObject() ? (Map<String, Object>) Json.plain(context) : null),
                content.get("savedAt").longValue());
    }

    /** Whether the member {@code version} is 1. */
    static boolean version(JsonNode node) {
        return node.path("version").isNumber() && node.path("version").doubleValue() == 1;
    }
}
