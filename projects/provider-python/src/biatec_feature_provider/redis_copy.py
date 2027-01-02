"""The saved copy in Redis, signed with the SDK key. The package `redis` is optional."""

import base64
import hashlib
import hmac
import json
import logging
import math
import threading
import time
import weakref
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from . import _fork
from ._values import compact_json, trim
from .copy_store import Deletions, Saved, content_of, saved_from
from .source import Snapshot

DEFAULT_PREFIX = "biatec:feature:copy:"


@dataclass(frozen=True, kw_only=True)
class RedisCopy:
    """Keeps the copy in Redis, by `url` or by a `client` of redis-py. Durations are seconds."""

    url: str | None = None
    # A client that you made. The provider does not close it.
    client: Any = None
    prefix: str = DEFAULT_PREFIX
    # The longest that the connection or one command may take.
    timeout: float = 1.0
    max_age: float | None = None
    refresh: float | None = None

    def __post_init__(self) -> None:
        if (self.url is None) == (self.client is None):
            raise ValueError("Redis needs either url or client")


class _Writes(Deletions):
    """The deletions of one Redis, and what is known of the writes to it.

    A write that took too long is abandoned, not stopped: it can still arrive, after the
    deletion of a refused copy.
    """

    def __init__(self) -> None:
        super().__init__()
        self._asked: dict[str, int] = {}
        # The writes under way, each with how often a deletion was asked for when it began.
        self._flights: dict[str, dict[threading.Event, int]] = {}
        # A write failed, and nobody knows whether Redis has it, or will.
        self.uncertain: set[str] = set()

    def _after_fork(self) -> None:
        super()._after_fork()
        self._flights = {}

    def want(self, name: str) -> object:
        with self._lock:
            self._asked[name] = self._asked.get(name, 0) + 1
        return super().want(name)

    def asked(self, name: str) -> int:
        """How often a deletion was asked for."""
        with self._lock:
            return self._asked.get(name, 0)

    def started(self, name: str) -> tuple[threading.Event, int]:
        flight = threading.Event()
        with self._lock:
            asked = self._asked.get(name, 0)
            self._flights.setdefault(name, {})[flight] = asked
        return flight, asked

    def ended(self, name: str, flight: threading.Event) -> None:
        with self._lock:
            self._flights.get(name, {}).pop(flight, None)
        flight.set()

    def done(self, name: str, request: object | None) -> None:
        # The note is kept while a write that began before a deletion was asked for is under way:
        # Redis may have that write already, although its answer has not come.
        with self._lock:
            asked = self._asked.get(name, 0)
            if any(before < asked for before in self._flights.get(name, {}).values()):
                return
        super().done(name, request)

    def wait(self, name: str, seconds: float) -> None:
        """Until the writes under way have returned, at most this long."""
        with self._lock:
            flights = list(self._flights.get(name, ()))
        deadline = time.monotonic() + seconds
        for flight in flights:
            flight.wait(max(0.0, deadline - time.monotonic()))


# For each Redis, which is the client of the application or an address.
_by_client: "weakref.WeakKeyDictionary[Any, _Writes]" = weakref.WeakKeyDictionary()
_by_url: dict[str, _Writes] = {}
_registry_lock = threading.Lock()


def _deletions_of(options: RedisCopy) -> _Writes:
    with _registry_lock:
        if options.client is not None:
            return _by_client.setdefault(options.client, _Writes())
        return _by_url.setdefault(options.url, _Writes())


def _within(run: Callable[[], Any], seconds: float) -> Any:
    """The answer of `run`, or a `TimeoutError`. What is too late goes on and is ignored."""
    done = threading.Event()
    outcome: list[Any] = [None, None]

    def call() -> None:
        try:
            outcome[0] = run()
        except Exception as error:
            outcome[1] = error
        done.set()

    threading.Thread(target=call, name="biatec-feature-redis", daemon=True).start()
    if not done.wait(seconds):
        raise TimeoutError(f"Redis did not answer within {seconds} s")
    if outcome[1] is not None:
        raise outcome[1]
    return outcome[0]


