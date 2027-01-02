"""Exposure and tracking (docs/PROVIDERS.md, section 8)."""

import itertools
import json
import logging
import math
import threading
import urllib.error
import urllib.request
from collections import deque
from collections.abc import Callable, Mapping
from typing import Any, Protocol

from . import _fork
from ._values import plain

MAX_BATCH = 1000
MAX_QUEUE = 10_000
MAX_VALUE = 1e15
MAX_CONTEXT = 8192
MAX_FIELDS = 20
MAX_FIELD_NAME = 100
MAX_FIELD_DEPTH = 5
MAX_FIELD_BYTES = 2048
MAX_REQUEST = 200_000
MAX_CHECKED = 50
MAX_QUEUED_CONTEXTS = 1000
MAX_TRIES = 3

# Takes the address, the headers, the body and the time limit; returns the HTTP status.
Transport = Callable[[str, dict, bytes, float], int]


class Collector(Protocol):
    """Collects experiment data and delivers it in the background."""

    def exposure(self, flag: str, variant: str, context: Mapping[str, Any], metadata: Mapping[str, Any]) -> None: ...

    def track(self, name: str, targeting_key: str, value: float | None, fields: Mapping[str, Any] | None) -> None: ...

    def close(self) -> None:
        """Delivers what is left and stops."""
        ...


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        # The key does not follow a redirect to another address.
        return None


def send(url: str, headers: dict, body: bytes, timeout: float) -> int:
    request = urllib.request.Request(url, data=body, headers=headers, method="POST")
    try:
        with urllib.request.build_opener(_NoRedirect).open(request, timeout=timeout) as response:
            return response.status
    except urllib.error.HTTPError as error:
        error.close()
        return error.code


