"""What a review of the provider found, so that it stays fixed."""

import json
import os
import shutil
import subprocess
import sys
import textwrap
import threading
import time
from concurrent import futures
from pathlib import Path

import grpc
import pytest
from conftest import ON_OFF, Events, FakeSource, FakeStore, document, make, until
from openfeature.exception import GeneralError

from biatec_feature_provider import (
    DirectoryCopy,
    EventCollector,
    Failure,
    GrpcSource,
    RedisCopy,
    RedisCopyStore,
    Saved,
    Snapshot,
    _proto,
)
from biatec_feature_provider.engine import EngineHost
from biatec_feature_provider.flags import time_dependent
from biatec_feature_provider.source import bundled_roots, trusted_roots

SOURCE = Path(__file__).parents[1] / "src"


# ---- events


def test_a_key_that_cannot_be_written_does_not_stop_the_delivery():
    sent = []
    one = EventCollector("http://edge", "k", flush_interval=0.01, transport=lambda u, h, body, t: sent.append(body) or 202)
    one.exposure("f", "on", {"targetingKey": "\ud800"}, {"biatecExposure": True})
    one.exposure("f", "\ud800", {"targetingKey": "u"}, {"experiment": "e"})
    assert one.dropped == 2 and not one._exposures
    # Whatever else ends up in the queue is dropped, and the rest is delivered.
    with one._lock:
        one._exposures.append((next(one._sequence), {"flag": "\ud800", "context": {}}))
        one._queued_contexts += 1
    one.exposure("f", "on", {"targetingKey": "u"}, {"biatecExposure": True})
    until(lambda: sent)
    assert json.loads(sent[0])["exposures"][0]["targetingKey"] == "u"
    assert one._queued_contexts == 0 and one._thread.is_alive()
    one.close()


def test_the_thread_of_the_events_survives_an_error():
    one = EventCollector("http://edge", "k", flush_interval=0.01, transport=lambda *a: 202)
    calls = []

    def flush():
        calls.append(1)
        raise RuntimeError("no")

    one.flush = flush
    until(lambda: len(calls) > 2)
    one._stopped.set()


def test_an_exposure_without_room_is_reported_later(monkeypatch):
    monkeypatch.setattr("biatec_feature_provider.events.MAX_QUEUE", 1)
    sent = []
    one = EventCollector("http://edge", "k", flush_interval=60, transport=lambda u, h, body, t: sent.append(body) or 202)
    for key in ("a", "b"):
        one.exposure("f", "on", {"targetingKey": key}, {"experiment": "e"})
    one.flush()
    one.exposure("f", "on", {"targetingKey": "b"}, {"experiment": "e"})
    one.close()
    assert [json.loads(body)["exposures"][0]["targetingKey"] for body in sent] == ["a", "b"]


# ---- the start


def test_a_refused_copy_is_gone_when_the_start_has_failed():
    store = FakeStore()
    slow = store.clear

    def clear():
        time.sleep(0.2)
        slow()

    store.clear = clear
    provider, _ = make(FakeSource(Failure(True, "revoked")), store=store)
    with pytest.raises(GeneralError):
        provider.initialize()
    assert store.clears == 1


def test_a_refused_copy_is_gone_when_the_process_ends_at_once(tmp_path):
    script = textwrap.dedent(
        """
        import sys, time
        from biatec_feature_provider import BiatecFeatureProvider, DirectoryCopy, Failure, Snapshot, DiskCopyStore
        class Source:
            def __init__(self, first): self.first = first
            def watch(self, listener):
                if isinstance(self.first, Snapshot): listener.snapshot(self.first)
                else: listener.failure(self.first)
                return lambda: None
        slow = DiskCopyStore.clear
        DiskCopyStore.clear = lambda self: (time.sleep(0.3), slow(self))
        first = Snapshot('{"flags":{}}') if sys.argv[2] == "save" else Failure(True, "revoked")
        provider = BiatecFeatureProvider("e:1", "k", copy=DirectoryCopy(directory=sys.argv[1]), source=Source(first))
        try:
            provider.initialize()
        except Exception:
            sys.exit(0)
        provider.shutdown()
        """
    )
    run = lambda what: subprocess.run(
        [sys.executable, "-c", script, str(tmp_path), what], env={**os.environ, "PYTHONPATH": str(SOURCE)}, check=True
    )
    run("save")
    assert len(os.listdir(tmp_path)) == 1
    run("refuse")
    assert os.listdir(tmp_path) == []


