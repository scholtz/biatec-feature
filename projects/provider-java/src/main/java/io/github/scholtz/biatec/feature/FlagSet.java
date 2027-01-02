package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.Collections;
import java.util.List;
import java.util.Set;

/**
 * One loaded set of flags: the document and what was read from it. It does not change, and its cache
 * goes with it, so that no answer of one set is given for another.
 */
final class FlagSet {
    final String definition;
    /** The values that the edge adds to every evaluation, or {@code null}. */
    final JsonNode context;
    final String version;
    final List<String> changed;
    private final Set<String> timed;
    /** {@code null} without a cache. */
    final EvaluationCache cache;

    FlagSet(String definition, JsonNode context, List<String> changed, Set<String> timed, EvaluationCache cache) {
        this.definition = definition;
        this.context = context;
        this.version = Texts.sha256(definition).substring(0, 16);
        this.changed = Collections.unmodifiableList(changed);
        this.timed = timed;
        this.cache = cache;
    }

    /** Whether the same context always gives the same answer, until other flags are loaded. */
    boolean cacheable(String flag) {
        return !timed.contains(flag);
    }
}
