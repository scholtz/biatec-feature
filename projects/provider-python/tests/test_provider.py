"""The states, events and evaluations of docs/PROVIDERS.md, sections 4 and 5, with fakes."""

import json
import logging
import threading
import time
from datetime import datetime, timezone

import pytest
from conftest import ON_OFF, Events, FakeCollector, FakeSource, FakeStore, document, make, saved, until
from openfeature.evaluation_context import EvaluationContext
from openfeature.exception import ErrorCode, GeneralError, ProviderFatalError
from openfeature.track import TrackingEventDetails

from biatec_feature_provider import CacheOptions, Failure, Snapshot

NOTHING = None
UNREACHABLE = Failure(False, "connection refused")


def test_starts_with_the_flags_of_the_edge():
    provider, _ = make()
    events = Events(provider)
    provider.initialize()
    assert events.names == ["READY"]
    assert provider.resolve_boolean_details("on", False).value is True


@pytest.mark.parametrize("first", [NOTHING, UNREACHABLE])
def test_fails_without_edge_and_copy(first):
    provider, _ = make(FakeSource(first), connect_timeout=0.05, store=FakeStore())
    events = Events(provider)
    started = time.monotonic()
    with pytest.raises(GeneralError, match="cannot be reached.*no usable copy"):
        provider.initialize()
    assert time.monotonic() - started >= 0.05
    assert events.names == ["ERROR"] and events[0][1].error_code == ErrorCode.GENERAL
    assert provider.resolve_boolean_details("on", False).error_code == ErrorCode.FLAG_NOT_FOUND
    # A second call says the same and starts nothing.
    with pytest.raises(GeneralError):
        provider.initialize()


def test_a_failed_start_recovers_when_the_edge_answers():
    provider, source = make(FakeSource(), connect_timeout=0.01)
    events = Events(provider)
    with pytest.raises(GeneralError):
        provider.initialize()
    source.send()
    assert events.names == ["ERROR", "READY", "CONFIGURATION_CHANGED"]
    assert events[2][1].flags_changed == ["on"]


def test_refused_at_the_start():
    store = FakeStore(saved())
    provider, _ = make(FakeSource(Failure(True, "revoked")), store=store)
    events = Events(provider)
    with pytest.raises(GeneralError, match="refuses this key: revoked"):
        provider.initialize()
    assert events.names == ["ERROR"]
    until(lambda: store.clears == 1)
    assert store.reads == 0


def test_settings_that_cannot_be_used_are_fatal():
    source = FakeSource(Failure(True, "bad key", fatal=True))
    provider, _ = make(source)
    events = Events(provider)
    with pytest.raises(ProviderFatalError):
        provider.initialize()
    assert events[0][1].error_code == ErrorCode.PROVIDER_FATAL
    assert source.stops >= 1
    source.send()
    source.fail()
    assert events.names == ["ERROR"]
    assert provider.resolve_boolean_details("on", False).error_code == ErrorCode.PROVIDER_FATAL


def test_not_ready_before_and_after():
    provider, _ = make()
    assert provider.resolve_boolean_details("on", False).error_code == ErrorCode.PROVIDER_NOT_READY
    provider.initialize()
    provider.shutdown()
    provider.shutdown()
    assert provider.resolve_string_details("on", "d").error_code == ErrorCode.PROVIDER_NOT_READY


@pytest.mark.parametrize("first", [NOTHING, UNREACHABLE])
def test_starts_from_the_copy(first):
    store = FakeStore(saved(context={"region": "eu"}))
    provider, source = make(FakeSource(first), store=store, connect_timeout=0.05)
    events = Events(provider)
    provider.initialize()
    assert events.names == ["READY"]
    # Without the SDK, the fallback announces it.
    until(lambda: events.names == ["READY", "STALE"])
    assert provider.resolve_boolean_details("on", False).value is True
    source.send()
    assert events.names == ["READY", "STALE", "READY"]
    # The copy says again that the edge confirmed it.
    until(lambda: len(store.writes) == 1)


def test_a_copy_that_is_too_old_or_from_the_future_is_not_used():
    for age in (120.0, -120.0):
        provider, _ = make(
            FakeSource(UNREACHABLE),
            store=FakeStore(saved(age=age)),
            connect_timeout=0.05,
            copy=__import__("biatec_feature_provider").DirectoryCopy(directory=".", max_age=60),
        )
        with pytest.raises(GeneralError):
            provider.initialize()


