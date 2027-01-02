"""The provider with the OpenFeature SDK, and the helpers."""

import asyncio
import json
import threading

import pytest
from conftest import FakeSource, FakeStore, document, make, saved, until
from openfeature import api
from openfeature.event import ProviderEvent
from openfeature.hook import Hook
from openfeature.provider import ProviderStatus

from biatec_feature_provider import Failure, Snapshot, freeze_metadata, telemetry_hook


def handlers(client):
    seen = []
    for event in ProviderEvent:
        client.add_handler(event, lambda details, event=event: seen.append(event.name.removeprefix("PROVIDER_")))
    return seen


def test_a_start_from_the_copy_ends_stale():
    provider, source = make(FakeSource(Failure(False, "away")), store=FakeStore(saved()))
    client = api.get_client("shop")
    seen = handlers(client)
    # The handler of READY that the SDK runs at once for the provider it begins with.
    until(lambda: seen == ["READY"])
    seen.clear()
    api.set_provider_and_wait(provider, "shop")
    until(lambda: client.get_provider_status() == ProviderStatus.STALE)
    assert client.get_boolean_value("on", False) is True
    # The provider and the SDK both say ready (docs/PROVIDERS.md, section 4), then stale.
    until(lambda: sorted(seen) == ["READY", "READY", "STALE"])
    source.send()
    until(lambda: client.get_provider_status() == ProviderStatus.READY)


def test_a_refusal_before_the_sdk_announces_the_start_is_not_lost():
    provider, source = make()

    class Refused(Hook):
        pass

    original = provider.emit_provider_ready

    def ready_then_refused(details):
        original(details)
        threading.current_thread().refuse = True
        source.fail(refused=True)

    provider.emit_provider_ready = ready_then_refused
    api.set_provider_and_wait(provider)
    until(lambda: api.get_client().get_provider_status() == ProviderStatus.ERROR)


def test_setting_and_replacing_providers():
    first, source = make()
    api.set_provider_and_wait(first)
    client = api.get_client()
    assert client.get_integer_details("on", 1).error_code == "TYPE_MISMATCH"
    assert asyncio.run(client.get_boolean_value_async("on", False)) is True
    second, _ = make()
    api.set_provider_and_wait(second)
    until(lambda: source.stops == 1)


def test_telemetry_hook():
    events = []
    text = document(metadata={"flagSetId": "shop"})
    provider, _ = make(FakeSource(Snapshot(text)))
    api.set_provider_and_wait(provider)
    client = api.get_client()
    from openfeature.evaluation_context import EvaluationContext
    from openfeature.flag_evaluation import FlagEvaluationOptions

    context = EvaluationContext("user-1")
    emit = lambda name, attributes, body: events.append((name, attributes, body))
    client.get_boolean_value("on", False, context, FlagEvaluationOptions(hooks=[telemetry_hook(emit)]))
    options = FlagEvaluationOptions(hooks=[telemetry_hook(emit, exclude_value=True, exclude_context_id=True)])
    client.get_boolean_value("none", False, context, options)
    name, attributes, body = events[0]
    assert name == "feature_flag.evaluation"
    assert attributes["feature_flag.key"] == "on"
    assert attributes["feature_flag.context.id"] == "user-1"
    assert attributes["feature_flag.set.id"] == "shop"
    assert attributes["feature_flag.provider_name"] == "Biatec Feature"
    _, attributes, body = events[1]
    assert "feature_flag.context.id" not in attributes and "value" not in body
    assert attributes["error.type"] == "flag_not_found"
    broken = telemetry_hook(lambda *a: 1 / 0)
    client.get_boolean_value("on", False, context, FlagEvaluationOptions(hooks=[broken]))
    json.dumps(events[0])


def test_the_sdk_leaves_client_metadata_writable_and_the_helper_closes_it():
    seen = []

    class Look(Hook):
        def before(self, hook_context, hints):
            seen.append(hook_context.client_metadata)

    provider, _ = make()
    api.set_provider_and_wait(provider, "shop")
    client = api.get_client("shop")
    client.add_hooks([Look()])
    client.get_boolean_value("on", False)
    seen[-1].domain = "changed"
    assert freeze_metadata(client) is client
    client.get_boolean_value("on", False)
    assert seen[-1].domain == "shop"
    with pytest.raises(AttributeError):
        seen[-1].domain = "changed"
