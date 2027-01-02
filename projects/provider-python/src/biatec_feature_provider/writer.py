"""Writes and deletes the copy one after the other."""

import threading
from collections.abc import Callable

from . import _fork
from .copy_store import CopyStore
from .source import Snapshot


class CopyWriter:
    """What arrives while a write is under way replaces what was waiting: there is never more
    than one operation under way and one waiting, however slow the store is."""

    def __init__(
        self,
        store: CopyStore,
        failed: Callable[[Exception], None],
        after: threading.Event | None = None,
    ) -> None:
        self._store = store
        self._failed = failed
        self._lock = threading.Lock()
        self._clearing = False
        self._next: Snapshot | None = None
        self._scheduled = False
        if after is None:
            after = threading.Event()
            after.set()
        # Set when everything that was asked for so far is done.
        self.idle = after
        _fork.register(self)

    def _after_fork(self) -> None:
        # The threads that would write are in the parent, which does it.
        self._lock = threading.Lock()
        self._clearing, self._next, self._scheduled = False, None, False
        self.idle = threading.Event()
        self.idle.set()

    def write(self, snapshot: Snapshot) -> None:
        with self._lock:
            self._next = snapshot
            self._schedule()

    def clear(self) -> None:
        """Deletes the copy, after a write that is under way, so that it does not bring it back."""
        with self._lock:
            self._clearing = True
            self._next = None
            self._schedule()

    def _schedule(self) -> None:
        if self._scheduled:
            return
        self._scheduled = True
        before, done = self.idle, threading.Event()
        self.idle = done
        threading.Thread(target=self._run, args=(before, done), name="biatec-feature-copy", daemon=True).start()

    def _run(self, before: threading.Event, done: threading.Event) -> None:
        before.wait()
        with self._lock:
            clearing, snapshot = self._clearing, self._next
            self._clearing, self._next, self._scheduled = False, None, False
        try:
            if clearing:
                self._store.clear()
            if snapshot is not None:
                self._store.write(snapshot)
        except Exception as error:
            self._failed(error)
        finally:
            done.set()