def _text(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def _size(value: Any) -> int:
    return len(_text(value).encode("utf-8"))


def _writable(text: str) -> bool:
    return "\0" not in text and not any("\ud800" <= char <= "\udfff" for char in text)


def _within(value: Any, depth: int) -> bool:
    if isinstance(value, str):
        return _writable(value)
    if not isinstance(value, (Mapping, list, tuple)):
        return True
    if depth > MAX_FIELD_DEPTH:
        return False
    if isinstance(value, Mapping):
        return all(
            isinstance(name, str)
            and _writable(name)
            and len(name.encode("utf-8")) <= MAX_FIELD_NAME
            and _within(item, depth + 1)
            for name, item in value.items()
        )
    return all(_within(item, depth + 1) for item in value)


def custom_fields(fields: Mapping[str, Any]) -> tuple[dict | None, bool]:
    """A copy of the custom fields as they are sent, or nothing; and whether they were refused."""
    try:
        if len(fields) == 0:
            return None, False
        # Checked first: a structure that is far too deep or circular must not be walked.
        if len(fields) > MAX_FIELDS or not _within(fields, 1):
            return None, True
        copy, _ = plain(fields)
        return (copy, False) if _size(copy) <= MAX_FIELD_BYTES else (None, True)
    except Exception:
        return None, True


class EventCollector:
    """Errors never reach the application; undelivered events are kept up to a limit."""

    def __init__(
        self,
        url: str,
        key: str,
        flush_interval: float = 5.0,
        timeout: float = 10.0,
        transport: Transport = send,
        logger: logging.Logger | None = None,
    ) -> None:
        self._url = f"{url.rstrip('/')}/v1/events"
        self._key = key
        self._timeout = timeout
        self._transport = transport
        self._logger = logger or logging.getLogger("biatec_feature_provider")
        self._lock = threading.Lock()
        # Deliveries one after the other: a metric must not overtake the exposure before it.
        self._delivering = threading.Lock()
        # Each entry is the order in which it was recorded and the event.
        self._exposures: deque[tuple[int, dict]] = deque()
        self._metrics: deque[tuple[int, dict]] = deque()
        self._sequence = itertools.count()
        self._seen: set[str] = set()
        self._tries: dict[str, int] = {}
        self._queued_contexts = 0
        # Evaluations whose context was too large or unreadable, so that no exposure was sent.
        self.dropped = 0
        # Tracked events that were sent without their custom fields, which were beyond the limits.
        self.dropped_fields = 0
        self._stopped = threading.Event()
        self._thread = threading.Thread(
            target=self._run, args=(flush_interval,), name="biatec-feature-events", daemon=True
        )
        self._thread.start()
        _fork.register(self)

    def _after_fork(self) -> None:
        # What is queued is delivered by the parent.
        self._lock = threading.Lock()
        self._delivering = threading.Lock()
        self._exposures.clear()
        self._metrics.clear()
        self._queued_contexts = 0

    def _run(self, interval: float) -> None:
        while not self._stopped.wait(interval):
            try:
                self.flush()
            except Exception:
                # Without this thread nothing would be delivered again.
                self._logger.exception("Biatec Feature: the delivery of events failed")

    def exposure(self, flag: str, variant: str, context: Mapping[str, Any], metadata: Mapping[str, Any]) -> None:
        targeting_key = context.get("targetingKey")
        if not variant or not targeting_key or not isinstance(targeting_key, str):
            return
        # The edge refuses a whole batch for one unreadable event.
        if not _writable(targeting_key) or not _writable(variant):
            self.dropped += 1
            return
        # The edge has decided if the answer says so. In the process only is known that an
        # experiment runs, and the edge decides on the context that it gets here.
        experiment = metadata.get("experiment")
        if not experiment and metadata.get("biatecExposure") is not True:
            return
        event: dict[str, Any] = {"flag": flag, "variant": variant, "targetingKey": targeting_key}
        measured = experiment if experiment is not None else metadata.get("biatecMeasurement")
        base = json.dumps([flag, variant, targeting_key, measured])
        with self._lock:
            identity = base
            if not experiment:
                # Cheap checks first, because this runs for every evaluation.
                if (
                    self._tries.get(base, 0) >= MAX_TRIES
                    or self._queued_contexts >= MAX_QUEUED_CONTEXTS
                    or len(self._exposures) >= MAX_QUEUE
                ):
                    return
                try:
                    attributes, _ = plain(context)
                    text = _text(attributes)
                    if len(text.encode("utf-8")) > MAX_CONTEXT:
                        raise ValueError("the context is too large")
                except Exception:
                    self.dropped += 1
                    return
                event["context"] = attributes
                identity = f"{base}{hash(text)}"
            # Not noted as reported when there is no room for it.
            if identity in self._seen or len(self._exposures) >= MAX_QUEUE:
                return
            if "context" in event:
                if len(self._tries) >= MAX_QUEUE:
                    self._tries.clear()
                self._tries[base] = self._tries.get(base, 0) + 1
            if len(self._seen) >= MAX_QUEUE:
                self._seen.clear()
            self._seen.add(identity)
            self._exposures.append((next(self._sequence), event))
            self._queued_contexts += "context" in event

    def track(self, name: str, targeting_key: str, value: float | None = None, fields: Mapping[str, Any] | None = None) -> None:
        value = 1 if value is None else value
        # The edge refuses a whole batch for one unreadable event.
        if (
            not isinstance(targeting_key, str)
            or not _writable(targeting_key)
            or not isinstance(name, str)
            or not name
            or not _writable(name)
            or len(name.encode("utf-8")) > 100
            or isinstance(value, bool)
            or not isinstance(value, (int, float))
            or not math.isfinite(value)
            or abs(value) > MAX_VALUE
        ):
            return
        event: dict[str, Any] = {"name": name, "targetingKey": targeting_key, "value": value}
        copy, refused = custom_fields(fields or {})
        if copy is not None:
            event["fields"] = copy
        with self._lock:
            self.dropped_fields += refused
            if len(self._metrics) < MAX_QUEUE:
                self._metrics.append((next(self._sequence), event))

    def _take(self, queue: deque, room: dict, limit: float = math.inf) -> list:
        """As many events from the front as one request may have, recorded before `limit`."""
        taken: list = []
        while queue and room["events"] > 0 and queue[0][0] < limit:
            event = queue[0][1]
            try:
                size = _size(event) + 1
            except Exception as error:
                # It could never be sent, and would keep the others from it.
                queue.popleft()
                self._queued_contexts -= "context" in event
                self._logger.warning("Biatec Feature: an event cannot be written and is dropped: %s", error)
                continue
            checked = 1 if "context" in event else 0
            # One event always fits, whatever its size.
            if taken and (room["bytes"] < size or room["checked"] < checked):
                break
            room["bytes"] -= size
            room["checked"] -= checked
            room["events"] -= 1
            taken.append(queue.popleft())
        return taken

    def _deliver(self) -> bool:
        """One request. Tells whether there is more to send right after it."""
        with self._lock:
            room = {"events": MAX_BATCH, "bytes": MAX_REQUEST, "checked": MAX_CHECKED}
            exposures = self._take(self._exposures, room)
            # A metric waits until all exposures that were recorded before it are sent.
            first = self._exposures[0][0] if self._exposures else math.inf
            metrics = self._take(self._metrics, room, first)
            contexts = sum("context" in event for _, event in exposures)
            self._queued_contexts -= contexts
        if not exposures and not metrics:
            return False
        try:
            body = _text(
                {"exposures": [event for _, event in exposures], "metrics": [event for _, event in metrics]}
            ).encode("utf-8")
        except ValueError as error:
            # Such a batch could never be sent.
            self._logger.warning("Biatec Feature: events cannot be written and are dropped: %s", error)
            return True
        try:
            headers = {"Content-Type": "application/json", "Authorization": f"Bearer {self._key}"}
            status = self._transport(self._url, headers, body, self._timeout)
            if status < 500 and status != 429:
                with self._lock:
                    return bool(self._exposures or self._metrics)
        except Exception as error:
            self._logger.debug("Biatec Feature: events were not delivered: %s", error)
        with self._lock:
            self._queued_contexts += contexts
            self._exposures.extendleft(reversed(exposures))
            self._metrics.extendleft(reversed(metrics))
        return False

    def flush(self) -> None:
        """Delivers what is queued."""
        with self._delivering:
            while self._deliver():
                pass

    def close(self) -> None:
        self._stopped.set()
        self.flush()
