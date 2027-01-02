package io.github.scholtz.biatec.feature;

import java.util.concurrent.Executor;
import java.util.function.Consumer;

/**
 * Writes and deletes the copy one after the other, on an executor with one thread, so that an older
 * snapshot does not replace a newer one. What arrives while a write is under way replaces what was
 * waiting: there is never more than one operation under way and one waiting.
 */
final class CopyWriter {
    private final CopyStore store;
    private final Executor serial;
    private final Consumer<Exception> failed;
    private boolean clearing;
    private Snapshot next;
    private boolean scheduled;

    CopyWriter(CopyStore store, Executor serial, Consumer<Exception> failed) {
        this.store = store;
        this.serial = serial;
        this.failed = failed;
    }

    synchronized void write(Snapshot snapshot) {
        next = snapshot;
        schedule();
    }

    /** Deletes the copy, after a write that is under way, so that it does not bring the copy back. */
    synchronized void clear() {
        clearing = true;
        next = null;
        schedule();
    }

    private void schedule() {
        if (!scheduled) {
            scheduled = true;
            serial.execute(this::run);
        }
    }

    private void run() {
        boolean clear;
        Snapshot snapshot;
        synchronized (this) {
            clear = clearing;
            snapshot = next;
            scheduled = false;
            clearing = false;
            next = null;
        }
        try {
            if (clear) {
                store.clear();
            }
            if (snapshot != null) {
                store.write(snapshot);
            }
        } catch (Exception e) {
            failed.accept(e);
        }
    }
}