class RedisCopyStore:
    """The last flags in Redis. No failure of Redis reaches the application."""

    def __init__(
        self,
        options: RedisCopy,
        copy_id: str,
        key: str,
        clock: Callable[[], float] = time.time,
        logger: logging.Logger | None = None,
    ) -> None:
        self._options = options
        self._id = copy_id
        self.name = f"{options.prefix}{copy_id}"
        self._secret = trim(key).encode("utf-8", "surrogatepass")
        self._clock = clock
        self._logger = logger or logging.getLogger("biatec_feature_provider")
        self._deletions = _deletions_of(options)
        self._own: Any = None
        self._lock = threading.Lock()
        _fork.register(self)

    def _after_fork(self) -> None:
        # The connection is the one of the parent.
        self._lock = threading.Lock()
        self._own = None

    def _client(self) -> Any:
        if self._options.client is not None:
            return self._options.client
        with self._lock:
            if self._own is None:
                import redis
                from redis.backoff import NoBackoff
                from redis.retry import Retry

                self._own = redis.Redis.from_url(
                    self._options.url,
                    socket_timeout=self._options.timeout,
                    socket_connect_timeout=self._options.timeout,
                    retry=Retry(NoBackoff(), 0),
                )
            return self._own

    def _command(self, run: Callable[[Any], Any]) -> Any:
        client = self._client()
        # The connection and the command.
        return _within(lambda: run(client), self._options.timeout * (1 if self._options.client else 2))

    def _sign(self, body: str) -> str:
        return base64.b64encode(hmac.digest(self._secret, body.encode("utf-8"), hashlib.sha256)).decode("ascii")

    def read(self) -> Saved | None:
        try:
            wanted = self._deletions.of(self.name)
            if wanted is not None:
                self._command(lambda client: client.delete(self.name))
                self._deletions.done(self.name, wanted)
                return None
            text = self._command(lambda client: client.get(self.name))
            if text is None:
                return None
            value = json.loads(text)
            body, mac = value.get("body"), value.get("mac")
            if value.get("version") != 1 or not isinstance(body, str) or not isinstance(mac, str):
                return None
            if not hmac.compare_digest(self._sign(body).encode(), mac.encode()):
                self._logger.warning("Biatec Feature: the copy of the flags in Redis was not written with this key")
                return None
            return saved_from(json.loads(body), self._id)
        except Exception as error:
            self._logger.warning("Biatec Feature: the copy of the flags cannot be read from Redis: %s", error)
            return None

    def write(self, snapshot: Snapshot) -> None:
        body = compact_json(content_of(self._id, snapshot, self._clock()))
        value = compact_json({"version": 1, "body": body, "mac": self._sign(body)})
        max_age = self._options.max_age
        px = math.ceil(max_age * 1000) if max_age and math.isfinite(max_age) and max_age > 0 else None
        writes = self._deletions
        replaced = writes.of(self.name)
        flight, asked = writes.started(self.name)

        # On the thread of the command, which goes on when nobody waits for it any more.
        def set_and_check(client: Any) -> None:
            try:
                client.set(self.name, value, px=px)
            finally:
                # A deletion was asked for since the write began: it may have brought the copy back.
                wanted = writes.want(self.name) if writes.asked(self.name) != asked else None
                writes.ended(self.name, flight)
                if wanted is not None:
                    self._delete_again(client, wanted)

        try:
            self._command(set_and_check)
        except Exception:
            writes.uncertain.add(self.name)
            raise
        writes.done(self.name, replaced)

    def _delete_again(self, client: Any, wanted: object) -> None:
        try:
            client.delete(self.name)
            self._deletions.done(self.name, wanted)
        except Exception as error:
            # The note stays: deleted before the next read, and at the next refusal.
            self._logger.warning("Biatec Feature: the copy of the flags was not deleted from Redis: %s", error)

    def clear(self) -> None:
        wanted = self._deletions.want(self.name)
        # A write that is still under way would otherwise arrive after the deletion.
        self._deletions.wait(self.name, self._options.timeout)
        try:
            self._command(lambda client: client.delete(self.name))
            if self.name in self._deletions.uncertain:
                # Once more: Redis may have taken up the deletion before the write that it was late with.
                self._command(lambda client: client.delete(self.name))
                self._deletions.uncertain.discard(self.name)
            self._deletions.done(self.name, wanted)
        except Exception as error:
            self._logger.warning("Biatec Feature: the copy of the flags was not deleted from Redis: %s", error)

    def close(self) -> None:
        with self._lock:
            own, self._own = self._own, None
        if own is not None:
            try:
                own.close()
            except Exception as error:
                self._logger.debug("Biatec Feature: Redis: %s", error)