@pytest.mark.parametrize("saved_at", [10**400, float("inf"), float("nan")])
def test_a_time_that_cannot_be_computed_with_is_no_copy(tmp_path, saved_at):
    options = {"copy": DirectoryCopy(directory=tmp_path, max_age=60), "connect_timeout": 0.1}
    provider, _ = make(**options)
    provider.initialize()
    provider.shutdown()
    until(lambda: os.listdir(tmp_path))
    file = tmp_path / os.listdir(tmp_path)[0]
    content = json.loads(file.read_text())
    content["savedAt"] = saved_at
    file.write_text(json.dumps(content))
    again, _ = make(FakeSource(Failure(False, "away")), **options)
    with pytest.raises(GeneralError):
        again.initialize()


def test_a_copy_of_a_given_store_that_breaks_the_start_is_no_copy():
    provider, _ = make(
        FakeSource(Failure(False, "away")),
        store=FakeStore(Saved(document(), None, 10**400)),
        copy=DirectoryCopy(directory=".", max_age=60),
        connect_timeout=0.1,
    )
    with pytest.raises(GeneralError):
        provider.initialize()


def test_a_second_start_succeeds_once_flags_have_arrived():
    provider, source = make(FakeSource(), connect_timeout=0.01)
    with pytest.raises(GeneralError):
        provider.initialize()
    with pytest.raises(GeneralError):
        provider.initialize()
    source.send()
    events = Events(provider)
    provider.initialize()
    source.fail()
    provider.initialize()
    assert events.names == ["STALE"]
    provider.get_metadata()
    until(lambda: events.names == ["STALE", "STALE"])


# ---- the time


def test_evaluators_that_use_each_other_are_read_once():
    # Each uses the next one twice, and the last one the first: 2^60 paths.
    evaluators = {f"e{i}": {"or": [{"$ref": f"e{i + 1}"}, {"$ref": f"e{i + 1}"}]} for i in range(60)}
    evaluators["e60"] = {"or": [{"$ref": "e0"}, {"var": "a"}]}
    definition = {"flags": {"f": {"targeting": {"$ref": "e0"}}}, "$evaluators": evaluators}
    assert time_dependent(definition) == set()
    evaluators["e60"] = {"or": [{"$ref": "e0"}, {"var": "$flagd.timestamp"}]}
    assert time_dependent(definition) == {"f"}
    assert time_dependent(definition, skip={"f"}) == set()


def test_the_time_is_only_looked_for_with_the_cache(monkeypatch):
    calls = []
    monkeypatch.setattr("biatec_feature_provider.flags.time_dependent", lambda *a: calls.append(a) or set())
    provider, _ = make()
    provider.initialize()
    assert calls == []
    cached, _ = make(cache=True)
    cached.initialize()
    assert len(calls) == 1


# ---- the engine and fork


def test_the_engine_stays_broken_until_the_flags_are_loaded_again(monkeypatch):
    instance = EngineHost()
    instance.load(document().encode())
    instance._broken = True
    call = instance._call
    monkeypatch.setattr(instance, "_call", lambda name, data: {"error": {}})
    for _ in range(2):
        with pytest.raises(RuntimeError):
            instance.evaluate(b'{"flag":"on","now":0}')
    monkeypatch.setattr(instance, "_call", call)
    assert instance.evaluate(b'{"flag":"on","now":0}')["value"] is True


def test_new_locks_in_a_child():
    provider, _ = make(store=FakeStore(), cache=True, url="http://127.0.0.1:1", close_timeout=0.2)
    provider.initialize()
    engine = provider._flags._engine
    held = [provider._changed, engine._lock, provider._cache._lock, provider._collector._lock, provider._writer._lock]
    engine._lock.acquire()
    for one in (provider, engine, provider._cache, provider._collector, provider._writer):
        one._after_fork()
    assert all(new is not old for new, old in zip(
        [provider._changed, engine._lock, provider._cache._lock, provider._collector._lock, provider._writer._lock], held
    ))
    assert engine._broken
    assert provider.resolve_boolean_details("on", False).value is True
    provider.shutdown()


