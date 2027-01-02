"""The provider: states, events and evaluation (docs/PROVIDERS.md, sections 4 and 5)."""

import logging
import threading
import time
from collections.abc import Callable
from typing import Any

from openfeature.evaluation_context import EvaluationContext
from openfeature.event import ProviderEventDetails
from openfeature.exception import ErrorCode, GeneralError, OpenFeatureError, ProviderFatalError
from openfeature.flag_evaluation import FlagResolutionDetails, Reason
from openfeature.hook import Hook
from openfeature.provider import AbstractProvider, Metadata
from openfeature.track import TrackingEventDetails

from . import _fork
from ._values import FrozenDict, plain, trim
from .cache import CacheOptions, EvaluationCache, canonical
from .copy_store import CopyStore, DirectoryCopy, DiskCopyStore, Saved, identity
from .events import Collector, EventCollector
from .flags import Flags
from .redis_copy import RedisCopy, RedisCopyStore
from .source import Failure, FlagSource, GrpcSource, Snapshot
from .writer import CopyWriter

DEFAULT_REFRESH = 5 * 60.0
# Whatever the settings say, the copy is not written more often than this.
MIN_REFRESH = 1.0
FUTURE_TOLERANCE = 60.0
# When the SDK announces the start later than expected, or there is no SDK.
ANNOUNCE_FALLBACK = 0.5

_STARTING, _READY, _STALE, _ERROR, _FATAL = "starting", "ready", "stale", "error", "fatal"


class _ImmutableMetadata(Metadata):
    """Hooks see it, so it cannot be changed (specification 4.2.2.3)."""

    def __init__(self, name: str) -> None:
        object.__setattr__(self, "name", name)

    def __setattr__(self, name: str, value: Any) -> None:
        raise AttributeError("the metadata of the provider cannot be changed")


_METADATA = _ImmutableMetadata("Biatec Feature")


class _Run:
    """One initialization until its shutdown. Nothing is shared with the run before."""

    def __init__(self) -> None:
        self.closed = threading.Event()
        # Set when `initialize` of this run has returned or failed.
        self.started = threading.Event()
        self.error: OpenFeatureError | None = None
        self.stop_source: Callable[[], None] | None = None
        self.connection_failed = False
        # The read of the copy that is under way or done, and whether it found nothing.
        self.reading = False
        self.empty_reads = 0
        self.announced = False
        # The edge refused while starting, which deletes the copy.
        self.refused = False


class _ProviderHook(Hook):
    def __init__(self, provider: "BiatecFeatureProvider") -> None:
        self._provider = provider

    def before(self, hook_context, hints) -> EvaluationContext | None:
        # Values that the edge adds, such as the region, win over those of the application.
        values = self._provider._context
        if not values:
            return None
        attributes = dict(values)
        targeting_key = attributes.pop("targetingKey", None)
        return EvaluationContext(
            targeting_key if isinstance(targeting_key, str) else None, attributes
        )

    def after(self, hook_context, details, hints) -> None:
        self._provider._expose(hook_context.evaluation_context, details)


