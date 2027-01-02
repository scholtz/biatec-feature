"""Against the real edge: the all-in-one image of this repository, which the test starts and
removes. Needs Docker.

    python -m pytest e2e

BIATEC_IMAGE chooses the image, for example one built from this checkout.
"""

import json
import os
import secrets
import socket
import subprocess
import time
import urllib.error
import urllib.request

import pytest
from openfeature import api
from openfeature.evaluation_context import EvaluationContext
from openfeature.track import TrackingEventDetails

from biatec_feature_provider import BiatecFeatureProvider, DirectoryCopy, EventCollector, events

IMAGE = os.environ.get("BIATEC_IMAGE", "ghcr.io/scholtz/biatec-feature/all-in-one:1.1.0")
PASSWORD = "local-only-password"


def free_port() -> int:
    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        return server.getsockname()[1]


def until(check, seconds=120.0):
    end = time.monotonic() + seconds
    failure = None
    while time.monotonic() < end:
        try:
            result = check()
            if result:
                return result
        except Exception as error:
            failure = error
        time.sleep(0.2)
    raise AssertionError(f"nothing happened within {seconds} s: {failure}")


def docker(*args):
    return subprocess.run(["docker", *args], check=True, capture_output=True, text=True).stdout


class Admin:
    def __init__(self, base):
        self.base = f"{base}/api/v1"
        self.cookie = ""
        answer = self.raw("POST", "/auth/login", {"username": "admin", "password": PASSWORD, "method": "local"})
        self.cookie = answer.headers["Set-Cookie"].split(";")[0]

    def raw(self, method, path, body=None):
        headers = {"Content-Type": "application/json", "X-Biatec-Client": "e2e", "Cookie": self.cookie}
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
        return urllib.request.urlopen(request, timeout=20)

    def call(self, method, path, body=None):
        with self.raw(method, path, body) as response:
            text = response.read()
        return json.loads(text) if text else None

    def serve(self, variant):
        path = "/projects/python/flags/checkout"
        version = self.call("GET", path)["environments"]["development"]["version"]
        self.call(
            "PUT",
            f"{path}/environments/development?version={version}",
            {"enabled": True, "fallthrough": {"variant": variant}, "off_variant": "off"},
        )


@pytest.fixture(scope="module")
def edge():
    name = f"bf-py-e2e-{secrets.token_hex(4)}"
    gui, sync, http = free_port(), free_port(), free_port()
    docker(
        "run", "-d", "--name", name,
        "-p", f"127.0.0.1:{gui}:8080", "-p", f"127.0.0.1:{sync}:8013", "-p", f"127.0.0.1:{http}:8016",
        "-e", "FLAGD_ADDR=0.0.0.0:8013", "-e", f"BOOTSTRAP_ADMIN_PASSWORD={PASSWORD}",
        "-e", 'CONTEXT_VALUES={"edgeRegion":"local"}', IMAGE,
    )
    try:
        until(lambda: "all-in-one: ready" in docker("logs", name), 180)
        admin = Admin(f"http://127.0.0.1:{gui}")
        admin.call("POST", "/projects", {"key": "python", "name": "Python"})
        admin.call("POST", "/projects/python/flags", {"key": "checkout", "type": "boolean"})
        admin.serve("on")
        key = admin.call(
            "POST", "/projects/python/sdk-keys", {"environment": "development", "kind": "server", "name": "e2e"}
        )["key"]
        yield {"name": name, "admin": admin, "key": key, "address": f"127.0.0.1:{sync}", "url": f"http://127.0.0.1:{http}", "gui": f"http://127.0.0.1:{gui}"}
    finally:
        subprocess.run(["docker", "rm", "-f", "-v", name], capture_output=True)


def test_with_a_real_edge(edge, tmp_path):
    statuses = []

    def transport(*args):
        statuses.append(events.send(*args))
        return statuses[-1]

    def provider(**options):
        return BiatecFeatureProvider(
            edge["address"],
            edge["key"] + "\n",
            project="python",
            copy=DirectoryCopy(directory=tmp_path),
            backoff=0.2,
            max_backoff=1,
            collector=lambda: EventCollector(edge["url"], edge["key"], transport=transport),
            **options,
        )

    until(lambda: api.set_provider_and_wait(provider()) or True)
    client = api.get_client()
    context = EvaluationContext("user-1")
    details = until(lambda: (d := client.get_boolean_details("checkout", False, context)).value and d)
    assert (details.variant, details.reason, details.error_code) == ("on", "STATIC", None)
    assert details.flag_metadata["flagSetId"] == "python"

    # A change arrives over the stream.
    edge["admin"].serve("off")
    until(lambda: client.get_boolean_value("checkout", True, context) is False)

    client.track("purchase", context, TrackingEventDetails(49.9, {"currency": "EUR"}))
    api.shutdown()
    assert statuses == [202]

    # A context that a JSON reader would refuse as it is: the edge takes the batch.
    other = EventCollector(edge["url"], edge["key"], transport=transport)
    other.exposure(
        "checkout", "on", {"targetingKey": "u", "na\ud800me": "\udfff", "huge": 10**400, "big": 2**70, "bigger": 10**300}, {"biatecExposure": True}
    )
    other.close()
    assert statuses == [202, 202]

    # A key that the edge does not know.
    with pytest.raises(Exception, match="refuses"):
        api.set_provider_and_wait(
            BiatecFeatureProvider(edge["address"], "not-a-key", project="python", connect_timeout=30)
        )

    # Without the edge, the copy.
    docker("stop", edge["name"])
    try:
        api.set_provider_and_wait(provider(connect_timeout=1))
        client = api.get_client()
        until(lambda: client.get_provider_status().value == "STALE", 10)
        assert client.get_boolean_value("checkout", True, context) is False
        docker("start", edge["name"])
        until(lambda: client.get_provider_status().value == "READY", 180)
    finally:
        api.shutdown()
