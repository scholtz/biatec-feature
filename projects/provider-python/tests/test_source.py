"""The sync stream, docs/PROVIDERS.md, section 3, against a server that speaks it."""

import sys
from pathlib import Path

import grpc
import pytest
from conftest import ON_OFF, until

from biatec_feature_provider import GrpcSource, _proto

sys.path.insert(0, str(Path(__file__).parents[1] / "conformance"))
from edge import Edge  # noqa: E402

PROTO = Path(__file__).parents[2] / "provider-js" / "proto"


class Listener:
    def __init__(self):
        self.snapshots, self.failures = [], []

    def snapshot(self, snapshot):
        self.snapshots.append(snapshot)

    def failure(self, failure):
        self.failures.append(failure)


def watch(address, key="server-key\n", **options):
    listener = Listener()
    return listener, GrpcSource(address, key, backoff=0.02, max_backoff=0.05, **options).watch(listener)


def test_request_and_snapshots():
    edge = Edge({"on": ON_OFF}, context={"region": "eu", "n": 5, "half": 0.5, "list": [1]}).start()
    listener, stop = watch(edge.address, project="shop")
    until(lambda: listener.snapshots)
    request, metadata = edge.requests[0]
    assert (request.provider_id, request.selector) == ("", "")
    assert metadata["authorization"] == "Bearer server-key"
    assert metadata["flagd-selector"] == "flagSetId=shop"
    context = listener.snapshots[0].context
    assert context == {"region": "eu", "n": 5, "half": 0.5, "list": [1]} and type(context["n"]) is int
    edge.change({})
    until(lambda: len(listener.snapshots) == 2)
    # Lost and found again.
    edge.stop()
    until(lambda: listener.failures)
    assert not listener.failures[0].refused
    edge.restart()
    until(lambda: len(listener.snapshots) == 3, 10)
    stop()
    edge.stop()


def test_refused_unreachable_and_stopped():
    edge = Edge(refuse=True).start()
    listener, stop = watch(edge.address)
    until(lambda: len(listener.failures) >= 2)
    assert listener.failures[0].refused and not listener.failures[0].fatal
    assert "key is not valid" in listener.failures[0].message
    stop()
    edge.stop()
    listener, stop = watch(edge.address)
    until(lambda: listener.failures)
    assert not listener.failures[0].refused
    stop()


def test_a_listener_that_fails_does_not_end_the_stream(caplog):
    edge = Edge({}).start()
    calls = []

    class Broken(Listener):
        def snapshot(self, snapshot):
            calls.append(snapshot)
            raise RuntimeError("no")

    stop = GrpcSource(edge.address, "k", backoff=0.01, monotonic=lambda: 0).watch(Broken())
    until(lambda: len(calls) >= 2)
    stop()
    edge.stop()


@pytest.mark.parametrize(
    "address,key,options",
    [
        ("", "k", {}),
        ("a:1", "a\nkey", {}),
        ("a:1", "klíč", {}),
        ("a:1", "k", {"project": "a\nb"}),
        ("a:1", "k", {"tls": b"not a certificate"}),
    ],
)
def test_settings_that_cannot_be_used(address, key, options):
    listener, stop = watch(address, key, **options)
    stop()
    assert listener.failures[0].fatal and listener.failures[0].refused


def test_tls_connects_securely():
    edge = Edge({}).start()
    listener, stop = watch(edge.address, tls=True)
    until(lambda: listener.failures)
    assert not listener.failures[0].refused and listener.snapshots == []
    stop()
    edge.stop()


def test_the_messages_are_those_of_the_contract(tmp_path):
    protoc = pytest.importorskip("grpc_tools.protoc")
    import grpc_tools
    from google.protobuf import descriptor_pb2

    out = tmp_path / "set"
    included = str(Path(grpc_tools.__file__).parent / "_proto")
    assert protoc.main(["protoc", f"-I{PROTO}", f"-I{included}", f"-o{out}", "sync.proto"]) == 0
    files = descriptor_pb2.FileDescriptorSet.FromString(out.read_bytes())
    messages = {m.name: m for m in files.file[0].message_type}
    for name, ours in (("SyncFlagsRequest", _proto.SyncFlagsRequest), ("SyncFlagsResponse", _proto.SyncFlagsResponse)):
        expected = [(f.name, f.number, f.type, f.type_name) for f in messages[name].field]
        actual = [(f.name, f.number, f.type, f".{f.message_type.full_name}" if f.message_type else "") for f in ours.DESCRIPTOR.fields]
        assert actual == expected
    assert [s.name for s in files.file[0].service] == ["FlagSyncService"]
    assert _proto.METHOD == f"/{files.file[0].package}.FlagSyncService/SyncFlags"
