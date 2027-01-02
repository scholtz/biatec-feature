"""The provider conformance suite of the specification, against an edge that serves the
canonical flags over the sync protocol, and that can be lost and changed."""

import json
import time

import pytest
from edge import ASSETS, Edge, spec_file, until
from openfeature import api
from openfeature.evaluation_context import EvaluationContext
from openfeature.event import ProviderEvent
from pytest_bdd import given, parsers, scenarios, then, when

scenarios(str(ASSETS / "provider-tck" / "gherkin"))


def canonical():
    return json.loads(spec_file("provider-tck/flags/canonical-flags.json"))["flags"]


@pytest.fixture(scope="module")
def edge():
    server = Edge(canonical()).start()
    yield server
    server.stop()


@pytest.fixture(scope="module")
def gone():
    """A port on which nothing listens."""
    server = Edge().start()
    server.stop()
    return server


@pytest.fixture(autouse=True)
def fresh(edge, world):
    edge.flags = canonical()
    if edge.server is None:
        edge.restart()
    world.thrown, world.targeting_key = [], None


def use(world, provider):
    world.provider = provider
    world.client = api.get_client("suite")
    try:
        api.set_provider_and_wait(provider, "suite")
    except Exception:
        pass


@given("a stable provider")
def stable(world, edge):
    use(world, edge.provider())


@given("a unavailable provider")
def unavailable(world, gone):
    use(world, gone.provider(connect_timeout=0.5))


# ---- events

EVENTS = {
    "ready": ProviderEvent.PROVIDER_READY,
    "stale": ProviderEvent.PROVIDER_STALE,
    "error": ProviderEvent.PROVIDER_ERROR,
    "change": ProviderEvent.PROVIDER_CONFIGURATION_CHANGED,
}


@given(parsers.re(r"an? (?P<kind>ready|stale|error|change) event handler$"))
def handler(world, kind):
    world.client.add_handler(EVENTS[kind], lambda details: world.events.setdefault(kind, []).append(details))


@then(parsers.re(r"the (?P<kind>ready|stale|error|change) event handler should have been executed(?: within (?P<ms>\d+)ms)?$"))
def handled(world, kind, ms):
    until(lambda: world.events.get(kind), int(ms or 5000) / 1000)


@when("a ready event was fired")
def ready_fired(world):
    until(lambda: world.events.get("ready"))
    world.events["ready"] = []


@when("the connection is lost")
def lost(edge):
    edge.stop()


@when("the connection is restored")
def restored(world, edge):
    world.events["ready"] = []
    edge.restart()


@then(parsers.parse("the client should be in {state} state"))
def client_state(world, state):
    until(lambda: world.client.get_provider_status().value == state.upper())


@when("the flag was modified")
def modified(edge):
    flags = canonical()
    flag = flags["changing-flag"]
    flag["defaultVariant"] = next(v for v in flag["variants"] if v != flag["defaultVariant"])
    edge.change(flags)


@then("the flag should be part of the event payload")
def in_payload(world):
    assert world.flag[1] in world.events["change"][-1].flags_changed


# ---- evaluation


def typed(kind, text):
    if kind == "Boolean":
        return text == "true"
    if kind == "Integer":
        return int(text)
    if kind == "Float":
        return float(text)
    return json.loads(text) if kind == "Object" else text


@given(parsers.re(r'an? (?P<kind>\w+)-flag with key "(?P<key>.*)" and a default value "(?P<fallback>.*)"$'))
def a_flag(world, kind, key, fallback):
    world.flag = (kind, key, typed(kind, fallback))


@given(parsers.parse('a context containing a targeting key with value "{value}"'))
def targeting_key(world, value):
    world.targeting_key = value


@when("the flag was evaluated with details")
def evaluated(world):
    kind, key, fallback = world.flag
    method = getattr(world.client, f"get_{kind.lower()}_details")
    try:
        world.details = method(key, fallback, EvaluationContext(world.targeting_key))
    except Exception as error:
        world.thrown.append(error)


@when("the resolved value is remembered")
def remember(world):
    world.remembered = world.details.value


@then("the resolved details value should have changed")
def changed(world):
    # The change event and the new flags come from the same message.
    assert world.details.value != world.remembered


@then(parsers.re(r'the resolved details value should be "(?P<value>.*)"$'))
def value_is(world, value):
    assert world.details.value == typed(world.flag[0], value)
    assert type(world.details.value) is type(typed(world.flag[0], value))


@then("the resolved object value should contain")
def object_contains(world, datatable):
    header, *rows = datatable
    for row in (dict(zip(header, cells)) for cells in rows):
        assert world.details.value[row["key"]] == typed(row["type"], row["value"])


@then(parsers.parse('the variant should be "{variant}"'))
def variant_is(world, variant):
    assert world.details.variant == variant


@then(parsers.parse('the reason should be "{reason}"'))
def reason_is(world, reason):
    assert world.details.reason == reason


@then(parsers.re(r'the error-code should be "(?P<code>.*)"$'))
def error_code(world, code):
    assert (world.details.error_code or "") == code


@then("the error message should be empty")
def no_message(world):
    assert (world.details.error_message or "") == ""


@then("no exception should have been thrown")
def nothing_thrown(world):
    assert world.thrown == []


# ---- lifecycle and metadata


@when("the provider is shut down")
def shut_down(world):
    started = time.monotonic()
    try:
        world.provider.shutdown()
    except Exception as error:
        world.thrown.append(error)
    world.shutdown_ms = (time.monotonic() - started) * 1000


@when("the provider is initialized again")
def again(world):
    world.provider.initialize(EvaluationContext())


@then(parsers.parse("the shutdown should have completed within {ms:d}ms"))
def promptly(world, ms):
    assert world.shutdown_ms <= ms


@then("the provider metadata name should not be empty")
def named(world):
    assert world.provider.get_metadata().name
