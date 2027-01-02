"""Exposure and tracking, docs/PROVIDERS.md, section 8."""

import json
import threading
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from biatec_feature_provider import EventCollector, events

MEASURED = {"biatecExposure": True}


class Edge:
    def __init__(self, *statuses):
        self.statuses = list(statuses)
        self.requests = []

    def __call__(self, url, headers, body, timeout):
        self.requests.append((url, headers, json.loads(body), len(body)))
        status = self.statuses.pop(0) if self.statuses else 202
        if isinstance(status, Exception):
            raise status
        return status

    def of(self, name):
        return [event for request in self.requests for event in request[2][name]]


def collector(edge, **options):
    return EventCollector("http://edge:8080/", "key", transport=edge, flush_interval=60, **options)


def test_exposures():
    edge = Edge()
    one = collector(edge)
    context = {"targetingKey": "u", "plan": "pro"}
    one.exposure("f", "on", context, MEASURED)
    one.exposure("f", "on", context, MEASURED)
    # Each different context, at most three times.
    for plan in ("a", "b", "c", "d"):
        one.exposure("f", "on", {**context, "plan": plan}, MEASURED)
    # Decided by the edge: without context, and measured anew.
    one.exposure("g", "on", context, {"experiment": "e1"})
    one.exposure("g", "on", context, {"experiment": "e2"})
    one.exposure("f", "on", {}, MEASURED)
    one.exposure("f", "", context, MEASURED)
    one.exposure("f", "on", context, {})
    one.exposure("h", "on", {"targetingKey": "u", "big": "x" * 9000}, MEASURED)
    one.close()
    sent = edge.of("exposures")
    assert [e.get("context", {}).get("plan") for e in sent] == ["pro", "a", "b", None, None]
    assert one.dropped == 1
    url, headers, _, _ = edge.requests[0]
    assert url == "http://edge:8080/v1/events" and headers["Authorization"] == "Bearer key"


def test_tracked_events_and_custom_fields():
    edge = Edge()
    one = collector(edge)
    at = datetime(2027, 1, 2, tzinfo=timezone.utc)
    one.track("a", "u", None, {"at": at, "n": float("nan"), "l": [1, {"x": None}]})
    one.track("b", "u", 49.9, {})
    circle: list = []
    circle.append(circle)
    refused = [
        {str(i): i for i in range(21)},
        {"x" * 101: 1},
        {"a": {"b": {"c": {"d": {"e": {}}}}}},
        {"a": "x" * 2048},
        {"a": "\0"},
        {"a": "\ud800"},
        {"a": circle},
        {1: 2},
    ]
    for fields in refused:
        one.track("c", "u", 1, fields)
    for name, key, value in (
        ("", "u", 1),
        ("x" * 101, "u", 1),
        ("a\0", "u", 1),
        ("a", 3, 1),
        ("a", "u", float("inf")),
        ("a", "u", 2e15),
        ("a", "u", True),
    ):
        one.track(name, key, value, None)
    one.close()
    sent = edge.of("metrics")
    assert sent[0] == {
        "name": "a",
        "targetingKey": "u",
        "value": 1,
        "fields": {"at": "2027-01-02T00:00:00.000Z", "n": None, "l": [1, {"x": None}]},
    }
    assert sent[1] == {"name": "b", "targetingKey": "u", "value": 49.9}
    assert len(sent) == 2 + len(refused) and all("fields" not in e for e in sent[2:])
    assert one.dropped_fields == len(refused)


@pytest.mark.parametrize("problem", [429, 500, OSError("unreachable")])
def test_what_was_not_delivered_is_kept_in_order(problem):
    edge = Edge(problem)
    one = collector(edge)
    one.exposure("f", "on", {"targetingKey": "u"}, MEASURED)
    one.track("m", "u")
    one.flush()
    assert len(edge.requests) == 1
    one.close()
    assert edge.requests[1][2] == edge.requests[0][2]


def test_other_answers_drop_them():
    edge = Edge(400)
    one = collector(edge)
    one.track("m", "u")
    one.close()
    one.flush()
    assert len(edge.requests) == 1


def test_batches_and_a_metric_never_overtakes_an_exposure():
    edge = Edge()
    one = collector(edge)
    for i in range(120):
        one.exposure("f", "on", {"targetingKey": f"u{i}"}, MEASURED)
        one.track("m", f"u{i}", fields={"big": "x" * 1900})
    one.close()
    seen = set()
    for _, _, body, size in edge.requests:
        assert size <= 200_000
        assert sum("context" in e for e in body["exposures"]) <= 50
        seen.update(e["targetingKey"] for e in body["exposures"])
        assert all(m["targetingKey"] in seen for m in body["metrics"])
    assert len(edge.of("metrics")) == 120 and len(edge.requests) > 2


def test_memory_is_bounded(monkeypatch):
    monkeypatch.setattr(events, "MAX_QUEUE", 3)
    monkeypatch.setattr(events, "MAX_QUEUED_CONTEXTS", 2)
    edge = Edge()
    one = collector(edge)
    for i in range(10):
        one.exposure("f", "on", {"targetingKey": f"u{i}"}, MEASURED)
        one.exposure("g", "on", {"targetingKey": f"u{i}"}, {"experiment": "e"})
        one.track("m", "u")
    one.close()
    assert len(edge.of("metrics")) == 3 and len(edge.of("exposures")) == 3


def test_delivers_in_the_background_and_over_http():
    received = threading.Event()
    statuses = [302, 202]

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(statuses.pop(0))
            self.send_header("Location", "http://127.0.0.1:1/")
            self.end_headers()
            received.set()

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}"
    one = EventCollector(url, "key", flush_interval=0.01)
    one.track("m", "u")
    assert received.wait(5)
    one.track("m", "u")
    one.close()
    assert events.send(url, {}, b"{}", 5) if statuses else True
    server.shutdown()
