"""The Gherkin suites of Appendix B, through the SDK and the Biatec provider."""

import asyncio
import json

import pytest
from edge import ASSETS, Edge, spec_file, until
from openfeature import api
from openfeature.evaluation_context import EvaluationContext
from openfeature.flag_evaluation import FlagEvaluationOptions
from openfeature.hook import Hook
from openfeature.transaction_context import ContextVarsTransactionContextPropagator
from pytest_bdd import given, parsers, scenarios, then, when

from biatec_feature_provider import BiatecFeatureProvider

scenarios(str(ASSETS / "gherkin"))

# The flags of the suite say targeting in CEL. These are the same rules in the language of flagd.
MACROSOFT = {"==": [{"var": "email"}, "ballmer@macrosoft.com"]}
CEL = {
    "email == 'ballmer@macrosoft.com' ? 'zero' : ''": {"if": [MACROSOFT, "zero", None]},
    "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''": {
        "if": [{"and": [{"!": [{"var": "customer"}]}, MACROSOFT, {">": [{"var": "age"}, 10]}]}, "internal", None]
    },
}


def flags_of_the_suite():
    flags = {}
    for key, flag in json.loads(spec_file("gherkin/test-flags.json")).items():
        rule = flag.get("contextEvaluator")
        flags[key] = {"state": "DISABLED" if flag.get("disabled") else "ENABLED", "variants": flag["variants"]}
        if flag.get("defaultVariant") is not None:
            flags[key]["defaultVariant"] = flag["defaultVariant"]
        if rule:
            flags[key]["targeting"] = CEL[rule]
        if flag.get("flagMetadata"):
            flags[key]["metadata"] = flag["flagMetadata"]

    # Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
    def equals(name, value):
        return {"==": [{"var": name}, value]}

    rules = [equals("fn", "Sulisław"), equals("ln", "Świętopełk"), equals("age", 29), equals("customer", "false")]
    flags["context-aware"] = {
        "state": "ENABLED",
        "variants": {"internal": "INTERNAL", "external": "EXTERNAL"},
        "defaultVariant": "external",
        "targeting": {"if": [{"and": rules}, "internal", None]},
    }
    return flags


class Recording(BiatecFeatureProvider):
    """Keeps the context that reaches the provider, which the suite of context merging reads."""

    seen = None

    def resolve_boolean_details(self, flag_key, default_value, evaluation_context=None):
        self.seen = evaluation_context
        return super().resolve_boolean_details(flag_key, default_value, evaluation_context)


@pytest.fixture(scope="module")
def edges():
    servers = {"stable": Edge(flags_of_the_suite()).start(), "refusing": Edge(refuse=True).start(), "silent": Edge().start()}
    yield servers
    api.shutdown()
    for server in servers.values():
        server.stop()


@pytest.fixture(autouse=True)
def propagator(world):
    api.set_transaction_context_propagator(ContextVarsTransactionContextPropagator())
    api.set_transaction_context(EvaluationContext())


# The cache is an option, off by default: only the scenarios that ask for CACHED have it.
@pytest.fixture(autouse=True)
def cached(request, world):
    world.cache = request.node.get_closest_marker("reason-codes-cached") is not None


def use(world, provider, wait=True):
    world.provider = provider
    if wait:
        try:
            api.set_provider_and_wait(provider, "suite")
        except Exception:
            pass
    else:
        api.set_provider(provider, "suite")
    world.client = api.get_client("suite")


@given(parsers.re(r"a stable provider(?: with retrievable context is registered)?$"))
def stable(world, edges):
    use(world, edges["stable"].provider(Recording, cache=world.cache))


@given("a not ready provider")
def not_ready(world, edges):
    # The edge accepts the stream and sends nothing.
    use(world, edges["silent"].provider(connect_timeout=60), wait=False)


@given("a error provider")
def refused(world, edges):
    use(world, edges["refusing"].provider())


