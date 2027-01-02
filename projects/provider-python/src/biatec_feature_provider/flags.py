"""The flags in use: the engine, and what the provider needs to know about them."""

import hashlib
import json
from collections.abc import Container
from typing import Any

from .engine import EngineHost

# Operators whose answer depends only on their arguments. `var` is looked at for what it reads.
PURE = frozenset(
    (
        "var", "missing", "missing_some", "if", "==", "===", "!=", "!==", "!", "!!", "or", "and",
        ">", ">=", "<", "<=", "max", "min", "+", "-", "*", "/", "%", "map", "filter", "reduce",
        "all", "none", "some", "merge", "in", "cat", "substr", "log", "starts_with", "ends_with",
        "sem_ver", "fractional", "resolve",
    )
)


def _fixed(name: Any) -> bool:
    if isinstance(name, (int, float)) and not isinstance(name, bool):
        return True
    if not isinstance(name, str) or name == "":
        return False
    return not name.startswith("$flagd") or name == "$flagd.flagKey"


def _scan(rule: Any) -> tuple[bool, set[str]]:
    """Whether the rule itself may read the time, and the evaluators that it uses."""
    references: set[str] = set()
    pending = [rule]
    while pending:
        node = pending.pop()
        if isinstance(node, list):
            pending.extend(node)
        if not isinstance(node, dict):
            continue
        for operator, argument in node.items():
            if operator == "var":
                listed = isinstance(argument, list)
                name = (argument[0] if argument else None) if listed else argument
                if not _fixed(name):
                    return True, references
                if listed:
                    pending.extend(argument[1:])
            elif operator == "$ref" and isinstance(argument, str):
                references.add(argument)
            elif operator not in PURE:
                return True, references
            else:
                pending.append(argument)
    return False, references


def time_dependent(definition: dict, skip: Container[str] = ()) -> set[str]:
    """The flags whose targeting can answer differently for the same context.

    Every rule is read once, however the evaluators use each other. `skip` names flags that
    are not looked at.
    """
    evaluators = definition.get("$evaluators")
    evaluators = evaluators if isinstance(evaluators, dict) else {}
    timed: list[str] = []
    users: dict[str, list[str]] = {}
    for name, rule in evaluators.items():
        direct, references = _scan(rule)
        if direct:
            timed.append(name)
        for reference in references:
            users.setdefault(reference, []).append(name)
    # From those that read the time to all that use them, also in circles.
    reading = set(timed)
    while timed:
        for user in users.get(timed.pop(), ()):
            if user not in reading:
                reading.add(user)
                timed.append(user)

    flags = definition.get("flags")
    if not isinstance(flags, dict):
        return set()
    answer = set()
    for key, flag in flags.items():
        if key in skip or not isinstance(flag, dict):
            continue
        direct, references = _scan(flag.get("targeting"))
        if direct or not reading.isdisjoint(references):
            answer.add(key)
    return answer


class Flags:
    """The flags of one run. Empty until something was loaded."""

    def __init__(self, track_time: bool = True) -> None:
        # Only the cache asks which flags read the time.
        self._track_time = track_time
        self._engine: EngineHost | None = None
        self._timed: set[str] = set()
        self._version: str | None = None

    def load(self, text: str) -> tuple[list[str], dict[str, str]]:
        """Replaces all flags. Raises, and keeps the flags before, when the text cannot be used.

        Returns the keys that changed, and why some flags cannot be used.
        """
        definition = json.loads(text)
        if not isinstance(definition, dict) or not isinstance(definition.get("flags"), dict):
            raise ValueError("the definition has no flags")
        data = text.encode("utf-8")
        engine = self._engine or EngineHost()
        answer = engine.load(data)
        if "error" in answer:
            raise ValueError(answer["error"].get("message", "the definition cannot be loaded"))
        self._engine = engine
        timed = time_dependent(definition, answer["invalid"]) if self._track_time else set()
        # Both until the answers of the new flags are the only ones: a flag that reads the time
        # before or after the change is not cached in between.
        self._timed = timed
        self._version = hashlib.sha256(data).hexdigest()[:16]
        return answer["changed"], answer["invalid"]

    def cacheable(self, key: str) -> bool:
        return key not in self._timed

    def evaluate(self, key: str, kind: str, context: dict, now: int) -> dict[str, Any]:
        """The answer of the engine for one flag."""
        engine = self._engine
        if engine is None:
            return {"errorCode": "FLAG_NOT_FOUND", "errorMessage": f"flag '{key}' not found"}
        request = {"flag": key, "type": kind, "context": context, "now": now}
        answer = engine.evaluate(json.dumps(request, allow_nan=False).encode("utf-8"))
        metadata = answer.get("flagMetadata") or {}
        if "flagSetId" in metadata and "version" not in metadata and self._version:
            answer["flagMetadata"] = {**metadata, "version": self._version}
        return answer
