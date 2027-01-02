package io.github.scholtz.biatec.feature;

import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.HookContext;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import org.slf4j.LoggerFactory;

/**
 * Sends exposures and tracked events to the edge, {@code POST /v1/events} (docs/PROVIDERS.md, 8): at
 * least once, one request at a time, and never a metric before an exposure recorded before it.
 */
final class HttpEventCollector implements EventCollector {
    private static final int MAX_BATCH = 1000;
    private static final int MAX_QUEUE = 10_000;
    private static final double MAX_VALUE = 1e15;
    private static final int MAX_CONTEXT = 8192;
    private static final int MAX_FIELDS = 20;
    private static final int MAX_FIELD_NAME = 100;
    private static final int MAX_FIELD_DEPTH = 5;
    private static final int MAX_FIELD_BYTES = 2048;
    // The edge refuses 256 KiB.
    private static final int MAX_REQUEST = 200_000;
    // The edge checks each of them, and a request has a limit for that.
    private static final int MAX_CHECKED = 50;
    private static final int MAX_QUEUED_CONTEXTS = 1000;
    private static final int MAX_TRIES = 3;

    /** An event as it is sent, and its place in the order of recording. */
    private static final class Event {
        final long order;
        final String json;
        final boolean context;

        Event(long order, Map<String, Object> body) {
            this.order = order;
            this.json = Json.write(body);
            this.context = body.containsKey("context");
        }
    }

    private final URI endpoint;
    private final String authorization;
    private final Duration timeout;
    private final HttpClient http;
    private final ScheduledExecutorService timer;

    // Guarded by this.
    private final Deque<Event> exposures = new ArrayDeque<>();
    private final Deque<Event> metrics = new ArrayDeque<>();
    private final Set<String> seen = new HashSet<>();
    private final Map<String, Integer> tries = new HashMap<>();
    private int queuedContexts;
    private long sequence;

    /** Evaluations whose context was too large or unreadable, so that no exposure was sent. */
    final AtomicLong dropped = new AtomicLong();
    /** Tracked events that were sent without their custom fields, because those were beyond the limits. */
    final AtomicLong droppedFields = new AtomicLong();

    // One delivery at a time.
    private final Object delivery = new Object();

    HttpEventCollector(String url, String key, Duration flushInterval, Duration timeout) {
        this.endpoint = URI.create(url.replaceAll("/+$", "") + "/v1/events");
        this.authorization = "Bearer " + Texts.trim(key);
        this.timeout = timeout;
        this.http = HttpClient.newBuilder().connectTimeout(timeout).build();
        this.timer = Executors.newSingleThreadScheduledExecutor(Threads.daemon("biatec-events"));
        long interval = flushInterval.toMillis();
        timer.scheduleWithFixedDelay(this::flushOnTime, interval, interval, TimeUnit.MILLISECONDS);
    }