@given("a stale provider")
def stale(world):
    own = Edge(flags_of_the_suite()).start()
    use(world, own.provider())
    own.stop()
    until(lambda: world.client.get_provider_status().value == "STALE")


# A key that no header can hold: the settings can never work, so the provider is FATAL.
@given("a fatal provider")
def fatal(world, edges):
    use(world, edges["stable"].provider(key="a\nkey"))


@then(parsers.parse('the provider status should be "{status}"'))
def provider_status(world, status):
    assert world.client.get_provider_status().value == status


# ---- typed flags, detailed evaluation


def typed(kind, text):
    plain = text.replace('\\"', '"')
    if kind == "Boolean":
        return plain == "true"
    if kind == "Integer":
        return int(plain)
    if kind == "Float":
        return float(plain)
    return json.loads(plain) if kind == "Object" else plain


METHODS = {"Boolean": "boolean", "String": "string", "Integer": "integer", "Float": "float", "Object": "object"}


@given(parsers.re(r'an? (?P<kind>\w+)-flag with key "(?P<key>.*)" and a fallback value "(?P<fallback>.*)"$'))
def a_flag(world, kind, key, fallback):
    kind = kind.capitalize()
    world.flag = (kind, key, typed(kind, fallback))


@given(parsers.re(r'a context containing a key "(?P<key>.*)", with type "(?P<kind>.*)" and with value "(?P<value>.*)"$'))
def context_entry(world, key, kind, value):
    world.context[key] = typed(kind, value)


@given(parsers.parse('a context containing a key "{key}" with null value'))
def context_null(world, key):
    world.context[key] = None


@given("an evaluation context with modifiable data")
def modifiable(world):
    world.context = {"email": "someone@example.com", "nested": {"a": 1}}
    world.original = json.loads(json.dumps(world.context))


def details_call(world, asynchronous=False):
    kind, key, fallback = world.flag
    method = f"get_{METHODS[kind]}_details" + ("_async" if asynchronous else "")
    return getattr(world.client, method)(key, fallback, EvaluationContext(attributes=world.context), world.options)


@when("the flag was evaluated with details")
def evaluated(world):
    world.details = details_call(world)


@when("the flag was evaluated with details asynchronously")
def evaluated_async(world):
    async def run():
        return await details_call(world, asynchronous=True)

    world.details = asyncio.run(run())


@then("the evaluation should complete without blocking")
def completed(world):
    assert world.details


@then(parsers.re(r'the resolved details value should be "(?P<value>.*)"$'))
def details_value(world, value):
    assert world.details.value == typed(world.flag[0], value)


@then(parsers.parse('the reason should be "{reason}"'))
def reason_is(world, reason):
    assert world.details.reason == reason


@then(parsers.re(r'the error-code should be "(?P<code>.*)"$'))
def error_code(world, code):
    assert (world.details.error_code or "") == code


@then(parsers.parse('the variant should be "{variant}"'))
def variant_is(world, variant):
    assert world.details.variant == variant


@then(parsers.parse('the flag key should be "{key}"'))
def flag_key(world, key):
    assert world.details.flag_key == key


@then("the resolved metadata is empty")
def no_metadata(world):
    assert world.details.flag_metadata == {}


@then("the resolved metadata should contain")
def metadata_contains(world, datatable):
    header, *rows = datatable
    for row in (dict(zip(header, cells)) for cells in rows):
        assert world.details.flag_metadata[row["key"]] == typed(row["metadata_type"], row["value"])


@then("the original evaluation context should remain unmodified")
def unmodified(world):
    assert world.context == world.original


@then("the evaluation details should be immutable")
def immutable(world):
    with pytest.raises(TypeError):
        world.details.flag_metadata["changed"] = True


# ---- hooks


