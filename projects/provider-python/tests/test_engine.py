"""The shared vectors of the engine module, the reasons of the engine, and what the host does."""

import json
from pathlib import Path

import pytest
import wasmtime

from biatec_feature_provider import engine as host
from biatec_feature_provider.cache import canonical
from biatec_feature_provider.engine import EngineHost
from biatec_feature_provider.flags import Flags, time_dependent

PROJECTS = Path(__file__).parents[2]
VECTORS = json.loads((PROJECTS / "engine-wasm/tests/vectors.json").read_text(encoding="utf-8"))
REASONS = json.loads((PROJECTS / "engine/tests/reasons-vectors.json").read_text(encoding="utf-8"))


def comparable(answer):
    answer.pop("errorMessage", None)
    if "error" in answer:
        return {"error": answer["error"]["code"]}
    if "invalid" in answer:
        answer["invalid"] = sorted(answer["invalid"])
    return answer


@pytest.mark.parametrize("suite", VECTORS["suites"], ids=lambda s: s["name"])
def test_shared_vectors(suite):
    assert VECTORS["abi"] == host.ABI_VERSION
    instance = EngineHost()
    for index, step in enumerate(suite["steps"]):
        if "load" in step:
            answer = instance.load(json.dumps(step["load"]).encode())
        elif "loadText" in step:
            answer = instance.load(step["loadText"].encode())
        elif "evaluateText" in step:
            answer = instance.evaluate(step["evaluateText"].encode())
        else:
            assert "evaluate" in step, step
            answer = instance.evaluate(json.dumps(step["evaluate"]).encode())
        assert comparable(answer) == step["expect"], f"{suite['name']} #{index}"


def test_reasons_of_the_engine():
    flags = Flags()
    flags.load(json.dumps(REASONS["definition"]))
    for case in REASONS["cases"]:
        answer = flags.evaluate(case["flag"], "any", case["context"], 0)
        got = {name: answer.get(name) for name in case["expect"]}
        assert got == case["expect"], case


def test_limits_of_the_input():
    instance = EngineHost()
    assert instance.load(b"")["error"]["code"] == "PARSE_ERROR"
    assert instance.load(b" " * (host.MAX_INPUT + 1))["error"]["code"] == "PARSE_ERROR"
    with pytest.raises(ValueError):
        instance.evaluate(b" " * (host.MAX_INPUT + 1))
    flags = Flags()
    flags.load('{"flags":{}}')
    with pytest.raises(ValueError, match="larger"):
        flags.load(json.dumps({"flags": {}, "x": "y" * host.MAX_INPUT}))


def test_a_new_instance_after_a_trap(monkeypatch):
    instance = EngineHost()
    instance.load(b'{"flags":{"f":{"state":"ENABLED","variants":{"a":1},"defaultVariant":"a"}}}')
    call = instance._call

    def trap(name, data):
        monkeypatch.setattr(instance, "_call", call)
        raise wasmtime.Trap("out of memory")

    monkeypatch.setattr(instance, "_call", trap)
    with pytest.raises(wasmtime.Trap):
        instance.evaluate(b'{"flag":"f","now":0}')
    # The document that loaded last is loaded again.
    assert instance.evaluate(b'{"flag":"f","now":0}')["value"] == 1


def test_another_abi_is_refused(monkeypatch):
    monkeypatch.setattr(host, "ABI_VERSION", 2)
    with pytest.raises(RuntimeError):
        EngineHost()


def test_flags_that_read_the_time():
    now = {"var": "$flagd.timestamp"}
    targeting = {
        "time": {">": [now, 1]},
        "whole": {"var": ""},
        "computed": {"var": [{"cat": ["a"]}]},
        "empty": {"var": []},
        "unknown": {"later": []},
        "fallback": {"var": ["a", now]},
        "reference": {"$ref": "clock"},
        "through": [{"$ref": "outer"}],
        "key": {"var": "$flagd.flagKey"},
        "index": {"var": 0},
        "circle": {"$ref": "circle"},
        "missing": {"$ref": "nowhere"},
        "pure": {"fractional": [["a", 1]]},
        "none": None,
    }
    definition = {
        "flags": {name: {"targeting": rule} for name, rule in targeting.items()},
        "$evaluators": {"clock": now, "outer": {"$ref": "clock"}, "circle": {"if": [{"$ref": "circle"}]}},
    }
    assert time_dependent(definition) == {
        "time", "whole", "computed", "empty", "unknown", "fallback", "reference", "through",
    }
    assert time_dependent({}) == set()


def test_canonical():
    assert canonical({"b": [1, None, True], "a": "x"}) == '{"a":"x","b":[1,null,true]}'
    assert canonical({"a": {"b": 1}}) != canonical({"a": {"b": True}})
    nested: dict = {}
    for _ in range(31):
        nested = {"a": nested}
    assert canonical(nested)
    assert canonical({"a": nested}) is None
    assert canonical({"a": "\x01" * 1000}) is None
    assert canonical({"a": list(range(5000))}) is None
    assert canonical({str(i): 1 for i in range(1000)}) is None
