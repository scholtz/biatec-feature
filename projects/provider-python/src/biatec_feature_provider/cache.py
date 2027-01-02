"""The evaluation cache (docs/PROVIDERS.md, section 7)."""

import copy
import json
import threading
from collections import OrderedDict
from dataclasses import dataclass, replace
from typing import Any

from openfeature.flag_evaluation import FlagResolutionDetails, Reason

from . import _fork

MAX_KEY = 4096
MAX_DEPTH = 32


@dataclass(frozen=True)
class CacheOptions:
    # How many results are kept; the one that was not used the longest is dropped.
    max: int = 1000

    def __post_init__(self) -> None:
        if not isinstance(self.max, int) or isinstance(self.max, bool) or self.max < 0:
            raise ValueError("cache max must be a whole number of 0 or more")


class _TooLarge(Exception):
    pass


def canonical(context: dict) -> str | None:
    """The same text for the same data, or nothing if it is too long or nested too deep.

    Takes what `plain` returns: only what JSON can write.
    """
    room = MAX_KEY

    def spend(count: int) -> None:
        nonlocal room
        room -= count
        if room < 0:
            raise _TooLarge

    def walk(value: Any, depth: int) -> str:
        if isinstance(value, (dict, list)):
            if depth >= MAX_DEPTH:
                raise _TooLarge
            # The brackets and the commas, also of what is empty.
            spend(2 + len(value))
            if isinstance(value, list):
                return "[" + ",".join(walk(item, depth + 1) for item in value) + "]"
            parts = []
            for name in sorted(value):
                spend(len(name) + 3)
                parts.append(f"{json.dumps(name, ensure_ascii=False)}:{walk(value[name], depth + 1)}")
            return "{" + ",".join(parts) + "}"
        if isinstance(value, str) and len(value) > room:
            raise _TooLarge
        text = json.dumps(value, ensure_ascii=False)
        spend(len(text))
        return text

    try:
        text = walk(context, 0)
    except (_TooLarge, ValueError):
        return None
    # Escaped characters make the text longer than what was counted on the way.
    return text if len(text) <= MAX_KEY else None


class EvaluationCache:
    """Results in memory. It knows nothing of the flags: whoever loads other flags clears it."""

    def __init__(self, options: CacheOptions) -> None:
        self._max = options.max
        self._entries: OrderedDict[tuple, FlagResolutionDetails] = OrderedDict()
        self._lock = threading.Lock()
        # An answer of the flags before must not be kept after they were cleared.
        self.generation = 0
        _fork.register(self)

    def _after_fork(self) -> None:
        self._lock = threading.Lock()

    def get(self, key: tuple) -> FlagResolutionDetails | None:
        with self._lock:
            kept = self._entries.get(key)
            if kept is None:
                return None
            self._entries.move_to_end(key)
        return replace(
            kept,
            value=copy.deepcopy(kept.value),
            reason=Reason.CACHED,
        )

    def set(self, key: tuple, details: FlagResolutionDetails, generation: int) -> None:
        kept = replace(details, value=copy.deepcopy(details.value))
        with self._lock:
            if generation != self.generation or self._max < 1:
                return
            self._entries[key] = kept
            self._entries.move_to_end(key)
            if len(self._entries) > self._max:
                self._entries.popitem(last=False)

    def clear(self) -> None:
        with self._lock:
            self.generation += 1
            self._entries.clear()
