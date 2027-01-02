package io.github.scholtz.biatec.feature;

import java.net.URI;
import java.time.Duration;
import java.util.Objects;

/** Where in Redis the copy of the flags is kept. */
public final class RedisOptions {
    private static final String PREFIX = "biatec:feature:copy:";
    private static final Duration TIMEOUT = Duration.ofSeconds(1);

    private final URI url;
    private final RedisCommands client;
    private final String prefix;
    private final Duration timeout;

    private RedisOptions(URI url, RedisCommands client, String prefix, Duration timeout) {
        this.url = url;
        this.client = client;
        this.prefix = prefix;
        this.timeout = timeout;
    }

    /**
     * A {@code redis://} or {@code rediss://} address. The provider connects with Jedis
     * ({@code redis.clients:jedis}), which the application adds to its dependencies.
     */
    public static RedisOptions url(String url) {
        return new RedisOptions(URI.create(url), null, PREFIX, TIMEOUT);
    }

    /** A client that the application has; the provider does not close it. */
    public static RedisOptions client(RedisCommands client) {
        return new RedisOptions(null, Objects.requireNonNull(client), PREFIX, TIMEOUT);
    }

    /** What the names of the keys in Redis begin with. Default {@code biatec:feature:copy:}. */
    public RedisOptions withPrefix(String prefix) {
        return new RedisOptions(url, client, Objects.requireNonNull(prefix), timeout);
    }

    /** How long the connection or one command may take. Default 1 s. */
    public RedisOptions withTimeout(Duration timeout) {
        return new RedisOptions(url, client, prefix, Objects.requireNonNull(timeout));
    }

    URI url() {
        return url;
    }

    RedisCommands client() {
        return client;
    }

    String prefix() {
        return prefix;
    }

    Duration timeout() {
        return timeout;
    }
}
