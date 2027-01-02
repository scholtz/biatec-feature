"""The host of the engine module, as docs/ENGINE-WASM.md describes it."""

import json
import threading
from importlib import resources
from pathlib import Path
from typing import Any

import wasmtime

from . import _fork

ABI_VERSION = 1
MEMORY_CAP = 1 << 30
MAX_INPUT = 4 * 1024 * 1024

_lock = threading.Lock()
_compiled: tuple[wasmtime.Engine, wasmtime.Module] | None = None


def module_bytes() -> bytes:
    packaged = resources.files(__package__).joinpath("biatec_engine.wasm")
    if packaged.is_file():
        return packaged.read_bytes()
    # A checkout of the repository: the build has not copied the module.
    return (Path(__file__).parents[3] / "engine-wasm" / "module" / "biatec_engine.wasm").read_bytes()


def _module() -> tuple[wasmtime.Engine, wasmtime.Module]:
    """Compiled once for the process."""
    global _compiled
    with _lock:
        if _compiled is None:
            engine = wasmtime.Engine()
            _compiled = engine, wasmtime.Module(engine, module_bytes())
        return _compiled


class EngineHost:
    """One instance of the module. Used from one thread at a time."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._loaded: bytes | None = None
        self._start()
        _fork.register(self)

    def _after_fork(self) -> None:
        global _lock
        _lock = threading.Lock()
        # Held at the fork: the instance was in a call, and is not used again.
        if self._lock.locked():
            self._broken = True
        self._lock = threading.Lock()

    def _start(self) -> None:
        engine, module = _module()
        self._store = wasmtime.Store(engine)
        self._store.set_limits(memory_size=MEMORY_CAP)
        exports = wasmtime.Instance(self._store, module, []).exports(self._store)
        self._memory = exports["memory"]
        self._exports = exports
        version = exports["biatec_abi_version"](self._store)
        if version != ABI_VERSION:
            raise RuntimeError(f"the engine module has ABI {version}, not {ABI_VERSION}")
        self._broken = False

    def _call(self, name: str, data: bytes) -> dict[str, Any]:
        pointer = 0
        if data:
            pointer = self._exports["biatec_alloc"](self._store, len(data)) & 0xFFFFFFFF
            if pointer == 0:
                raise ValueError("the engine refuses an input of this size")
            self._memory.write(self._store, bytearray(data), pointer)
        packed = self._exports[name](self._store, pointer, len(data)) & 0xFFFFFFFFFFFFFFFF
        if data:
            self._exports["biatec_free"](self._store, pointer, len(data))
        start = packed >> 32
        return json.loads(self._memory.read(self._store, start, start + (packed & 0xFFFFFFFF)))

    def _safe_call(self, name: str, data: bytes) -> dict[str, Any]:
        if self._broken:
            # After a trap every later call traps: a new instance with the last good document.
            self._start()
            # Until the flags are in the new instance, it is not used.
            self._broken = True
            if self._loaded is not None and "error" in self._call("biatec_load", self._loaded):
                raise RuntimeError("the flags cannot be loaded into a new instance of the engine")
            self._broken = False
        try:
            return self._call(name, data)
        except ValueError:
            raise
        except BaseException:
            self._broken = True
            raise

    def load(self, document: bytes) -> dict[str, Any]:
        with self._lock:
            if len(document) > MAX_INPUT:
                return {"error": {"code": "PARSE_ERROR", "message": "the definition is larger than 4 MiB"}}
            answer = self._safe_call("biatec_load", document)
            if "error" not in answer:
                self._loaded = document
            return answer

    def evaluate(self, request: bytes) -> dict[str, Any]:
        with self._lock:
            return self._safe_call("biatec_evaluate", request)
