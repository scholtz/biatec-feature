package io.github.scholtz.biatec.feature;

/** What is kept between two starts of the application. */
public interface CopyStore extends AutoCloseable {
    /** The saved copy, or {@code null} if there is none or it cannot be used. Never throws. */
    Saved read();

    /**
     * Saves the snapshot.
     *
     * @throws Exception when it could not be saved
     */
    void write(Snapshot snapshot) throws Exception;

    /** Deletes the copy. Never throws. */
    void clear();

    /** Releases what the store holds, such as a connection. The store may be used again. Never throws. */
    @Override
    default void close() {}

    /** A snapshot and when it was saved. */
    final class Saved {
        private final Snapshot snapshot;
        private final long savedAt;

        /**
         * @param snapshot the flags
         * @param savedAt milliseconds since 1970 when the copy was saved
         */
        public Saved(Snapshot snapshot, long savedAt) {
            this.snapshot = snapshot;
            this.savedAt = savedAt;
        }

        /** The flags. */
        public Snapshot snapshot() {
            return snapshot;
        }

        /** Milliseconds since 1970 when the copy was saved. */
        public long savedAt() {
            return savedAt;
        }
    }
}
