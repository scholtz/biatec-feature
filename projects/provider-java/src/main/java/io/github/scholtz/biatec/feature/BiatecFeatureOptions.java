package io.github.scholtz.biatec.feature;

import java.time.Duration;
import java.util.Objects;

/** The settings of {@link BiatecFeatureProvider}; see docs/PROVIDERS.md, section 2. */
public final class BiatecFeatureOptions {
    private final String address;
    private final String key;
    private final String project;
    private final boolean tls;
    private final byte[] rootCertificates;
    private final String url;
    private final Duration flushInterval;
    private final Duration closeTimeout;
    private final Duration connectTimeout;
    private final Duration backoff;
    private final Duration maxBackoff;
    private final CopyOptions copy;
    private final Integer cacheSize;
    private final boolean domainScoped;

    private BiatecFeatureOptions(Builder builder) {
        this.address = Objects.requireNonNull(builder.address, "address");
        this.key = Objects.requireNonNull(builder.key, "key");
        this.project = builder.project == null || builder.project.isEmpty() ? null : builder.project;
        this.tls = builder.tls;
        this.rootCertificates = builder.rootCertificates;
        this.url = builder.url == null || builder.url.isEmpty() ? null : builder.url;
        this.flushInterval = builder.flushInterval;
        this.closeTimeout = builder.closeTimeout;
        this.connectTimeout = builder.connectTimeout;
        this.backoff = builder.backoff;
        this.maxBackoff = builder.maxBackoff;
        this.copy = builder.copy;
        this.cacheSize = builder.cacheSize;
        this.domainScoped = builder.domainScoped;
    }

    /**
     * @param address {@code host:port} of the flagd sync port of the edge, usually 8013
     * @param key server SDK key
     */
    public static Builder builder(String address, String key) {
        return new Builder(address, key);
    }

    String address() {
        return address;
    }

    String key() {
        return key;
    }

    String project() {
        return project;
    }

    boolean tls() {
        return tls;
    }

    byte[] rootCertificates() {
        return rootCertificates;
    }

    String url() {
        return url;
    }

    Duration flushInterval() {
        return flushInterval;
    }

    Duration closeTimeout() {
        return closeTimeout;
    }

    Duration connectTimeout() {
        return connectTimeout;
    }

    Duration backoff() {
        return backoff;
    }

    Duration maxBackoff() {
        return maxBackoff;
    }

    CopyOptions copy() {
        return copy;
    }

    /** {@code null} without a cache. */
    Integer cacheSize() {
        return cacheSize;
    }

    boolean domainScoped() {
        return domainScoped;
    }

    /** Builds {@link BiatecFeatureOptions}. */
    public static final class Builder {
        private final String address;
        private final String key;
        private String project;
        private boolean tls;
        private byte[] rootCertificates;
        private String url;
        private Duration flushInterval = Duration.ofSeconds(5);
        private Duration closeTimeout = Duration.ofSeconds(5);
        private Duration connectTimeout = Duration.ofSeconds(2);
        private Duration backoff = Duration.ofMillis(500);
        private Duration maxBackoff = Duration.ofSeconds(30);
        private CopyOptions copy;
        private Integer cacheSize;
        private boolean domainScoped;

        private Builder(String address, String key) {
            this.address = address;
            this.key = key;
        }

        /** Name of the project, sent as a selector. Not needed when the key belongs to one. */
        public Builder project(String project) {
            this.project = project;
            return this;
        }

        /** TLS with the certificates that the Java runtime trusts (its trust store). */
        public Builder tls(boolean tls) {
            this.tls = tls;
            return this;
        }

        /** TLS with these root certificates (PEM). */
        public Builder tls(byte[] rootCertificates) {
            this.tls = true;
            this.rootCertificates = rootCertificates.clone();
            return this;
        }

        /**
         * Base address of the HTTP port of the edge, usually {@code http://…:8080}. With it the provider
         * reports exposures for experiments and delivers what {@code client.track()} records.
         */
        public Builder url(String url) {
            this.url = url;
            return this;
        }

        /** Between deliveries of events. Default 5 s. */
        public Builder flushInterval(Duration flushInterval) {
            this.flushInterval = positive(flushInterval, "flushInterval");
            return this;
        }

        /** Longest wait for the last events on shutdown. Default 5 s. */
        public Builder closeTimeout(Duration closeTimeout) {
            this.closeTimeout = Objects.requireNonNull(closeTimeout);
            return this;
        }

        /** How long a start waits for the edge before it turns to the saved copy, or fails. Default 2 s. */
        public Builder connectTimeout(Duration connectTimeout) {
            this.connectTimeout = Objects.requireNonNull(connectTimeout);
            return this;
        }

        /** Pause between connection attempts, which doubles up to the second. Default 500 ms and 30 s. */
        public Builder backoff(Duration backoff, Duration maxBackoff) {
            this.backoff = positive(backoff, "backoff");
            this.maxBackoff = positive(maxBackoff, "maxBackoff");
            return this;
        }

        /** Keeps the last flags. Without it nothing is written. */
        public Builder copy(CopyOptions copy) {
            this.copy = copy;
            return this;
        }

        /** Keeps results in memory until the flags change, at most 1000 of them. Off by default. */
        public Builder cache() {
            return cache(1000);
        }

        /** Keeps at most this many results in memory. */
        public Builder cache(int max) {
            if (max < 0) {
                throw new IllegalArgumentException("the size of the cache must be 0 or more");
            }
            this.cacheSize = max;
            return this;
        }

        /**
         * Declares the provider domain-scoped: it can be bound to one domain only, and the saved copy
         * belongs to that domain.
         */
        public Builder domainScoped(boolean domainScoped) {
            this.domainScoped = domainScoped;
            return this;
        }

        /** The settings. */
        public BiatecFeatureOptions build() {
            return new BiatecFeatureOptions(this);
        }

        private static Duration positive(Duration duration, String name) {
            if (duration.toMillis() < 1) {
                throw new IllegalArgumentException(name + " must be at least 1 ms");
            }
            return duration;
        }
    }
}