class Recorder(Hook):
    """Notes what each stage was given."""

    def __init__(self, calls, order=None, name="hook"):
        self.calls, self.order, self.name = calls, [] if order is None else order, name

    def _note(self, stage, context, details=None):
        self.order.append(f"{self.name}:{stage}")
        self.calls[stage] = (context, details)

    def before(self, hook_context, hints):
        self._note("before", hook_context)

    def after(self, hook_context, details, hints):
        self._note("after", hook_context, details)

    def error(self, hook_context, exception, hints):
        self._note("error", hook_context)

    def finally_after(self, hook_context, details, hints):
        self._note("finally", hook_context, details)


@given("evaluation options containing specific hooks")
def option_hooks(world):
    world.order = []
    world.options = FlagEvaluationOptions(
        hooks=[Recorder(world.calls, world.order, "first"), Recorder({}, world.order, "second")]
    )


@when("the flag was evaluated with details using the evaluation options")
def evaluated_with_options(world):
    evaluated(world)


@then("the specified hooks should execute during evaluation")
def hooks_ran(world):
    assert {"first:before", "second:before"} <= set(world.order)


@then("the hook order should be maintained")
def hook_order(world):
    assert world.order == [
        "first:before", "second:before", "second:after", "first:after", "second:finally", "first:finally",
    ]


@given("a client with added hook")
def client_hook(world):
    world.client.add_hooks([Recorder(world.calls)])


@then(parsers.parse('the "{stage}" hook should have been executed'))
def stage_ran(world, stage):
    assert stage in world.calls


@then(parsers.re(r'the "(?P<stages>.*)" hooks should be called with evaluation details$'))
def stage_details(world, stages, datatable):
    header, *rows = datatable
    for stage in stages.split(", "):
        details = world.calls[stage][1]
        # The after and finally hooks are given the details of the evaluation.
        assert details is not None, stage
        for row in (dict(zip(header, cells)) for cells in rows):
            expected = None if row["value"] == "null" else typed(row["data_type"].capitalize(), row["value"])
            assert getattr(details, row["key"]) == expected, f"{stage}: {row['key']}"


# ---- the deprecated evaluation.feature

KINDS = {"boolean": "Boolean", "string": "String", "integer": "Integer", "float": "Float"}
FIELDS = r'"(?P<a>\w+)", "(?P<b>\w+)", and "(?P<c>\w+)", with values "(?P<show>.*)", "(?P<title>.*)" and (?P<page>\d+), respectively$'


def contained(a, b, c, show, title, page):
    return {a: show == "true", b: title, c: int(page)}


@when(parsers.re(r'an? (?P<kind>boolean|string|integer|float) flag with key "(?P<key>.*)" is evaluated with default value "?(?P<fallback>.*?)"?$'))
def old_value(world, kind, key, fallback):
    world.value = getattr(world.client, f"get_{kind}_value")(key, typed(KINDS[kind], fallback))


@then(parsers.re(r'the resolved (?P<kind>boolean|string|integer|float) value should be "?(?P<value>.*?)"?$'))
def old_value_is(world, kind, value):
    assert world.value == typed(KINDS[kind], value)


@when(parsers.parse('an object flag with key "{key}" is evaluated with a null default value'))
def old_object(world, key):
    world.value = world.client.get_object_value(key, None)


@then(parsers.re("the resolved object value should be contain fields " + FIELDS))
def old_object_is(world, a, b, c, show, title, page):
    assert world.value == contained(a, b, c, show, title, page)


@when(parsers.re(r'an? (?P<kind>boolean|string|integer|float) flag with key "(?P<key>.*)" is evaluated with details and default value "?(?P<fallback>.*?)"?$'))
def old_details(world, kind, key, fallback):
    world.details = getattr(world.client, f"get_{kind}_details")(key, typed(KINDS[kind], fallback))


@then(parsers.re(r'the resolved (?P<kind>boolean|string|integer|float) details value should be "?(?P<value>.*?)"?, the variant should be "(?P<variant>.*)", and the reason should be "(?P<reason>.*)"$'))
def old_details_are(world, kind, value, variant, reason):
    details = world.details
    assert (details.value, details.variant, details.reason) == (typed(KINDS[kind], value), variant, reason)