@pytest.mark.skipif(not hasattr(os, "fork"), reason="no fork")
def test_a_forked_child_does_not_hang():
    script = textwrap.dedent(
        """
        import os, threading
        from biatec_feature_provider import BiatecFeatureProvider, Snapshot
        class Source:
            def watch(self, listener):
                listener.snapshot(Snapshot('{"flags":{"f":{"state":"ENABLED","variants":{"a":true},"defaultVariant":"a"}}}'))
                return lambda: None
        provider = BiatecFeatureProvider("e:1", "k", source=Source(), cache=True)
        provider.initialize()
        held = threading.Event()
        def hold():
            with provider._flags._engine._lock, provider._changed:
                held.set()
                threading.Event().wait(5)
        threading.Thread(target=hold, daemon=True).start()
        held.wait()
        child = os.fork()
        if child == 0:
            ok = provider.resolve_boolean_details("f", False).value is True
            provider.shutdown()
            os._exit(0 if ok else 1)
        os._exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]))
        """
    )
    subprocess.run([sys.executable, "-c", script], env={**os.environ, "PYTHONPATH": str(SOURCE)}, check=True, timeout=30)


# ---- TLS


@pytest.fixture(scope="module")
def certificate(tmp_path_factory):
    openssl = shutil.which("openssl")
    if not openssl:
        pytest.skip("no openssl")
    directory = tmp_path_factory.mktemp("tls")
    key, cert = directory / "key.pem", directory / "cert.pem"
    subprocess.run(
        [openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(key), "-out", str(cert),
         "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"],
        check=True,
        capture_output=True,
        env={**os.environ, "MSYS_NO_PATHCONV": "1"},
    )
    return key.read_bytes(), cert


def test_tls_trusts_what_the_system_trusts(certificate, monkeypatch):
    key, cert = certificate

    def sync(request, context):
        yield _proto.SyncFlagsResponse(flag_configuration=json.dumps({"flags": {"on": ON_OFF}}))
        threading.Event().wait(1)

    server = grpc.server(futures.ThreadPoolExecutor(max_workers=8))
    handler = grpc.unary_stream_rpc_method_handler(
        sync,
        request_deserializer=_proto.SyncFlagsRequest.FromString,
        response_serializer=_proto.SyncFlagsResponse.SerializeToString,
    )
    server.add_generic_rpc_handlers((grpc.method_handlers_generic_handler("flagd.sync.v1.FlagSyncService", {"SyncFlags": handler}),))
    port = server.add_secure_port("127.0.0.1:0", grpc.ssl_server_credentials([(key, cert.read_bytes())]))
    server.start()

    def outcome(**options):
        seen: list = []

        class Listener:
            snapshot = failure = staticmethod(seen.append)

        stop = GrpcSource(f"localhost:{port}", "k", backoff=0.05, **options).watch(Listener())
        until(lambda: seen, 15)
        stop()
        return seen[0]

    try:
        # Not trusted by anybody yet.
        assert isinstance(outcome(tls=True), Failure)
        assert isinstance(outcome(tls=cert.read_bytes()), Snapshot)
        # As a certificate authority that an organization installed.
        monkeypatch.setenv("SSL_CERT_FILE", str(cert))
        assert isinstance(outcome(tls=True), Snapshot)
    finally:
        server.stop(0)


def test_where_the_trusted_roots_come_from(certificate, monkeypatch, tmp_path):
    _, cert = certificate
    ours = cert.read_text().split("-----")[2].strip().encode()
    monkeypatch.delenv("SSL_CERT_DIR", raising=False)
    # Nothing of gRPC's list is lost, whatever the system has.
    assert trusted_roots().startswith(bundled_roots().rstrip())
    assert bundled_roots().count(b"BEGIN CERTIFICATE") > 50
    (tmp_path / "a.pem").write_bytes(cert.read_bytes())
    (tmp_path / "b.bin").write_bytes(b"\xff")
    (tmp_path / "c.txt").write_text("nothing")
    assert ours not in trusted_roots().replace(b"\r", b"")
    # SSL_CERT_DIR in addition to what is loaded.
    monkeypatch.setenv("SSL_CERT_DIR", os.pathsep.join([str(tmp_path / "missing"), str(tmp_path)]))
    assert ours in trusted_roots().replace(b"\r", b"")
    monkeypatch.delenv("SSL_CERT_DIR")
    # A system with a directory and no file.
    monkeypatch.setattr("ssl.SSLContext.get_ca_certs", lambda self, binary_form=False: [])
    paths = type("Paths", (), {"capath": str(tmp_path), "cafile": None})
    monkeypatch.setattr("ssl.get_default_verify_paths", lambda: paths)
    assert trusted_roots().count(b"BEGIN CERTIFICATE") == bundled_roots().count(b"BEGIN CERTIFICATE") + 1
    paths.capath = None
    assert trusted_roots() is None
    monkeypatch.setenv("GRPC_DEFAULT_SSL_ROOTS_FILE_PATH", str(cert))
    assert trusted_roots() is None
    # A gRPC that was built without its list.
    monkeypatch.setattr("grpc.__file__", str(tmp_path / "__init__.py"))
    assert bundled_roots() == b""


