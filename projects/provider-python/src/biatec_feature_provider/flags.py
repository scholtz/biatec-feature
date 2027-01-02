"""The flags in use: the engine, and what the provider needs to know about them."""

import hashlib
import json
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


def time_dependent(definition: dict) -> set[str]:
    """The flags whose targeting can answer differently for the same context."""
    evaluators = definition.get("$evaluators")
    evaluators = evaluators if isinstance(evaluators, dict) else {}
    known: dict[str, bool] = {}

    def timed(node: Any, path: frozenset) -> bool:
        if isinstance(node, list):
            return any(timed(item, path) for item in node)
        if not isinstance(node, dict):
            return False
        for operator, argument in node.items():
            if operator == "var":
                listed = isinstance(argument, list)
                name = (argument[0] if argument else None) if listed else argument
                if not _fixed(name) or (listed and timed(argument[1:], path)):
                    return True
            elif operator == "$ref" and isinstance(argument, str):
                # A circle reads nothing by itself.
                if argument not in path and argument in evaluators:
                    if argument not in known:
                        answer = timed(evaluators[argument], path | {argument})
                        if not answer and path:
                            continue
                        known[argument] = answer
                    if known[argument]:
                        return True
            elif operator not in PURE or timed(argument, path):
                return True
        return False

    flags = definition.get("flags")
    if not isinstance(flags, dict):
        return set()
    return {
        key
        for key, flag in flags.items()
        if isinstance(flag, dict) and timed(flag.get("targeting"), frozenset())
    }


class Flags:
    """The flags of one run. Empty until something was loaded."""

    def __init__(self) -> None:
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
        timed = time_dependent(definition)
        engine = self._engine or EngineHost()
        answer = engine.load(data)
        if "error" in answer:
            raise ValueError(answer["error"].get("message", "the definition cannot be loaded"))
        self._engine = engine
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
