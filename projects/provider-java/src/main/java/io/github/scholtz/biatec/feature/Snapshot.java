package io.github.scholtz.biatec.feature;

import java.util.Collections;
import java.util.Map;
import java.util.Objects;

/** All flags of a project, in the format of flagd, and what the edge adds to every evaluation. */
public final class Snapshot {
    private final String flags;
    private final Map<String, Object> context;

    /**
     * @param flags the flagd document
     * @param context the values of the edge, or {@code null} without any
     */
    public Snapshot(String flags, Map<String, Object> context) {
        this.flags = Objects.requireNonNull(flags);
        this.context = context == null ? null : Collections.unmodifiableMap(context);
    }

    /** The flagd document. */
    public String flags() {
        return flags;
    }

    /** The values of the edge, or {@code null}. */
    public Map<String, Object> context() {
        return context;
    }

    @Override
    public boolean equals(Object other) {
        return other instanceof Snapshot
                && flags.equals(((Snapshot) other).flags)
                && Objects.equals(context, ((Snapshot) other).context);
    }

    @Override
    public int hashCode() {
        return Objects.hash(flags, context);
    }
}
