import json
import sys
import threading
import time
from pathlib import Path

import pytest
from openfeature import api

sys.path.insert(0, str(Path(__file__).parent))

from biatec_feature_provider import BiatecFeatureProvider, Failure, Saved, Snapshot  # noqa: E402

ON_OFF = {"state": "ENABLED", "variants": {"on": True, "off": False}, "defaultVariant": "on"}


def document(flags=None, **more) -> str:
    return json.dumps({"flags": {"on": ON_OFF} if flags is None else flags, **more})


class FakeSource:
    """`first` is what it says as soon as it is watched: a snapshot, a failure or nothing."""

    def __init__(self, first=None):
        self.first = first
        self.listener = None
        self.watches = 0
        self.stops = 0

    def watch(self, listener):
        self.watches += 1
        self.listener = listener
        if isinstance(self.first, Snapshot):
            listener.snapshot(self.first)
        elif isinstance(self.first, Failure):
            listener.failure(self.first)
        return self._stop

    def _stop(self):
        self.stops += 1

    def send(self, text=None, context=None):
        self.listener.snapshot(Snapshot(text or document(), context))

    def fail(self, refused=False, fatal=False, message="no"):
        self.listener.failure(Failure(refused, message, fatal))


class FakeStore:
    def __init__(self, saved=None):
        self.saved = saved
        self.reads = 0
        self.writes = []
        self.clears = 0
        self.closed = 0
        self.fail_writes = False
        self.gate = threading.Event()
        self.gate.set()

    def read(self):
        self.reads += 1
        return self.saved

    def write(self, snapshot):
        self.gate.wait(5)
        if self.fail_writes:
            raise OSError("disk full")
        self.writes.append(snapshot)

    def clear(self):
        self.clears += 1
        self.saved = None

    def close(self):
        self.closed += 1


class FakeCollector:
    def __init__(self):
        self.exposures, self.tracked, self.closed = [], [], 0

    def exposure(self, flag, variant, context, metadata):
        self.exposures.append((flag, variant, dict(context), dict(metadata)))

    def track(self, name, targeting_key, value, fields):
        self.tracked.append((name, targeting_key, value, fields))

    def close(self):
        self.closed += 1


def saved(text=None, age=0.0, context=None):
    return Saved(text or document(), context, (time.time() - age) * 1000)


def until(check, seconds=5.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.005)
    raise AssertionError("nothing happened")


def make(source=None, **options):
    source = source or FakeSource(Snapshot(document()))
    return BiatecFeatureProvider("edge:8013", "server-key", source=source, **options), source


class Events(list):
    """What a provider emits, without the SDK."""

    def __init__(self, provider):
        super().__init__()
        provider.attach(lambda _, event, details: self.append((event.name.removeprefix("PROVIDER_"), details)))

    @property
    def names(self):
        return [name for name, _ in self]


@pytest.fixture(autouse=True)
def reset():
    yield
    api.shutdown()