def test_a_copy_that_cannot_be_used_is_no_copy():
    store = FakeStore(saved("not json"))
    provider, _ = make(FakeSource(UNREACHABLE), store=store, connect_timeout=0.05)
    with pytest.raises(GeneralError):
        provider.initialize()
    # The early read found nothing, and is tried once more at the deadline.
    assert store.reads == 2


def test_a_store_that_raises_does_not_fail_more():
    store = FakeStore()
    store.read = lambda: 1 / 0
    provider, _ = make(FakeSource(), store=store, connect_timeout=0.01)
    with pytest.raises(GeneralError):
        provider.initialize()


def test_the_edge_wins_over_a_slow_copy():
    gate = threading.Event()
    store = FakeStore(saved(document({})))
    slow = store.read
    store.read = lambda: gate.wait(5) and slow()
    source = FakeSource(UNREACHABLE)
    provider, _ = make(source, store=store)
    events = Events(provider)
    threading.Timer(0.05, source.send).start()
    provider.initialize()
    gate.set()
    time.sleep(0.05)
    assert events.names == ["READY"]
    assert provider.resolve_boolean_details("on", False).value is True


def test_while_running():
    store = FakeStore()
    provider, source = make(store=store)
    events = Events(provider)
    provider.initialize()
    source.fail()
    source.fail()
    assert events.names == ["READY", "STALE"]
    assert provider.resolve_boolean_details("on", False).value is True
    source.send(document({"on": {**ON_OFF, "defaultVariant": "off"}}))
    assert events.names[-2:] == ["READY", "CONFIGURATION_CHANGED"]
    # The same again changes nothing.
    source.send(document({"on": {**ON_OFF, "defaultVariant": "off"}}))
    assert len(events) == 4
    source.fail(refused=True)
    source.fail(refused=True)
    assert events.names[-1] == "ERROR" and len(events) == 5
    assert provider.resolve_boolean_details("on", True).error_code == ErrorCode.FLAG_NOT_FOUND
    until(lambda: store.clears == 1)
    source.send()
    assert events.names[-2:] == ["READY", "CONFIGURATION_CHANGED"]


@pytest.mark.parametrize("text", ["nonsense", "[]", "{}", '{"flags": 3}'])
def test_what_cannot_be_read_changes_nothing(text, caplog):
    provider, source = make()
    events = Events(provider)
    provider.initialize()
    source.listener.snapshot(Snapshot(text))
    assert events.names == ["READY"]
    assert provider.resolve_boolean_details("on", False).value is True
    assert "cannot be read" in caplog.text


def test_a_flag_that_cannot_be_used_is_a_parse_error(caplog):
    text = document({"on": ON_OFF, "bad": {**ON_OFF, "targeting": {"nothing": []}}})
    provider, _ = make(FakeSource(Snapshot(text)))
    provider.initialize()
    assert provider.resolve_boolean_details("bad", False).error_code == ErrorCode.PARSE_ERROR
    assert "flag bad cannot be used" in caplog.text


def test_shutdown_while_starting():
    provider, _ = make(FakeSource(), connect_timeout=10)
    events = Events(provider)
    errors = []

    def start():
        try:
            provider.initialize()
        except GeneralError as error:
            errors.append(error)

    threads = [threading.Thread(target=start) for _ in range(2)]
    for thread in threads:
        thread.start()
    time.sleep(0.05)
    provider.shutdown()
    for thread in threads:
        thread.join(5)
    assert len(errors) == 2 and "closed" in errors[0].error_message
    assert events.names == ["ERROR"]


def test_a_source_that_cannot_start_leaves_nothing_running():
    source = FakeSource()
    source.watch = lambda listener: 1 / 0
    provider, _ = make(source)
    events = Events(provider)
    with pytest.raises(GeneralError):
        provider.initialize()
    assert events.names == ["ERROR"]
    assert provider.resolve_boolean_details("on", False).error_code == ErrorCode.PROVIDER_NOT_READY


def test_a_new_run_shares_nothing_and_ignores_the_one_before():
    source = FakeSource(Snapshot(document()))
    provider, _ = make(source)
    provider.initialize()
    old = source.listener
    provider.shutdown()
    events = Events(provider)
    provider.initialize()
    old.failure(Failure(True, "old"))
    old.snapshot(Snapshot(document({})))
    assert events.names == ["READY"] and source.watches == 2 and source.stops == 1
    assert provider.resolve_boolean_details("on", False).value is True