class BiatecFeatureProvider(AbstractProvider):
    """Evaluates flags in the process, with the flags that the edge sends.

    Durations are seconds. `source`, `store`, `collector` and `clock` replace the parts of
    the provider, for example in a test.
    """

    def __init__(
        self,
        address: str = "",
        key: str = "",
        *,
        project: str | None = None,
        tls: bool | bytes = False,
        url: str | None = None,
        flush_interval: float = 5.0,
        close_timeout: float = 5.0,
        connect_timeout: float = 2.0,
        backoff: float = 0.5,
        max_backoff: float = 30.0,
        copy: DirectoryCopy | RedisCopy | None = None,
        cache: bool | CacheOptions = False,
        domain_scoped: bool = False,
        domain: str | None = None,
        logger: logging.Logger | None = None,
        source: FlagSource | None = None,
        store: CopyStore | None = None,
        collector: Callable[[], Collector] | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        super().__init__()
        self._logger = logger or logging.getLogger("biatec_feature_provider")
        self._address, self._key, self._project = address, key, project
        self._connect_timeout = connect_timeout
        self._close_timeout = close_timeout
        if copy is not None and not isinstance(copy, (DirectoryCopy, RedisCopy)):
            raise ValueError("copy is a DirectoryCopy or a RedisCopy")
        self._copy = copy
        if cache is True:
            cache = CacheOptions()
        self._cache = EvaluationCache(cache) if isinstance(cache, CacheOptions) else None
        self.domain_scoped = domain_scoped
        self._domain_option = domain
        self._domain: str | None = None
        self._clock = clock
        self._source = source or GrpcSource(
            address, key, project, tls, backoff, max_backoff, logger=self._logger
        )
        self._given_store = store
        self._create_collector = collector
        if collector is None and url:
            self._create_collector = lambda: EventCollector(
                url, trim(key), flush_interval, logger=self._logger
            )
        self._collector: Collector | None = None
        self._warned_events = False
        self._hooks: list[Hook] = [_ProviderHook(self)]
        # Guards the state. Events are emitted while it is held, so that they come in order.
        self._changed = threading.Condition(threading.RLock())
        self._run: _Run | None = None
        self._announce_thread: int | None = None
        self._writer: CopyWriter | None = None
        self._store: CopyStore | None = None
        self._reset()
        _fork.register(self)

    def _after_fork(self) -> None:
        self._changed = threading.Condition(threading.RLock())

    # ---- state

    def _reset(self) -> None:
        self._phase = _STARTING
        self._flags = self._new_flags()
        self._context: dict[str, Any] = {}
        self._current: Snapshot | None = None
        self._last_saved: tuple | None = None
        self._announce_thread = None
        if self._cache:
            self._cache.clear()

    def _new_flags(self) -> Flags:
        return Flags(track_time=self._cache is not None)

    def _open_store(self) -> None:
        """A store and its writer for a run. The writes of the run before, if any, come first."""
        store = self._given_store
        if store is None and self._copy is not None:
            copy_id = identity(self._address, self._project, self._key, self._domain)
            if isinstance(self._copy, RedisCopy):
                store = RedisCopyStore(self._copy, copy_id, self._key, self._clock, self._logger)
            else:
                store = DiskCopyStore(self._copy.directory, copy_id, self._clock, self._logger)
        self._store = store

        def failed(error: Exception) -> None:
            self._last_saved = None
            self._logger.warning("Biatec Feature: the copy of the flags was not saved: %s", error)

        after = self._writer.idle if self._writer else None
        self._writer = CopyWriter(store, failed, after) if store else None

    def get_metadata(self) -> Metadata:
        # The first call on the thread of `initialize` after it returned is the SDK announcing
        # the provider as ready, after it took the status. What is said now comes after it.
        if self._announce_thread == threading.get_ident():
            self._announce_thread = None
            self._announce_later(self._run, 0.01)
        return _METADATA

    def get_provider_hooks(self) -> list[Hook]:
        return self._hooks

    def _announce_later(self, run: "_Run | None", delay: float) -> None:
        def announce() -> None:
            with self._changed:
                if run is None or run is not self._run or run.announced:
                    return
                run.announced = True
                if self._phase == _STALE:
                    self.emit_provider_stale(ProviderEventDetails(message="the flags are not current"))
                elif self._phase == _ERROR:
                    self.emit_provider_error(
                        ProviderEventDetails(message="the edge refuses", error_code=ErrorCode.GENERAL)
                    )

        timer = threading.Timer(delay, announce)
        timer.daemon = True
        timer.start()

    # ---- start and shutdown

    def initialize(self, evaluation_context: EvaluationContext | None = None, domain: str | None = None) -> None:
        with self._changed:
            run = self._run
            first = run is None
            if run is None:
                run = self._run = _Run()
                scope = (domain or self._domain_option) if self.domain_scoped else None
                self._domain = scope
                self._open_store()
                self._announce_thread = None
        if not first:
            run.started.wait()
            with self._changed:
                # A start that failed, and flags that arrived since: this one succeeds.
                if run.error and not (run is self._run and self._phase in (_READY, _STALE)):
                    raise run.error
                if run.error and self._phase == _STALE:
                    run.announced = False
                    self._announce_thread = threading.get_ident()
            return
        try:
            self._start(run)
        except Exception as error:
            run.error = (
                error if isinstance(error, OpenFeatureError) else GeneralError(f"the provider cannot start: {error}")
            )
            # Before the application may end: a refused copy must be gone at the next start.
            writer = self._writer
            if run.refused and writer:
                writer.idle.wait(self._close_timeout)
            with self._changed:
                # Not when another run has begun: its listeners would take it for their own.
                if self._run is run or self._run is None:
                    self.emit_provider_error(
                        ProviderEventDetails(
                            message=run.error.error_message, error_code=run.error.error_code
                        )
                    )
            raise run.error from None
        finally:
            run.started.set()
        with self._changed:
            if self._run is run:
                self.emit_provider_ready(ProviderEventDetails())
                self._announce_thread = threading.get_ident()
                if self._phase != _READY:
                    self._announce_later(run, ANNOUNCE_FALLBACK)

    def _start(self, run: "_Run") -> None:
        """Returns when there are flags, raises when there are none to start with."""
        with self._changed:
            if run.closed.is_set():
                raise GeneralError("the provider was closed")
            if self._collector is None and self._create_collector is not None:
                self._collector = self._create_collector()
        if self._store is not None:
            threading.Thread(target=self._refresh, args=(run,), name="biatec-feature-refresh", daemon=True).start()
        deadline = time.monotonic() + self._connect_timeout

        class Listener:
            def snapshot(_, snapshot: Snapshot) -> None:
                self._received(run, snapshot)

            def failure(_, failure: Failure) -> None:
                self._failed(run, failure)

        try:
            stop = self._source.watch(Listener())
        except Exception:
            # A source that cannot even start leaves nothing running.
            self.shutdown()
            raise
        with self._changed:
            run.stop_source = stop
            if run.closed.is_set() or self._phase == _FATAL:
                stop()
            while True:
                if run.closed.is_set():
                    raise GeneralError("the provider was closed")
                if self._phase in (_READY, _STALE):
                    return
                if run.error:
                    raise run.error
                late = time.monotonic() >= deadline
                if self._store is not None and not run.reading:
                    # A read that began early and found nothing is tried once more at the deadline.
                    if (run.empty_reads == 0 and (late or run.connection_failed)) or (run.empty_reads == 1 and late):
                        self._read_copy(run, self._store, early=not late)
                if late and not run.reading:
                    self._phase = _ERROR
                    raise GeneralError(
                        f"the edge cannot be reached within {self._connect_timeout} s"
                        + (", and there is no usable copy of the flags" if self._store else "")
                    )
                self._changed.wait(None if late else max(0.0, deadline - time.monotonic()))

    def _read_copy(self, run: "_Run", store: CopyStore, early: bool) -> None:
        """Starts from the saved flags. The edge may still answer, and then replaces them."""
        run.reading = True
        writes = self._writer.idle if self._writer else None

        def read() -> None:
            used = False
            try:
                # After the writes of a run that closed: it may have had to delete the copy.
                if writes:
                    writes.wait()
                saved = None if run.closed.is_set() else store.read()
                with self._changed:
                    if saved and self._run is run and self._phase == _STARTING:
                        used = self._use_copy(saved)
            except Exception as error:
                # Whatever is wrong with it, it is no copy.
                self._logger.warning("Biatec Feature: the copy of the flags cannot be read: %s", error)
            finally:
                # Always: `initialize` waits for this.
                with self._changed:
                    if not used:
                        # A read that started at the deadline is the last one.
                        run.empty_reads += 1 if early else 2
                    run.reading = False
                    self._changed.notify_all()

        threading.Thread(target=read, name="biatec-feature-read", daemon=True).start()

    def _use_copy(self, saved: Saved) -> bool:
        max_age = self._copy.max_age if self._copy else None
        age = self._clock() - saved.saved_at / 1000
        # A time in the future is a clock that went wrong, or a file that somebody made.
        if max_age is not None and not -FUTURE_TOLERANCE <= age <= max_age:
            self._logger.warning("Biatec Feature: the copy of the flags is too old to use")
            return False
        try:
            self._flags.load(saved.flags)
        except Exception as error:
            self._logger.warning("Biatec Feature: the copy of the flags cannot be used: %s", error)
            return False
        if self._cache:
            self._cache.clear()
        self._context = saved.context or {}
        self._last_saved = (saved.flags, saved.context)
        self._phase = _STALE
        self._logger.warning("Biatec Feature: starting with the copy of the flags")
        return True

    def shutdown(self) -> None:
        # Everything of this run is taken and reset before anything is waited for: the SDK does not
        # wait for a provider that it replaces, and may initialize it again at once.
        with self._changed:
            run, self._run = self._run, None
            collector, self._collector = self._collector, None
            store, writer = self._store, self._writer
            self._reset()
            if run is None:
                return
            run.closed.set()
            self._changed.notify_all()
            stop = run.stop_source
        if stop:
            stop()
        deadline = time.monotonic() + self._close_timeout
        waiting = []

        def close_store() -> None:
            writer.idle.wait()
            # A given store is the same for every run and is left open.
            if store is not self._given_store:
                store.close()

        def close_collector() -> None:
            try:
                collector.close()
            except Exception as error:
                self._logger.debug("Biatec Feature: events were not closed: %s", error)

        if writer is not None and store is not None:
            waiting.append(threading.Thread(target=close_store, daemon=True))
        if collector is not None:
            waiting.append(threading.Thread(target=close_collector, daemon=True))
        for thread in waiting:
            thread.start()
        # A server or a store that does not answer must not keep the application from stopping.
        for thread in waiting:
            thread.join(max(0.0, deadline - time.monotonic()))

    # ---- what the source says

    def _received(self, run: "_Run", snapshot: Snapshot) -> None:
        with self._changed:
            if self._run is not run or self._phase == _FATAL:
                return
            try:
                changed, invalid = self._flags.load(snapshot.flags)
            except Exception as error:
                # The flags before stay in use.
                self._logger.error("Biatec Feature: the flags that the edge sent cannot be read: %s", error)
                return
            for key, why in invalid.items():
                self._logger.warning("Biatec Feature: flag %s cannot be used: %s", key, why)
            if self._cache:
                self._cache.clear()
            self._context = snapshot.context or {}
            self._current = snapshot
            before = self._phase
            # After a start from the copy or an outage, the copy says again that the edge confirmed it.
            self._save(snapshot, before != _READY)
            self._phase = _READY
            # A failed start is over: flags that arrive now are a recovery.
            starting = before == _STARTING
            if not starting and before != _READY:
                self.emit_provider_ready(ProviderEventDetails(message="the edge can be reached again"))
            if not starting and changed:
                self.emit_provider_configuration_changed(ProviderEventDetails(flags_changed=changed))
            self._changed.notify_all()

    def _failed(self, run: "_Run", failure: Failure) -> None:
        with self._changed:
            if self._run is not run or self._phase == _FATAL:
                return
            self._logger.warning(
                "Biatec Feature: %s: %s",
                "the edge refuses" if failure.refused else "the edge cannot be reached",
                failure.message,
            )
            if failure.refused:
                # The key or the project is not valid, so the flags are not trusted.
                before = self._phase
                self._phase = _FATAL if failure.fatal else _ERROR
                if failure.fatal and run.stop_source:
                    run.stop_source()
                self._flags = self._new_flags()
                if self._cache:
                    self._cache.clear()
                self._context = {}
                self._current = None
                self._last_saved = None
                if self._writer:
                    self._writer.clear()
                if before == _STARTING:
                    run.refused = True
                    message = f"the edge refuses this key: {failure.message}"
                    run.error = ProviderFatalError(message) if failure.fatal else GeneralError(message)
                elif before != self._phase:
                    self.emit_provider_error(
                        ProviderEventDetails(
                            message=failure.message,
                            error_code=ErrorCode.PROVIDER_FATAL if failure.fatal else ErrorCode.GENERAL,
                        )
                    )
            elif self._phase == _STARTING:
                run.connection_failed = True
            elif self._phase == _READY:
                self._phase = _STALE
                self.emit_provider_stale(ProviderEventDetails(message=failure.message))
            self._changed.notify_all()

    # ---- the copy

    def _save(self, snapshot: Snapshot, always: bool = False) -> None:
        if self._writer is None:
            return
        fingerprint = (snapshot.flags, snapshot.context)
        if fingerprint == self._last_saved and not always:
            return
        self._last_saved = fingerprint
        self._writer.write(snapshot)

    def _refresh_interval(self) -> float:
        copy = self._copy
        refresh = copy.refresh if copy else None
        if refresh is None:
            max_age = copy.max_age if copy else None
            refresh = DEFAULT_REFRESH if max_age is None else min(DEFAULT_REFRESH, max_age / 4)
        return max(MIN_REFRESH, refresh)

    def _refresh(self, run: "_Run") -> None:
        """Written again while ready, so that the age of a copy is the time since the edge was there."""
        while not run.closed.wait(self._refresh_interval()):
            with self._changed:
                if self._run is run and self._phase == _READY and self._current:
                    self._save(self._current, True)

    # ---- evaluation

    def resolve_boolean_details(self, flag_key, default_value, evaluation_context=None):
        return self._resolve("boolean", flag_key, default_value, evaluation_context)

    def resolve_string_details(self, flag_key, default_value, evaluation_context=None):
        return self._resolve("string", flag_key, default_value, evaluation_context)

    def resolve_integer_details(self, flag_key, default_value, evaluation_context=None):
        return self._resolve("integer", flag_key, default_value, evaluation_context)

    def resolve_float_details(self, flag_key, default_value, evaluation_context=None):
        return self._resolve("float", flag_key, default_value, evaluation_context)

    def resolve_object_details(self, flag_key, default_value, evaluation_context=None):
        return self._resolve("object", flag_key, default_value, evaluation_context)

    def _resolve(self, kind: str, flag_key: str, default: Any, context: EvaluationContext | None) -> FlagResolutionDetails:
        def error(code: str, message: str | None) -> FlagResolutionDetails:
            return FlagResolutionDetails(
                default, error_code=ErrorCode(code), error_message=message, reason=Reason.ERROR
            )

        # The SDK answers these itself; a caller without it may not.
        phase = self._phase
        if phase == _STARTING:
            return error("PROVIDER_NOT_READY", "the provider is not initialized")
        if phase == _FATAL:
            return error("PROVIDER_FATAL", "the settings of the provider cannot be used")
        try:
            # Read before the flags: an answer of flags that are replaced meanwhile is not kept.
            generation = self._cache.generation if self._cache is not None else 0
            flags = self._flags
            values, faithful = self._flat(context)
            key = None
            if self._cache is not None and faithful and flags.cacheable(flag_key):
                text = canonical(values)
                if text is not None:
                    key = (kind, flag_key, text)
                    hit = self._cache.get(key)
                    if hit:
                        return hit
            answer = flags.evaluate(flag_key, kind, values, int(self._clock()))
            if "errorCode" in answer:
                return error(answer["errorCode"], answer.get("errorMessage"))
            value = answer.get("value", default)
            if "value" in answer:
                if kind == "integer":
                    value = int(value)
                elif kind == "float":
                    value = float(value)
            details = FlagResolutionDetails(
                value,
                reason=answer["reason"],
                variant=answer.get("variant"),
                flag_metadata=FrozenDict(answer.get("flagMetadata") or {}),
            )
            # Only an answer that the flag gave: the default of the caller is evaluated again.
            if key is not None and details.variant is not None and "value" in answer and details.reason != Reason.DISABLED:
                self._cache.set(key, details, generation)
            return details
        except Exception as failure:
            self._logger.debug("Biatec Feature: evaluation of %s failed: %s", flag_key, failure)
            return error("GENERAL", str(failure))

    @staticmethod
    def _flat(context: EvaluationContext | None) -> tuple[dict, bool]:
        """The context as the engine takes it, and whether nothing of it was lost."""
        if context is None:
            return {}, True
        values = dict(context.attributes or {})
        if context.targeting_key is not None:
            values["targetingKey"] = context.targeting_key
        return plain(values)

    # ---- exposure and tracking

    def _expose(self, context: EvaluationContext, details) -> None:
        metadata = details.flag_metadata or {}
        collector = self._collector
        if collector is None:
            if metadata.get("biatecExposure") is True:
                self._no_events()
            return
        if not details.variant or not (metadata.get("experiment") or metadata.get("biatecExposure") is True):
            return
        try:
            values = dict(context.attributes or {})
            if context.targeting_key is not None:
                values["targetingKey"] = context.targeting_key
            collector.exposure(details.flag_key, details.variant, values, metadata)
        except Exception as error:
            self._logger.debug("Biatec Feature: an exposure was not recorded: %s", error)

    def track(
        self,
        tracking_event_name: str,
        evaluation_context: EvaluationContext | None = None,
        tracking_event_details: TrackingEventDetails | None = None,
    ) -> None:
        collector = self._collector
        if collector is None:
            self._no_events()
            return
        targeting_key = evaluation_context.targeting_key if evaluation_context else None
        # Events without a targeting key belong to nobody and are left out.
        if not targeting_key:
            return
        details = tracking_event_details
        try:
            collector.track(
                tracking_event_name,
                targeting_key,
                details.value if details else None,
                details.attributes if details else None,
            )
        except Exception as error:
            self._logger.debug("Biatec Feature: an event was not recorded: %s", error)

    def _no_events(self) -> None:
        """Experiment data that goes nowhere is a mistake that nothing else would show. Said once."""
        if self._warned_events or self._create_collector:
            return
        self._warned_events = True
        self._logger.warning("Biatec Feature: exposures and tracked events are not sent, because url is not set")
