package io.github.scholtz.biatec.feature;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CompletableFuture;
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
    private final List<CompletableFuture<Void>> waiting = new ArrayList<>();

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
    synchronized CompletableFuture<Void> clear() {
        clearing = true;
        next = null;
        CompletableFuture<Void> done = new CompletableFuture<>();
        waiting.add(done);
        schedule();
        return done;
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
        List<CompletableFuture<Void>> cleared;
        synchronized (this) {
            cleared = new ArrayList<>(waiting);
            waiting.clear();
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
        } finally {
            cleared.forEach(done -> done.complete(null));
        }
    }
}
