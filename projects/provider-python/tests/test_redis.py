"""The copy in Redis, against a real server: set REDIS_URL, for example redis://127.0.0.1:6379."""

import json
import os
import threading
import time
import uuid

import pytest
from conftest import FakeSource, make, until

from biatec_feature_provider import Failure, RedisCopy, RedisCopyStore, Snapshot

URL = os.environ.get("REDIS_URL")
real = pytest.mark.skipif(not URL and not os.environ.get("CI"), reason="no REDIS_URL")


def store(copy_id, key="server-key", **options):
    return RedisCopyStore(RedisCopy(**{"url": URL, **options}), copy_id, key)


def new_id():
    return uuid.uuid4().hex


@real
def test_write_read_expire_delete():
    import redis

    copy_id = new_id()
    first = store(copy_id, prefix="test:", max_age=60)
    assert first.read() is None
    first.write(Snapshot("flags", {"region": "eu"}))
    assert first.read().flags == "flags" and first.read().context == {"region": "eu"}
    server = redis.Redis.from_url(URL)
    assert 0 < server.pttl(f"test:{copy_id}") <= 60000
    value = json.loads(server.get(f"test:{copy_id}"))
    assert value["version"] == 1 and json.loads(value["body"])["id"] == copy_id
    # Written with another key: not used.
    assert store(copy_id, key="other", prefix="test:").read() is None
    server.set(f"test:{copy_id}", "nonsense")
    assert first.read() is None
    server.set(f"test:{copy_id}", json.dumps({"version": 1, "body": 1, "mac": "x"}))
    assert first.read() is None
    first.clear()
    assert server.exists(f"test:{copy_id}") == 0
    first.close()
    first.close()
    # It may be used again.
    first.write(Snapshot("again"))
    assert first.read().flags == "again"


@real
def test_a_client_of_the_application_is_used_and_left_open():
    import redis

    server = redis.Redis.from_url(URL)
    copy = RedisCopy(client=server)
    one = RedisCopyStore(copy, new_id(), "k")
    one.write(Snapshot("f"))
    one.close()
    assert one.read().flags == "f" and server.ping()
    one.clear()


@real
def test_the_provider_starts_from_redis():
    options = {"copy": RedisCopy(url=URL, prefix=f"test:{new_id()}:"), "connect_timeout": 0.5}
    provider, _ = make(**options)
    provider.initialize()
    provider.shutdown()
    again, _ = make(FakeSource(Failure(False, "away")), **options)
    again.initialize()
    assert again.resolve_boolean_details("on", False).value is True
    again.shutdown()


def test_no_redis_does_not_fail_the_provider():
    provider, source = make(copy=RedisCopy(url="redis://127.0.0.1:1", timeout=0.2), close_timeout=1)
    provider.initialize()
    assert provider.resolve_boolean_details("on", False).value is True
    source.fail(refused=True)
    provider.shutdown()


class Slow:
    def __init__(self):
        self.gate = threading.Event()
        self.deleted = 0

    def get(self, name):
        self.gate.wait(5)

    def set(self, name, value, px=None):
        raise ConnectionError("down")

    def delete(self, name):
        self.deleted += 1
        if self.deleted == 1:
            raise ConnectionError("down")


def test_every_command_has_a_time_limit_and_a_deletion_is_kept(caplog):
    client = Slow()
    one = RedisCopyStore(RedisCopy(client=client, timeout=0.05), "id", "k")
    started = time.monotonic()
    assert one.read() is None
    assert time.monotonic() - started < 2
    assert "did not answer" in caplog.text
    client.gate.set()
    with pytest.raises(ConnectionError):
        one.write(Snapshot("f"))
    one.clear()
    assert "was not deleted" in caplog.text
    # Done before the next read, by another instance too.
    assert RedisCopyStore(RedisCopy(client=client), "id", "k").read() is None
    assert client.deleted == 2


def test_options():
    for options in ({}, {"url": "redis://x", "client": object()}):
        with pytest.raises(ValueError):
            RedisCopy(**options)
