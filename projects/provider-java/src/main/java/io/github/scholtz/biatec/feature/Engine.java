package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.core.JsonProcessingException;
import com.fasterxml.jackson.databind.JsonNode;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentLinkedDeque;
import java.util.concurrent.Semaphore;
import java.util.function.Supplier;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * The engine for a provider: one instance that takes the documents of the edge and tells what changed,
 * and as many for evaluations as there are processors, each loaded with the flags in use when needed.
 * An instance that trapped is dropped.
 */
final class Engine {
    private static final Logger LOG = LoggerFactory.getLogger(BiatecFeatureProvider.class);

    private static final class Worker {
        final WasmEngine wasm;
        FlagSet loaded;

        Worker(WasmEngine wasm) {
            this.wasm = wasm;
        }
    }

    private final Supplier<WasmEngine> instances;
    private final Semaphore permits;
    private final ConcurrentLinkedDeque<Worker> idle = new ConcurrentLinkedDeque<>();
    // Only the thread that loads uses these.
    private WasmEngine loader;
    private String last;
    private Set<String> invalid = Set.of();

    Engine() {
        this(WasmEngine::new, Math.max(1, Runtime.getRuntime().availableProcessors()));
    }

    Engine(Supplier<WasmEngine> instances, int parallel) {
        this.instances = instances;
        this.permits = new Semaphore(parallel);
    }

    /**
     * Takes a document.
     *
     * @return the keys of the flags that are new, gone or different
     * @throws IllegalArgumentException when it cannot be used; the flags before stay
     */
    synchronized List<String> load(String definition) {
        String answer;
        try {
            if (loader == null) {
                loader = instances.get();
                if (last != null) {
                    loader.load(last);
                }
            }
            answer = loader.load(definition);
        } catch (RuntimeException | StackOverflowError e) {
            loader = null;
            throw new IllegalArgumentException("the engine cannot load it: " + e, e);
        }
        JsonNode result = parse(answer);
        if (result.has("error")) {
            throw new IllegalArgumentException(result.path("error").path("message").asText());
        }
        last = definition;
        Set<String> unusable = new HashSet<>();
        result.path("invalid").fieldNames().forEachRemaining(unusable::add);
        invalid = unusable;
        result.path("invalid").fields().forEachRemaining(
                (Map.Entry<String, JsonNode> flag) -> LOG.warn(
                        "Biatec Feature: the flag {} cannot be used: {}", flag.getKey(), flag.getValue().asText()));
        List<String> changed = new ArrayList<>();
        result.path("changed").forEach(key -> changed.add(key.asText()));
        return changed;
    }

    /** The flags of the last document that the engine cannot use. */
    synchronized Set<String> invalid() {
        return invalid;
    }

    /** Forgets the flags, so that the next document is compared with none. */
    synchronized void forget() {
        loader = null;
        last = null;
        idle.clear();
    }

    /** The answer of the module to a request, evaluated with these flags. */
    JsonNode evaluate(FlagSet flags, String request) {
        permits.acquireUninterruptibly();
        try {
            Worker worker = idle.pollFirst();
            if (worker == null) {
                worker = new Worker(instances.get());
            }
            String answer;
            try {
                if (worker.loaded != flags) {
                    // Broken until this succeeds: an instance that refuses the flags is dropped.
                    if (parse(worker.wasm.load(flags.definition)).has("error")) {
                        throw new IllegalStateException("an instance of the engine did not load the flags");
                    }
                    worker.loaded = flags;
                }
                answer = worker.wasm.evaluate(request);
            } catch (WasmEngine.TooLarge e) {
                idle.addFirst(worker);
                throw e;
            }
            // Not after a trap, which has left the method by now: that instance is gone.
            idle.addFirst(worker);
            return parse(answer);
        } finally {
            permits.release();
        }
    }

    private static JsonNode parse(String answer) {
        try {
            return Json.read(answer);
        } catch (JsonProcessingException e) {
            throw new IllegalStateException("the engine answered no JSON", e);
        }
    }
}
