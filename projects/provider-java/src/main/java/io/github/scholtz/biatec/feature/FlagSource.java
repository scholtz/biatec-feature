package io.github.scholtz.biatec.feature;

/** Where the flags come from. The provider takes this, so a test can pass its own. */
public interface FlagSource {
    /**
     * Delivers snapshots and failures until what is returned is closed. Does not block.
     *
     * @param listener gets what happens, from any thread, one call at a time
     * @return stops the delivery
     */
    Subscription watch(Listener listener);

    /** A delivery under way. */
    interface Subscription extends AutoCloseable {
        @Override
        void close();
    }

    /** What a source tells. */
    interface Listener {
        /** The flags, which replace those before. */
        void snapshot(Snapshot snapshot);

        /** The stream failed; the source goes on trying unless the failure is fatal. */
        void failure(Failure failure);
    }

    /** Why there are no flags for now. */
    final class Failure {
        private final boolean refused;
        private final boolean fatal;
        private final String message;

        private Failure(boolean refused, boolean fatal, String message) {
            this.refused = refused;
            this.fatal = fatal;
            this.message = message;
        }

        /** The edge cannot serve for now; a saved copy may be used. */
        public static Failure unreachable(String message) {
            return new Failure(false, false, message);
        }

        /** The edge answered and said no: the key is not valid, or the project is not known. */
        public static Failure refused(String message) {
            return new Failure(true, false, message);
        }

        /** Nothing will ever make it work, such as settings that cannot be used. */
        public static Failure fatal(String message) {
            return new Failure(true, true, message);
        }

        /** Whether the edge said no, or the settings can never work. */
        public boolean isRefused() {
            return refused;
        }

        /** Whether nothing will ever make it work. */
        public boolean isFatal() {
            return fatal;
        }

        /** What happened. */
        public String message() {
            return message;
        }
    }
}