    @Override
    public void exposure(HookContext<Object> context, FlagEvaluationDetails<Object> details) {
        String targetingKey = context.getCtx().getTargetingKey();
        String variant = details.getVariant();
        if (variant == null || variant.isEmpty() || targetingKey == null || targetingKey.isEmpty()
                || !Texts.writable(variant) || !Texts.writable(targetingKey)) {
            return;
        }
        Map<String, Object> metadata = details.getFlagMetadata() == null
                ? Map.of()
                : details.getFlagMetadata().asUnmodifiableMap();
        // The edge has decided if the answer says so. In the process only that an experiment runs is
        // known, and the edge decides on the context that it gets here.
        Object experiment = metadata.get("experiment");
        boolean decided = experiment != null && !Boolean.FALSE.equals(experiment) && !"".equals(experiment);
        if (!decided && !Boolean.TRUE.equals(metadata.get("biatecExposure"))) {
            return;
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("flag", details.getFlagKey());
        body.put("variant", variant);
        body.put("targetingKey", targetingKey);
        // Reported once for each thing that is measured: a rollout measures every step anew.
        String base = Json.write(java.util.Arrays.asList(
                details.getFlagKey(), variant, targetingKey,
                String.valueOf(experiment != null ? experiment : metadata.get("biatecMeasurement"))));
        synchronized (this) {
            if (exposures.size() >= MAX_QUEUE) {
                return;
            }
            String id = base;
            if (!decided) {
                // Cheap checks first, because this runs for every evaluation.
                if (tries.getOrDefault(base, 0) >= MAX_TRIES || queuedContexts >= MAX_QUEUED_CONTEXTS) {
                    return;
                }
                String text = readable(context.getCtx());
                if (text == null) {
                    dropped.incrementAndGet();
                    return;
                }
                body.put("context", Values.plain(context.getCtx().asUnmodifiableMap()));
                // The edge decides on the context, so another context is another try, a few times.
                id = base + fingerprint(text);
            }
            if (seen.size() >= MAX_QUEUE) {
                seen.clear();
            }
            if (!seen.add(id)) {
                return;
            }
            if (!decided) {
                if (tries.size() >= MAX_QUEUE) {
                    tries.clear();
                }
                tries.merge(base, 1, Integer::sum);
                queuedContexts++;
            }
            exposures.add(new Event(sequence++, body));
        }
    }

    /** The context as JSON, or {@code null} when it is too large or the edge could not read it. */
    private static String readable(EvaluationContext context) {
        try {
            Map<String, Object> plain = Values.plain(context.asUnmodifiableMap());
            if (!within(plain, 1, Integer.MAX_VALUE, 64)) {
                return null;
            }
            String text = Json.write(plain);
            return Texts.utf8Length(text) <= MAX_CONTEXT ? text : null;
        } catch (RuntimeException e) {
            return null;
        }
    }

    private static int fingerprint(String text) {
        return text.hashCode();
    }

    /** Whether all names and texts can be read, names are short enough and it is not too deep. */
    private static boolean within(Object value, int depth, int maxName, int maxDepth) {
        if (value instanceof String) {
            return Texts.writable((String) value);
        }
        boolean list = value instanceof List;
        if (!list && !(value instanceof Map)) {
            return true;
        }
        if (depth > maxDepth) {
            return false;
        }
        if (list) {
            return ((List<?>) value).stream().allMatch(item -> within(item, depth + 1, maxName, maxDepth));
        }
        return ((Map<?, ?>) value).entrySet().stream().allMatch(member -> {
            String name = String.valueOf(member.getKey());
            return Texts.writable(name)
                    && (maxName == Integer.MAX_VALUE || Texts.utf8Length(name) <= maxName)
                    && within(member.getValue(), depth + 1, maxName, maxDepth);
        });
    }

    @Override
    public void track(String name, EvaluationContext context, double value, Map<String, Object> fields) {
        String targetingKey = context == null ? null : context.getTargetingKey();
        // The edge refuses a whole batch for one unreadable event.
        if (targetingKey == null || targetingKey.isEmpty() || !Texts.writable(targetingKey)
                || name == null || name.isEmpty() || !Texts.writable(name) || Texts.utf8Length(name) > 100
                || Double.isNaN(value) || Math.abs(value) > MAX_VALUE) {
            return;
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("name", name);
        body.put("targetingKey", targetingKey);
        body.put("value", value);
        if (fields != null && !fields.isEmpty()) {
            if (fits(fields)) {
                body.put("fields", fields);
            } else {
                droppedFields.incrementAndGet();
            }
        }
        synchronized (this) {
            if (metrics.size() < MAX_QUEUE) {
                metrics.add(new Event(sequence++, body));
            }
        }
    }

    private static boolean fits(Map<String, Object> fields) {
        try {
            return fields.size() <= MAX_FIELDS
                    && within(fields, 1, MAX_FIELD_NAME, MAX_FIELD_DEPTH)
                    && Texts.utf8Length(Json.write(fields)) <= MAX_FIELD_BYTES;
        } catch (RuntimeException e) {
            return false;
        }
    }

    /** A task of the timer that throws is not run again, so nothing gets out of it. */
    private void flushOnTime() {
        try {
            flush();
        } catch (RuntimeException | StackOverflowError e) {
            LoggerFactory.getLogger(BiatecFeatureProvider.class)
                    .warn("Biatec Feature: events were not delivered: {}", e.toString());
        }
    }

    /** Delivers what is queued. */
    void flush() {
        synchronized (delivery) {
            while (deliver()) {
                // The next request.
            }
        }
    }

    /** One request. Tells whether there is more to send right after it. */
    private boolean deliver() {
        List<Event> sentExposures = new ArrayList<>();
        List<Event> sentMetrics = new ArrayList<>();
        synchronized (this) {
            int[] room = {MAX_BATCH, MAX_REQUEST, MAX_CHECKED};
            take(exposures, sentExposures, room, Long.MAX_VALUE);
            // The edge counts what a person does after the exposure of that person. So a metric waits
            // until all exposures recorded before it are sent, with this request at the earliest.
            Event first = exposures.peekFirst();
            take(metrics, sentMetrics, room, first == null ? Long.MAX_VALUE : first.order);
            queuedContexts -= (int) sentExposures.stream().filter(e -> e.context).count();
        }
        if (sentExposures.isEmpty() && sentMetrics.isEmpty()) {
            return false;
        }
        String body = "{\"exposures\":" + join(sentExposures) + ",\"metrics\":" + join(sentMetrics) + "}";
        try {
            HttpRequest request = HttpRequest.newBuilder(endpoint)
                    .timeout(timeout)
                    .header("Content-Type", "application/json")
                    .header("Authorization", authorization)
                    .POST(HttpRequest.BodyPublishers.ofString(body, StandardCharsets.UTF_8))
                    .build();
            int status = http.send(request, HttpResponse.BodyHandlers.discarding()).statusCode();
            if (status < 500 && status != 429) {
                synchronized (this) {
                    return !exposures.isEmpty() || !metrics.isEmpty();
                }
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (Exception e) {
            // Network problem, handled below.
        }
        synchronized (this) {
            queuedContexts += (int) sentExposures.stream().filter(e -> e.context).count();
            for (int i = sentExposures.size() - 1; i >= 0; i--) {
                exposures.addFirst(sentExposures.get(i));
            }
            for (int i = sentMetrics.size() - 1; i >= 0; i--) {
                metrics.addFirst(sentMetrics.get(i));
            }
        }
        return false;
    }

    private static String join(List<Event> events) {
        StringBuilder out = new StringBuilder("[");
        for (Event event : events) {
            out.append(out.length() > 1 ? "," : "").append(event.json);
        }
        return out.append(']').toString();
    }

    /** Takes from the front as many as one request may have, recorded before {@code limit}. */
    private static void take(Deque<Event> queue, List<Event> taken, int[] room, long limit) {
        while (!queue.isEmpty() && room[0] > 0 && queue.peekFirst().order < limit) {
            Event event = queue.peekFirst();
            int size = Texts.utf8Length(event.json) + 1;
            int checked = event.context ? 1 : 0;
            // One event always fits, whatever its size.
            if ((room[1] < size || room[2] < checked) && !taken.isEmpty()) {
                return;
            }
            room[0]--;
            room[1] -= size;
            room[2] -= checked;
            taken.add(queue.pollFirst());
        }
    }

    @Override
    public void close() {
        timer.shutdown();
        flush();
    }
}
