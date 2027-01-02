"""Where the flags come from: the sync stream of the edge (docs/PROVIDERS.md, section 3)."""

import logging
import os
import re
import ssl
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol

import grpc
from google.protobuf import json_format

from . import _proto
from ._values import trim, whole_floats


@dataclass(frozen=True)
class Snapshot:
    """All flags of a project in the format of flagd, and what the edge adds to every evaluation."""

    flags: str
    context: dict[str, Any] | None = None


@dataclass(frozen=True)
class Failure:
    # The edge answered and said no. Otherwise it could not be reached, and a copy may be used.
    refused: bool
    message: str
    # Nothing will ever make it work, such as settings that cannot be used.
    fatal: bool = False


class SourceListener(Protocol):
    def snapshot(self, snapshot: Snapshot) -> None: ...

    def failure(self, failure: Failure) -> None: ...


class FlagSource(Protocol):
    def watch(self, listener: SourceListener) -> Callable[[], None]:
        """Delivers snapshots and failures until the returned function is called. Does not raise."""
        ...


REFUSED = frozenset(
    (
        grpc.StatusCode.INVALID_ARGUMENT,
        grpc.StatusCode.NOT_FOUND,
        grpc.StatusCode.PERMISSION_DENIED,
        grpc.StatusCode.UNAUTHENTICATED,
    )
)
MAX_MESSAGE = 128 * 1024 * 1024
# A stream that lasted this long was working: the next failure starts again with the short pause.
STABLE = 10.0
_HEADER = re.compile(r"[\x20-\x7e]*\Z")

CHANNEL_OPTIONS = (
    ("grpc.keepalive_time_ms", 30_000),
    # The stream sends nothing for long times, and is pinged all the same.
    ("grpc.http2.max_pings_without_data", 0),
    ("grpc.max_receive_message_length", MAX_MESSAGE),
    # Each attempt connects anew: the pause between attempts is the one of the provider.
    ("grpc.use_local_subchannel_pool", 1),
)


def _certificates_in(directory: str) -> list[str]:
    """The PEM files of a directory of certificates."""
    found = []
    try:
        names = sorted(os.listdir(directory))
    except OSError:
        return found
    for name in names:
        try:
            with open(os.path.join(directory, name), encoding="ascii") as file:
                text = file.read()
        except (OSError, UnicodeDecodeError):
            continue
        if "-----BEGIN CERTIFICATE-----" in text:
            found.append(text.rstrip() + "\n")
    return found


def bundled_roots() -> bytes:
    """The list that comes with gRPC. Some distributions build gRPC without it."""
    try:
        return (Path(grpc.__file__).parent / "_cython" / "_credentials" / "roots.pem").read_bytes()
    except OSError:
        return b""


def trusted_roots() -> bytes | None:
    """What `tls=True` trusts: the list that comes with gRPC, and in addition the certificates of
    the system, of SSL_CERT_FILE and of SSL_CERT_DIR, such as the authority of an organization.

    Neither list is enough alone: Windows fetches most of its roots only when its own programs
    need them. `None` leaves gRPC with its default: nothing to add, or
    GRPC_DEFAULT_SSL_ROOTS_FILE_PATH says what to trust."""
    if os.environ.get("GRPC_DEFAULT_SSL_ROOTS_FILE_PATH"):
        return None
    # The store of Windows, or the file of the system or of SSL_CERT_FILE.
    system = [
        ssl.DER_cert_to_PEM_cert(der) for der in ssl.create_default_context().get_ca_certs(binary_form=True)
    ]
    # Python reads a directory of certificates only when a connection needs one.
    directories = os.environ.get("SSL_CERT_DIR")
    if not directories and not system:
        directories = ssl.get_default_verify_paths().capath
    for directory in (directories or "").split(os.pathsep):
        if directory:
            system += _certificates_in(directory)
    if not system:
        return None
    return bundled_roots().rstrip() + b"\n" + "".join(system).encode("ascii")


class GrpcSource:
    def __init__(
        self,
        address: str,
        key: str,
        project: str | None = None,
        tls: bool | bytes = False,
        backoff: float = 0.5,
        max_backoff: float = 30.0,
        logger: logging.Logger | None = None,
        monotonic: Callable[[], float] = time.monotonic,
    ) -> None:
        self._address = address
        self._key = key
        self._project = project
        self._tls = tls
        self._backoff = backoff
        self._max_backoff = max_backoff
        self._logger = logger or logging.getLogger("biatec_feature_provider")
        self._monotonic = monotonic

    def _settings(self):
        """The metadata and the credentials, or raises when no attempt can ever be made."""
        if not self._address:
            raise ValueError("there is no address")
        key = trim(self._key)
        if not _HEADER.match(key):
            raise ValueError("the key cannot be a header value")
        metadata = [("authorization", f"Bearer {key}")]
        if self._project:
            if not _HEADER.match(self._project):
                raise ValueError("the project cannot be a header value")
            metadata.append(("flagd-selector", f"flagSetId={self._project}"))
        credentials = None
        if self._tls:
            if isinstance(self._tls, bool):
                roots = trusted_roots()
            else:
                roots = bytes(self._tls)
                # gRPC would only fail to connect, again and again, with certificates that cannot be read.
                ssl.create_default_context().load_verify_locations(cadata=roots.decode("ascii"))
            credentials = grpc.ssl_channel_credentials(root_certificates=roots)
        return metadata, credentials

    def watch(self, listener: SourceListener) -> Callable[[], None]:
        try:
            metadata, credentials = self._settings()
        except Exception as error:
            listener.failure(Failure(refused=True, fatal=True, message=f"the settings cannot be used: {error}"))
            return lambda: None

        stopped = threading.Event()
        lock = threading.Lock()
        current: list[Any] = [None]

        def stop() -> None:
            with lock:
                stopped.set()
                if current[0] is not None:
                    current[0].cancel()

        def attempt() -> Failure:
            if credentials is None:
                channel = grpc.insecure_channel(self._address, options=CHANNEL_OPTIONS)
            else:
                channel = grpc.secure_channel(self._address, credentials, options=CHANNEL_OPTIONS)
            try:
                method = channel.unary_stream(
                    _proto.METHOD,
                    request_serializer=_proto.SyncFlagsRequest.SerializeToString,
                    response_deserializer=_proto.SyncFlagsResponse.FromString,
                )
                with lock:
                    if stopped.is_set():
                        return Failure(refused=False, message="stopped")
                    current[0] = call = method(_proto.SyncFlagsRequest(), metadata=metadata)
                for message in call:
                    if stopped.is_set():
                        break
                    context = None
                    if message.HasField("sync_context"):
                        context = whole_floats(json_format.MessageToDict(message.sync_context))
                    listener.snapshot(Snapshot(message.flag_configuration, context))
                return Failure(refused=False, message="the edge closed the stream")
            except grpc.RpcError as error:
                code = error.code()
                return Failure(refused=code in REFUSED, message=error.details() or code.name)
            finally:
                channel.close()

        def run() -> None:
            pause = self._backoff
            while not stopped.is_set():
                opened = self._monotonic()
                try:
                    failure = attempt()
                    if stopped.is_set():
                        return
                    if self._monotonic() - opened >= STABLE:
                        pause = self._backoff
                    listener.failure(failure)
                except Exception:
                    # The thread must go on: without it the flags would never change again.
                    self._logger.exception("Biatec Feature: the stream of the edge failed")
                stopped.wait(pause)
                pause = min(pause * 2, self._max_backoff)

        threading.Thread(target=run, name="biatec-feature-sync", daemon=True).start()
        return stop