def test_the_copy_is_written_refreshed_and_the_store_left_open(monkeypatch):
    monkeypatch.setattr("biatec_feature_provider.provider.MIN_REFRESH", 0.01)
    store = FakeStore()
    provider, source = make(
        store=store, copy=__import__("biatec_feature_provider").DirectoryCopy(directory=".", refresh=0.02)
    )
    provider.initialize()
    until(lambda: len(store.writes) >= 3)
    store.fail_writes = True
    time.sleep(0.05)
    store.fail_writes = False
    provider.shutdown()
    assert store.closed == 0


def test_how_often_the_copy_is_written():
    directory = __import__("biatec_feature_provider").DirectoryCopy
    of = lambda **options: make(copy=directory(directory=".", **options))[0]._refresh_interval()
    assert of() == 300 and of(max_age=100) == 25 and of(max_age=1) == 1 and of(refresh=0.1) == 1


def test_only_the_latest_snapshot_waits_for_a_slow_store():
    store = FakeStore()
    store.gate.clear()
    provider, source = make(store=store, close_timeout=0.05)
    provider.initialize()
    time.sleep(0.05)
    for name in ("a", "b", "c"):
        source.send(document({name: ON_OFF}))
    started = time.monotonic()
    provider.shutdown()
    assert time.monotonic() - started < 2
    store.gate.set()
    until(lambda: len(store.writes) == 2)
    assert "c" in store.writes[1].flags


def test_options_that_cannot_be_used():
    with pytest.raises(ValueError):
        make(copy={"directory": "."})
    for wrong in (-1, 1.5, True, float("nan")):
        with pytest.raises(ValueError):
            CacheOptions(max=wrong)


# ---- evaluation

FLAGS = {
    "string": {"state": "ENABLED", "variants": {"a": "A"}, "defaultVariant": "a"},
    "integral": {"state": "ENABLED", "variants": {"a": 10.0}, "defaultVariant": "a"},
    "float": {"state": "ENABLED", "variants": {"a": 0.5}, "defaultVariant": "a"},
    "integer": {"state": "ENABLED", "variants": {"a": 3}, "defaultVariant": "a"},
    "object": {"state": "ENABLED", "variants": {"a": {"x": [1]}}, "defaultVariant": "a"},
    "off": {**ON_OFF, "state": "DISABLED"},
    "time": {**ON_OFF, "targeting": {"if": [{">": [{"var": "$flagd.timestamp"}, 0]}, "off", "on"]}},
    "date": {
        **ON_OFF,
        "defaultVariant": "off",
        "targeting": {"if": [{"==": [{"var": "at"}, "2027-01-02T15:04:05.000Z"]}, "on", None]},
    },
    "region": {**ON_OFF, "defaultVariant": "off", "targeting": {"if": [{"==": [{"var": "region"}, "eu"]}, "on", None]}},
}


def evaluating(context=None, **options):
    provider, source = make(FakeSource(Snapshot(document(FLAGS, metadata={"flagSetId": "shop"}), context)), **options)
    provider.initialize()
    return provider, source


def test_types_and_metadata():
    provider, _ = evaluating()
    integral = provider.resolve_integer_details("integral", 1)
    assert integral.value == 10 and type(integral.value) is int
    widened = provider.resolve_float_details("integer", 0.1)
    assert widened.value == 3.0 and type(widened.value) is float
    assert provider.resolve_integer_details("float", 1).error_code == ErrorCode.TYPE_MISMATCH
    assert provider.resolve_object_details("object", {}).value == {"x": [1]}
    assert integral.flag_metadata["flagSetId"] == "shop"
    assert len(integral.flag_metadata["version"]) == 16
    with pytest.raises(TypeError):
        integral.flag_metadata["version"] = "other"
    off = provider.resolve_boolean_details("off", False)
    assert (off.value, off.variant, off.reason, off.error_code) == (False, None, "DISABLED", None)


def test_dates_are_compared_as_text():
    provider, _ = evaluating()
    at = datetime(2027, 1, 2, 15, 4, 5, tzinfo=timezone.utc)
    assert provider.resolve_boolean_details("date", False, EvaluationContext(attributes={"at": at})).value is True


def test_an_evaluation_never_raises():
    provider, _ = evaluating(clock=lambda: float("nan"))
    details = provider.resolve_boolean_details("on", True)
    assert (details.value, details.error_code) == (True, ErrorCode.GENERAL)


