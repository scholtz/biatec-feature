package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.databind.JsonNode;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.time.Clock;
import java.time.Duration;
import java.util.Map;
import java.util.WeakHashMap;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * The last flags in Redis, for applications without a disk that outlives them. The name of the key tells
 * the edge, the project and the SDK key; only hashes of them are kept. The content is signed with the SDK
 * key, which is not in Redis, so that somebody who can only write to Redis cannot change the flags.
 * Every command has a time limit, and no failure of Redis reaches the application.
 */
final class RedisCopy implements CopyStore {
    private static final Logger LOG = LoggerFactory.getLogger(BiatecFeatureProvider.class);
    // For each Redis, which is the client of the application or an address.
    private static final Map<RedisCommands, Deletions> BY_CLIENT = new WeakHashMap<>();
    private static final Map<String, Deletions> BY_URL = new java.util.HashMap<>();

    private final RedisCommands client;
    private final RedisCommands shared;
    private final URI uri;
    private final Duration timeout;
    private final String id;
    private final String name;
    private final String key;
    private final Duration maxAge;
    private final Clock clock;
    private final Deletions deletions;
    private final ExecutorService commands = Executors.newCachedThreadPool(Threads.daemon("biatec-redis"));
    private JedisCommands own;

    RedisCopy(RedisOptions options, String id, String key, Duration maxAge, Clock clock) {
        this.shared = options.client();
        this.uri = options.url();
        this.client = shared;
        this.timeout = options.timeout();
        this.id = id;
        this.name = options.prefix() + id;
        this.key = key;
        this.maxAge = maxAge;
        this.clock = clock;
        this.deletions = deletionsOf(shared, uri);
    }

    private static synchronized Deletions deletionsOf(RedisCommands client, URI uri) {
        return client != null
                ? BY_CLIENT.computeIfAbsent(client, k -> new Deletions())
                : BY_URL.computeIfAbsent(uri.toString(), k -> new Deletions());
    }

    private synchronized RedisCommands client() {
        if (client != null) {
            return client;
        }
        if (own == null) {
            own = new JedisCommands(uri, Math.toIntExact(timeout.toMillis()));
        }
        return own;
    }

    private interface Command<T> {
        T run(RedisCommands client) throws Exception;
    }

    private <T> T command(Command<T> command) throws Exception {
        Callable<T> call = () -> command.run(client());
        Future<T> future = commands.submit(call);
        // A connection and a command, each with the limit.
        long limit = client != null ? timeout.toMillis() : 2 * timeout.toMillis();
        try {
            return future.get(limit, TimeUnit.MILLISECONDS);
        } catch (TimeoutException e) {
            future.cancel(true);
            throw new TimeoutException("Redis did not answer within " + limit + " ms");
        } catch (ExecutionException e) {
            Throwable cause = e.getCause();
            // Jedis is not on the classpath.
            if (cause instanceof NoClassDefFoundError) {
                throw new IllegalStateException("add redis.clients:jedis to use the copy in Redis", cause);
            }
            throw new IllegalStateException(cause.getMessage(), cause);
        }
    }

    @Override
    public Saved read() {
        try {
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
            Object wanted = deletions.of(name);
            if (wanted != null) {
                command(redis -> {
                    redis.del(name);
                    return null;
                });
                deletions.done(name, wanted);
                return null;
            }
            String text = command(redis -> redis.get(name));
            if (text == null) {
                return null;
            }
            JsonNode value = Json.read(text);
            if (!CopyFormat.version(value) || !value.path("body").isTextual() || !value.path("mac").isTextual()) {
                return null;
            }
            String body = value.get("body").textValue();
            byte[] expected = Texts.hmac(key, body).getBytes(StandardCharsets.UTF_8);
            byte[] given = value.get("mac").textValue().getBytes(StandardCharsets.UTF_8);
            if (!MessageDigest.isEqual(expected, given)) {
                LOG.warn("Biatec Feature: the copy of the flags in Redis was not written with this key");
                return null;
            }
            return CopyFormat.saved(Json.read(body), id);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        } catch (Exception e) {
            LOG.warn("Biatec Feature: the copy of the flags cannot be read from Redis: {}", e.getMessage());
            return null;
        }
    }

    @Override
    public void write(Snapshot snapshot) throws Exception {
        String body = Json.write(CopyFormat.content(CopyFormat.members("id", id), snapshot, clock.millis()));
        Map<String, Object> value = CopyFormat.members("version", 1);
        value.put("body", body);
        value.put("mac", Texts.hmac(key, body));
        String text = Json.write(value);
        long expire = maxAge == null || maxAge.toMillis() <= 0 ? 0 : maxAge.toMillis();
        // A deletion that is asked for while this is written still counts.
        Object replaced = deletions.of(name);
        command(redis -> {
            redis.set(name, text, expire);
            return null;
        });
        deletions.done(name, replaced);
    }

    @Override
    public void clear() {
        Object wanted = deletions.want(name);
        try {
            command(redis -> {
                redis.del(name);
                return null;
            });
            deletions.done(name, wanted);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (Exception e) {
            LOG.warn("Biatec Feature: the copy of the flags was not deleted from Redis: {}", e.getMessage());
        }
    }

    @Override
    public synchronized void close() {
        if (own != null) {
            own.close();
            own = null;
        }
    }
}
