"""The saved copy of the flags (docs/PROVIDERS.md, section 6): the interface and the directory."""

import hashlib
import json
import logging
import os
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Protocol

from . import _fork
from ._values import compact_json, trim
from .source import Snapshot


@dataclass(frozen=True)
class Saved:
    flags: str
    context: dict[str, Any] | None
    # Milliseconds since 1970 when the copy was saved.
    saved_at: float


class CopyStore(Protocol):
    def read(self) -> Saved | None:
        """The saved snapshot, or nothing if there is none or it cannot be used. Never raises."""
        ...

    def write(self, snapshot: Snapshot) -> None:
        """Saves the snapshot. Raises when it could not be saved."""
        ...

    def clear(self) -> None:
        """Deletes the copy. Never raises."""
        ...

    def close(self) -> None:
        """Releases what the store holds. The store may be used again. Never raises."""
        ...


@dataclass(frozen=True, kw_only=True)
class DirectoryCopy:
    """Keeps the copy in a directory. Durations are seconds."""

    directory: str | os.PathLike
    max_age: float | None = None
    refresh: float | None = None


def identity(address: str, project: str | None, key: str, domain: str | None = None) -> str:
    parts = [address, project or "", hashlib.sha256(trim(key).encode("utf-8", "surrogatepass")).hexdigest()]
    if domain is not None:
        parts.append(domain)
    return hashlib.sha256(compact_json(parts).encode("utf-8")).hexdigest()


def saved_from(content: Any, copy_id: str) -> Saved | None:
    """What a stored object holds, if it is as described."""
    if not isinstance(content, dict) or content.get("id") != copy_id:
        return None
    flags, saved_at = content.get("flags"), content.get("savedAt")
    if not isinstance(flags, str) or not isinstance(saved_at, (int, float)) or isinstance(saved_at, bool):
        return None
    # Also not infinite, not a number, or too large to compute with.
    if not -1e17 < saved_at < 1e17:
        return None
    context = content.get("context")
    return Saved(flags, context if isinstance(context, dict) else None, saved_at)


def content_of(copy_id: str, snapshot: Snapshot, now: float) -> dict[str, Any]:
    content: dict[str, Any] = {"id": copy_id, "flags": snapshot.flags}
    if snapshot.context is not None:
        content["context"] = snapshot.context
    content["savedAt"] = int(now * 1000)
    return content


class Deletions:
    """The copies that have to be deleted. None of them is used before it is gone.

    Kept outside of the stores: a provider that is started again, or another one of the
    process, has a store of its own.
    """

    def __init__(self) -> None:
        self._pending: dict[Any, object] = {}
        self._lock = threading.Lock()
        _fork.register(self)

    def _after_fork(self) -> None:
        self._lock = threading.Lock()

    def want(self, name: Any) -> object:
        request = object()
        with self._lock:
            self._pending[name] = request
        return request

    def of(self, name: Any) -> object | None:
        with self._lock:
            return self._pending.get(name)

    def done(self, name: Any, request: object | None) -> None:
        with self._lock:
            if request is not None and self._pending.get(name) is request:
                del self._pending[name]


_deletions = Deletions()


class DiskCopyStore:
    """The last flags in a file that only its owner can read."""

    def __init__(
        self,
        directory: str | os.PathLike,
        copy_id: str,
        clock: Callable[[], float] = time.time,
        logger: logging.Logger | None = None,
    ) -> None:
        self._directory = os.path.abspath(directory)
        self._id = copy_id
        self.path = os.path.join(self._directory, f"{copy_id[:24]}.json")
        self._clock = clock
        self._logger = logger or logging.getLogger("biatec_feature_provider")

    def _delete(self) -> None:
        try:
            os.remove(self.path)
        except FileNotFoundError:
            pass

    def read(self) -> Saved | None:
        try:
            # A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
            wanted = _deletions.of(self.path)
            if wanted is not None:
                self._delete()
                _deletions.done(self.path, wanted)
                return None
            with open(self.path, "rb") as file:
                info = os.fstat(file.fileno())
                # A file that somebody else put there is not ours. Windows has no owners in this sense.
                if hasattr(os, "getuid") and info.st_uid != os.getuid():
                    return None
                content = json.loads(file.read().decode("utf-8"))
            if not isinstance(content, dict) or content.get("version") != 1:
                return None
            return saved_from(content, self._id)
        except FileNotFoundError:
            return None
        except Exception as error:
            self._logger.warning("Biatec Feature: the copy of the flags cannot be read: %s", error)
            return None

    def write(self, snapshot: Snapshot) -> None:
        # A deletion that is asked for while this is written still counts.
        replaced = _deletions.of(self.path)
        os.makedirs(self._directory, mode=0o700, exist_ok=True)
        content = {"version": 1, **content_of(self._id, snapshot, self._clock())}
        # Written next to the file and renamed, so that nobody reads half of it.
        temporary = f"{self.path}.{os.getpid()}.{os.urandom(6).hex()}.tmp"
        try:
            descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with open(descriptor, "wb") as file:
                file.write(json.dumps(content, separators=(",", ":")).encode("utf-8"))
            os.chmod(temporary, 0o600)
            os.replace(temporary, self.path)
            _deletions.done(self.path, replaced)
        except BaseException:
            try:
                os.remove(temporary)
            except OSError:
                pass
            raise

    def clear(self) -> None:
        wanted = _deletions.want(self.path)
        try:
            self._delete()
            _deletions.done(self.path, wanted)
        except OSError as error:
            self._logger.warning("Biatec Feature: the copy of the flags was not deleted: %s", error)

    def close(self) -> None:
        pass
