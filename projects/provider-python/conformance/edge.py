"""An edge that serves flags over the real sync protocol, for the tests."""

import json
import queue
import time
from concurrent import futures
from pathlib import Path

import grpc
from google.protobuf import struct_pb2

from biatec_feature_provider import BiatecFeatureProvider, _proto

ASSETS = Path(__file__).parents[3] / ".conformance" / "openfeature" / "assets"


def spec_file(path: str) -> str:
    try:
        return (ASSETS / path).read_text(encoding="utf-8")
    except OSError as error:
        raise RuntimeError(f"the specification is missing, run: node scripts/fetch-conformance.mjs ({error})")


class Edge:
    def __init__(self, flags=None, refuse: bool = False, context: dict | None = None) -> None:
        """Without flags the edge never sends any."""
        self.flags = flags
        self.refuse = refuse
        self.context = context
        self.port = 0
        self.server = None
        self.requests: list = []
        self._streams: list[queue.Queue] = []

    def start(self) -> "Edge":
        handler = grpc.method_handlers_generic_handler(
            "flagd.sync.v1.FlagSyncService",
            {
                "SyncFlags": grpc.unary_stream_rpc_method_handler(
                    self._sync,
                    request_deserializer=_proto.SyncFlagsRequest.FromString,
                    response_serializer=_proto.SyncFlagsResponse.SerializeToString,
                )
            },
        )
        self.server = grpc.server(futures.ThreadPoolExecutor(max_workers=32))
        self.server.add_generic_rpc_handlers((handler,))
        self.port = self.server.add_insecure_port(f"127.0.0.1:{self.port}")
        self.server.start()
        return self

    def _message(self, flags):
        message = _proto.SyncFlagsResponse(
            flag_configuration=flags if isinstance(flags, str) else json.dumps({"flags": flags})
        )
        if self.context is not None:
            struct = struct_pb2.Struct()
            struct.update(self.context)
            message.sync_context.CopyFrom(struct)
        return message

    def _sync(self, request, context):
        self.requests.append((request, dict(context.invocation_metadata())))
        if self.refuse:
            context.abort(grpc.StatusCode.UNAUTHENTICATED, "the key is not valid")
        messages: queue.Queue = queue.Queue()
        self._streams.append(messages)
        context.add_callback(lambda: messages.put(None))
        if self.flags is not None:
            messages.put(self._message(self.flags))
        while (message := messages.get()) is not None:
            yield message
        if messages in self._streams:
            self._streams.remove(messages)

    def change(self, flags) -> None:
        self.flags = flags
        for stream in list(self._streams):
            stream.put(self._message(flags))

    def stop(self) -> None:
        if self.server:
            for stream in list(self._streams):
                stream.put(None)
            self.server.stop(0).wait()
        self.server = None
        self._streams.clear()

    restart = start

    @property
    def address(self) -> str:
        return f"127.0.0.1:{self.port}"

    def provider(self, cls=BiatecFeatureProvider, **options):
        return cls(**{"address": self.address, "key": "server-key", "backoff": 0.05, "max_backoff": 0.2, **options})


def until(check, seconds: float = 5.0) -> None:
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.01)
    raise AssertionError(f"nothing happened within {seconds} s")
