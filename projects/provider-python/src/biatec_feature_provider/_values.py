"""Texts and values as the contract (docs/PROVIDERS.md) wants them."""

import json
import math
import re
from collections.abc import Mapping
from datetime import date, datetime, timezone
from typing import Any

# The characters that ECMAScript `String.prototype.trim` removes, and no others.
TRIMMED = (
    "\t\n\x0b\x0c\r \xa0\u1680"
    "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a"
    "\u2028\u2029\u202f\u205f\u3000\ufeff"
)
_SURROGATE = re.compile("[\ud800-\udfff]")
# serde_json, which reads the request in the engine, stops at 128 levels.
MAX_CONTEXT_DEPTH = 100


def trim(key: str) -> str:
    return str(key).strip(TRIMMED)


def compact_json(value: Any) -> str:
    """What ECMAScript `JSON.stringify` writes, for texts, objects, lists and integers."""
    text = json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
    return _SURROGATE.sub(lambda match: f"\\u{ord(match.group()):04x}", text)


def iso(value: datetime) -> str:
    """ISO 8601 in UTC with milliseconds. A time without a zone is local time."""
    utc = value.astimezone(timezone.utc)
    return f"{utc:%Y-%m-%dT%H:%M:%S}.{utc.microsecond // 1000:03d}Z"


def plain(value: Any) -> tuple[Any, bool]:
    """The value as JSON can write it, and whether nothing of it was lost on the way.

    What cannot be written (other objects, numbers that are not finite, circles, what
    is nested too deep) becomes `None`.
    """
    faithful = True
    open_containers: set[int] = set()

    def walk(item: Any, depth: int) -> Any:
        nonlocal faithful
        if item is None or isinstance(item, bool):
            return item
        if isinstance(item, int):
            # A JSON reader refuses a number that no double holds, and with it the whole text.
            if -(10**308) < item < 10**308:
                return item
        if isinstance(item, float):
            if math.isfinite(item):
                return item
        elif isinstance(item, str):
            if not _SURROGATE.search(item):
                return item
            faithful = False
            return _SURROGATE.sub("\ufffd", item)
        elif isinstance(item, datetime):
            try:
                return iso(item)
            except (ValueError, OverflowError, OSError):
                pass
        elif isinstance(item, date):
            return item.isoformat()
        elif isinstance(item, (Mapping, list, tuple)):
            if id(item) not in open_containers and depth < MAX_CONTEXT_DEPTH:
                open_containers.add(id(item))
                if isinstance(item, Mapping):
                    result: Any = {}
                    for name, member in item.items():
                        if isinstance(name, str):
                            result[walk(name, depth + 1)] = walk(member, depth + 1)
                        else:
                            faithful = False
                else:
                    result = [walk(member, depth + 1) for member in item]
                open_containers.discard(id(item))
                return result
        faithful = False
        return None

    return walk(value, 0), faithful


def whole_floats(value: Any) -> Any:
    """`5.0` of a protobuf Struct as `5`, as JavaScript writes it."""
    if isinstance(value, float) and value.is_integer() and abs(value) < 9.0e15:
        return int(value)
    if isinstance(value, dict):
        return {name: whole_floats(member) for name, member in value.items()}
    if isinstance(value, list):
        return [whole_floats(member) for member in value]
    return value


class FrozenDict(dict):
    """A dict that cannot be changed (specification 1.4.15.1). It is still a dict, also for
    `json.dumps`, `copy.deepcopy` and `dataclasses.asdict`."""

    def _refuse(self, *args: Any, **kwargs: Any) -> Any:
        raise TypeError("the flag metadata cannot be changed")

    __setitem__ = __delitem__ = __ior__ = _refuse
    clear = pop = popitem = setdefault = update = _refuse

    def __reduce__(self):
        return (FrozenDict, (dict(self),))