def test_cache():
    provider, source = evaluating(cache=True)
    context = EvaluationContext("u", {"list": [1, {"a": None}]})
    assert provider.resolve_object_details("object", {}, context).reason == "STATIC"
    first = provider.resolve_object_details("object", {}, context)
    assert first.reason == "CACHED" and first.variant == "a"
    first.value["x"].append(2)
    assert provider.resolve_object_details("object", {}, context).value == {"x": [1]}
    # Not cached: the time, errors, disabled flags and what cannot be written faithfully.
    for _ in range(2):
        assert provider.resolve_boolean_details("time", True).reason == "TARGETING_MATCH"
        assert provider.resolve_boolean_details("off", True).reason == "DISABLED"
        assert provider.resolve_boolean_details("none", True).reason == "ERROR"
        odd = EvaluationContext(attributes={"n": float("inf")})
        assert provider.resolve_string_details("string", "", odd).reason == "STATIC"
        long = EvaluationContext(attributes={"n": "x" * 5000})
        assert provider.resolve_string_details("string", "", long).reason == "STATIC"
    source.send(document(FLAGS))
    assert provider.resolve_object_details("object", {}, context).reason == "STATIC"


def test_cache_is_bounded():
    for size, expected in ((1, "STATIC"), (0, "STATIC"), (2, "CACHED")):
        provider, _ = evaluating(cache=CacheOptions(max=size))
        provider.resolve_string_details("string", "")
        provider.resolve_integer_details("integer", 0)
        assert provider.resolve_string_details("string", "").reason == expected


# ---- exposure and tracking

MEASURED = {"flags": {"on": {**ON_OFF, "metadata": {"biatecExposure": True}}}}


def test_the_collector_gets_exposures_and_tracked_events():
    collector = FakeCollector()
    text = json.dumps(MEASURED)
    provider, _ = make(FakeSource(Snapshot(text, {"region": "eu", "targetingKey": "u"})), collector=lambda: collector)
    from openfeature import api

    api.set_provider_and_wait(provider)
    client = api.get_client()
    assert client.get_boolean_value("on", False, EvaluationContext("someone", {"plan": "pro"}))
    flag, variant, context, metadata = collector.exposures[0]
    # The values of the edge win, also the targeting key.
    assert (flag, variant, context) == ("on", "on", {"region": "eu", "targetingKey": "u", "plan": "pro"})
    client.track("purchase", EvaluationContext("u"), TrackingEventDetails(2, {"currency": "EUR"}))
    client.track("view", EvaluationContext("u"))
    client.track("nobody")
    assert collector.tracked == [("purchase", "u", 2, {"currency": "EUR"}), ("view", "u", None, None)]
    api.shutdown()
    assert collector.closed == 1


def test_a_collector_that_fails_disturbs_nothing():
    class Broken(FakeCollector):
        def exposure(self, *args):
            raise RuntimeError

        track = exposure

        def close(self):
            raise RuntimeError

    provider, _ = make(FakeSource(Snapshot(json.dumps(MEASURED))), collector=Broken)
    provider.initialize()
    details = provider.resolve_boolean_details("on", False)
    provider.get_provider_hooks()[0].after(
        type("C", (), {"evaluation_context": EvaluationContext("u")})(),
        details.to_flag_evaluation_details("on"),
        {},
    )
    provider.track("x", EvaluationContext("u"))
    provider.shutdown()


def test_without_url_it_says_so_once(caplog):
    provider, _ = make(FakeSource(Snapshot(json.dumps(MEASURED))))
    provider.initialize()
    details = provider.resolve_boolean_details("on", False).to_flag_evaluation_details("on")
    hook = provider.get_provider_hooks()[0]
    hook_context = type("C", (), {"evaluation_context": EvaluationContext("u")})()
    hook.after(hook_context, details, {})
    provider.track("x", EvaluationContext("u"))
    assert caplog.text.count("url is not set") == 1


def test_url_creates_a_collector():
    provider, _ = make(url="http://127.0.0.1:1", close_timeout=0.5)
    provider.initialize()
    assert provider._collector is not None
    provider.shutdown()


def test_the_metadata_cannot_be_changed():
    provider, _ = make()
    with pytest.raises(AttributeError):
        provider.get_metadata().name = "other"
    assert provider.get_metadata().name == "Biatec Feature"


def test_logs_go_to_the_given_logger(caplog):
    logger = logging.getLogger("application.flags")
    provider, source = make(logger=logger)
    provider.initialize()
    source.fail()
    assert [r.name for r in caplog.records if "cannot be reached" in r.message] == ["application.flags"]