@when(parsers.parse('an object flag with key "{key}" is evaluated with details and a null default value'))
def old_object_details(world, key):
    world.details = world.client.get_object_details(key, None)


@then(parsers.re("the resolved object details value should be contain fields " + FIELDS))
def old_object_details_are(world, a, b, c, show, title, page):
    assert world.details.value == contained(a, b, c, show, title, page)


@then(parsers.parse('the variant should be "{variant}", and the reason should be "{reason}"'))
def old_variant_reason(world, variant, reason):
    assert (world.details.variant, world.details.reason) == (variant, reason)


@when(parsers.re(r'context contains keys "fn", "ln", "age", "customer" with values "(?P<fn>.*)", "(?P<ln>.*)", (?P<age>\d+), "(?P<customer>.*)"$'))
def old_context(world, fn, ln, age, customer):
    world.context = {"fn": fn, "ln": ln, "age": int(age), "customer": customer}


@when(parsers.parse('a flag with key "{key}" is evaluated with default value "{fallback}"'))
def old_contextual(world, key, fallback):
    world.flag = ("String", key, fallback)
    world.value = world.client.get_string_value(key, fallback, EvaluationContext(attributes=world.context))


@then(parsers.parse('the resolved string response should be "{value}"'))
def old_response(world, value):
    assert world.value == value


@then(parsers.parse('the resolved flag value is "{value}" when the context is empty'))
def old_empty(world, value):
    assert world.client.get_string_value(world.flag[1], world.flag[2], EvaluationContext()) == value


@when(parsers.parse('a non-existent string flag with key "{key}" is evaluated with details and a fallback value "{fallback}"'))
def old_missing(world, key, fallback):
    world.fallback = fallback
    world.details = world.client.get_string_details(key, fallback)


@when(parsers.parse('a string flag with key "{key}" is evaluated as an integer, with details and a fallback value {fallback:d}'))
def old_mismatch(world, key, fallback):
    world.fallback = fallback
    world.details = world.client.get_integer_details(key, fallback)


@then(parsers.re(r"the default (?:string|integer) value should be returned$"))
def old_default(world):
    assert world.details.value == world.fallback


@then(parsers.re(r'the reason should indicate an error and the error code should indicate .* with "(?P<code>.*)"$'))
def old_error(world, code):
    assert (world.details.reason, world.details.error_code) == ("ERROR", code)


# ---- context merging


@given("A table with levels of increasing precedence")
def levels(world, datatable):
    world.precedence = [row[0] for row in datatable]


@given(parsers.parse('A context entry with key "{key}" and value "{value}" is added to the "{level}" level'))
def add_entry(world, key, value, level):
    world.levels.setdefault(level, {})[key] = value


@given(parsers.parse('Context entries for each level from API level down to the "{level}" level, with key "{key}" and value "{value}"'))
def add_entries(world, level, key, value):
    # The value of each level is its name.
    for each in world.precedence[: world.precedence.index(level) + 1]:
        add_entry(world, key, each, each)


@when("Some flag was evaluated")
def some_flag(world):
    of = lambda level: EvaluationContext(attributes=world.levels.get(level, {}))
    if "API" in world.levels:
        api.set_evaluation_context(of("API"))
    if "Client" in world.levels:
        world.client.context = of("Client")
    if "Before Hooks" in world.levels:

        class Before(Hook):
            def before(self, hook_context, hints):
                return of("Before Hooks")

        world.client.add_hooks([Before()])
    if "Transaction" in world.levels:
        api.set_transaction_context(of("Transaction"))
    world.client.get_boolean_value("boolean-flag", False, of("Invocation"))


@then(parsers.parse('The merged context contains an entry with key "{key}" and value "{value}"'))
def merged(world, key, value):
    assert world.provider.seen.attributes.get(key) == value
