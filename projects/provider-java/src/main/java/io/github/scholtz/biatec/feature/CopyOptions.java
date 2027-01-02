package io.github.scholtz.biatec.feature;

import java.nio.file.Path;
import java.time.Duration;
import java.util.Objects;

/**
 * Keeps the last flags, so that an application can start while the edge cannot be reached: in a
 * directory, or in Redis for containers without a disk. Only the application should be able to write there.
 */
public final class CopyOptions {
    private final Path directory;
    private final RedisOptions redis;
    private final Duration maxAge;
    private final Duration refresh;

    private CopyOptions(Path directory, RedisOptions redis, Duration maxAge, Duration refresh) {
        this.directory = directory;
        this.redis = redis;
        this.maxAge = maxAge;
        this.refresh = refresh;
    }

    /** A copy in a file of this directory. */
    public static CopyOptions directory(Path directory) {
        return new CopyOptions(Objects.requireNonNull(directory), null, null, null);
    }

    /** A copy in Redis. */
    public static CopyOptions redis(RedisOptions redis) {
        return new CopyOptions(null, Objects.requireNonNull(redis), null, null);
    }

    /** Older copies are not used. Without it a copy never expires. */
    public CopyOptions withMaxAge(Duration maxAge) {
        return new CopyOptions(directory, redis, maxAge, refresh);
    }

    /**
     * While the edge can be reached, the copy is written again this often (default: the smaller of five
     * minutes and a quarter of the maximal age), because the stream sends nothing when the flags do not change.
     */
    public CopyOptions withRefresh(Duration refresh) {
        return new CopyOptions(directory, redis, maxAge, refresh);
    }

    Path directory() {
        return directory;
    }

    RedisOptions redis() {
        return redis;
    }

    Duration maxAge() {
        return maxAge;
    }

    Duration refresh() {
        return refresh;
    }
}
