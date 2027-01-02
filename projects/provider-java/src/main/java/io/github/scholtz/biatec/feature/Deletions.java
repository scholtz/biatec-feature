package io.github.scholtz.biatec.feature;

import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/**
 * The copies that have to be deleted, by name: none of them is used before it is gone. It is kept
 * outside the stores, because a provider that is started again, or another one of the process, has a
 * store of its own. A deletion is noted before it is tried, so that it also counts while it is under way.
 */
final class Deletions {
    private final Map<String, Object> pending = new ConcurrentHashMap<>();

    /** Notes that the copy has to go. */
    Object want(String name) {
        Object request = new Object();
        pending.put(name, request);
        return request;
    }

    /** The request that is open for this copy, or {@code null}. */
    Object of(String name) {
        return pending.get(name);
    }

    /** The copy of this request is gone or replaced. A request made since then stays. */
    void done(String name, Object request) {
        if (request != null) {
            pending.remove(name, request);
        }
    }
}