# ---- Redis: a write that arrives late


class LateRedis:
    """SET waits until it is let through, as behind a server that does not answer."""

    def __init__(self):
        self.data: dict = {}
        self.gate = threading.Event()
        # The answer to SET, after it was stored.
        self.answer = threading.Event()
        self.answer.set()
        self.log: list = []
        self.fail_deletes = False
        self.deletes = 0

    def get(self, name):
        return self.data.get(name)

    def set(self, name, value, px=None):
        self.gate.wait(5)
        self.data[name] = value
        self.log.append("set")
        self.answer.wait(5)

    def delete(self, name):
        self.log.append("delete")
        self.deletes += 1
        if self.fail_deletes:
            raise ConnectionError("down")
        self.data.pop(name, None)


def test_a_write_that_arrives_after_the_deletion_is_deleted_again():
    client = LateRedis()
    one = RedisCopyStore(RedisCopy(client=client, timeout=0.05), "late", "k")
    with pytest.raises(TimeoutError):
        one.write(Snapshot("f"))
    one.clear()
    # The write had not returned yet: deleted twice, as its fate is not known.
    assert client.deletes == 2
    client.gate.set()
    until(lambda: client.deletes == 3)
    assert client.data == {}


def test_a_late_write_is_remembered_until_it_is_deleted():
    client = LateRedis()
    one = RedisCopyStore(RedisCopy(client=client, timeout=0.05), "kept", "k")
    with pytest.raises(TimeoutError):
        one.write(Snapshot("f"))
    one.clear()
    client.fail_deletes = True
    client.gate.set()
    until(lambda: client.deletes == 3)
    assert client.data
    client.fail_deletes = False
    # Deleted before it could be read, also by another instance.
    assert RedisCopyStore(RedisCopy(client=client), "kept", "k").read() is None
    assert client.data == {}


def test_the_deletion_waits_for_a_write_that_returns_soon():
    client = LateRedis()
    one = RedisCopyStore(RedisCopy(client=client, timeout=0.2), "soon", "k")
    with pytest.raises(TimeoutError):
        one.write(Snapshot("f"))
    threading.Timer(0.05, client.gate.set).start()
    one.clear()
    # The deletion came after the write.
    assert client.log[0] == "set" and client.data == {}


def test_a_write_that_was_stored_but_not_answered_is_not_read():
    client = LateRedis()
    client.answer.clear()
    one = RedisCopyStore(RedisCopy(client=client, timeout=0.05), "unanswered", "k")
    with pytest.raises(TimeoutError):
        one.write(Snapshot("f"))
    one.clear()
    # Also a read in between keeps the note.
    assert one.read() is None
    client.gate.set()
    until(lambda: "set" in client.log)
    assert RedisCopyStore(RedisCopy(client=client), "unanswered", "k").read() is None
    assert client.data == {}
    client.answer.set()
    until(lambda: client.log[-1] == "delete" and not one._deletions.of(one.name))


# ---- exposure context


def test_a_context_that_json_readers_refuse_does_not_spoil_the_batch():
    sent = []
    one = EventCollector("http://edge", "k", flush_interval=60, transport=lambda u, h, body, t: sent.append(body) or 202)
    context = {"targetingKey": "u", "na\ud800me": ["x\udfff"], "huge": 10**400, "deep": {"\ud800": "\ud800"}}
    one.exposure("f", "on", context, {"biatecExposure": True})
    one.track("m", "u", 1, {"huge": 10**400})
    one.close()
    text = sent[0].decode("utf-8")
    assert "\\ud" not in text and "0" * 400 not in text
    body = json.loads(text)
    assert body["exposures"][0]["context"]["huge"] is None
    assert body["metrics"][0]["fields"] == {"huge": None}
