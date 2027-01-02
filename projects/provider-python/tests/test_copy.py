"""The saved copy: the golden vectors of docs/PROVIDERS.md, section 6, and the directory."""

import json
import os
import re
from pathlib import Path

import pytest
from conftest import FakeSource, document, make, until

from biatec_feature_provider import DirectoryCopy, DiskCopyStore, Failure, Snapshot
from biatec_feature_provider._values import compact_json, trim
from biatec_feature_provider.copy_store import content_of, identity

CONTRACT = (Path(__file__).parents[3] / "docs" / "PROVIDERS.md").read_text(encoding="utf-8")
BODIES = re.findall(r"- Redis `body`: `(.*)`", CONTRACT)
IDS = re.findall(r"- `id`: `([0-9a-f]{64})`", CONTRACT)
MACS = re.findall(r"- Redis `mac`: `(.*)`", CONTRACT)
EXAMPLES = [
    ("server-key\n", None, "shop", '{"flags":{}}', {"region": "eu"}),
    (
        "\t server-<&>-key\xa0\n",
        "ž obchod <&>",
        "shop",
        '{"flags":{},"metadata":{"owner":"Žofia <&> /"}}',
        {"city": "Košice"},
    ),
]


@pytest.mark.parametrize("index", [0, 1])
def test_golden_vectors(index, tmp_path):
    key, domain, project, flags, context = EXAMPLES[index]
    copy_id = identity("edge.example.com:8013", project, key, domain)
    assert copy_id == IDS[index]
    body = compact_json(content_of(copy_id, Snapshot(flags, context), 1798900000))
    assert body == BODIES[index]
    from biatec_feature_provider import RedisCopy, RedisCopyStore

    store = RedisCopyStore(RedisCopy(url="redis://unused"), copy_id, key)
    assert store._sign(body) == MACS[index]
    assert DiskCopyStore(tmp_path, copy_id).path.endswith(f"{copy_id[:24]}.json")


def test_trim_and_compact_json():
    assert trim("\ufeff\u3000 k\x85 \u2028") == "k\x85"
    assert compact_json(["a\x01\b\u2028<\ud800"]) == '["a\\u0001\\b\u2028<\\ud800"]'


def test_file(tmp_path):
    directory = tmp_path / "copies"
    store = DiskCopyStore(directory, "a" * 64, clock=lambda: 5.0)
    assert store.read() is None
    store.write(Snapshot("flags", {"region": "eu"}))
    assert json.loads(Path(store.path).read_text()) == {
        "version": 1,
        "id": "a" * 64,
        "flags": "flags",
        "context": {"region": "eu"},
        "savedAt": 5000,
    }
    assert store.read().saved_at == 5000
    if os.name == "posix":
        assert os.stat(store.path).st_mode & 0o777 == 0o600
        assert os.stat(directory).st_mode & 0o777 == 0o700
    store.write(Snapshot("other"))
    assert store.read().context is None
    assert os.listdir(directory) == [os.path.basename(store.path)]
    store.clear()
    store.clear()
    assert store.read() is None


@pytest.mark.parametrize(
    "text",
    [
        "no json",
        "[]",
        '{"version":2}',
        '{"version":1,"id":"other","flags":"f","savedAt":1}',
        '{"version":1,"id":"ID","flags":1,"savedAt":1}',
        '{"version":1,"id":"ID","flags":"f","savedAt":true}',
    ],
)
def test_what_is_not_as_described_is_no_copy(tmp_path, text):
    store = DiskCopyStore(tmp_path, "ID")
    Path(store.path).write_text(text)
    assert store.read() is None


def test_a_file_of_another_user_is_not_used(tmp_path, monkeypatch):
    store = DiskCopyStore(tmp_path, "b" * 64)
    store.write(Snapshot("f"))
    monkeypatch.setattr(os, "getuid", lambda: 123456, raising=False)
    assert store.read() is None


def test_a_copy_that_could_not_be_deleted_is_not_used(tmp_path, monkeypatch):
    store = DiskCopyStore(tmp_path, "c" * 64)
    store.write(Snapshot("f"))
    with monkeypatch.context() as patch:
        patch.setattr(os, "remove", lambda path: (_ for _ in ()).throw(PermissionError("busy")))
        store.clear()
        # Another instance that uses the same file knows it too.
        assert DiskCopyStore(tmp_path, "c" * 64).read() is None
        assert os.path.exists(store.path)
    assert store.read() is None
    assert not os.path.exists(store.path)
    store.write(Snapshot("again"))
    assert store.read().flags == "again"


def test_a_failed_write_leaves_no_temporary_file(tmp_path, monkeypatch):
    store = DiskCopyStore(tmp_path, "d" * 64)
    monkeypatch.setattr(os, "replace", lambda *a: (_ for _ in ()).throw(PermissionError("busy")))
    with pytest.raises(PermissionError):
        store.write(Snapshot("f"))
    assert os.listdir(tmp_path) == []


def test_the_provider_uses_a_directory_for_each_domain(tmp_path):
    options = {"copy": DirectoryCopy(directory=tmp_path), "domain_scoped": True, "connect_timeout": 0.05}
    provider, _ = make(**options)
    provider.initialize(domain="shop")
    provider.shutdown()
    until(lambda: len(os.listdir(tmp_path)) == 1)
    again, _ = make(FakeSource(Failure(False, "away")), domain="shop", **options)
    again.initialize()
    assert again.resolve_boolean_details("on", False).value is True
    other, _ = make(FakeSource(Failure(False, "away")), domain="other", **options)
    with pytest.raises(Exception):
        other.initialize()
    again.shutdown()
    assert identity("a", None, "k") != identity("a", None, "k", "d")
