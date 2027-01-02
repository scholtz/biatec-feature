"""Counts the scenarios. A scenario that is lost, or skipped without anybody deciding it,
fails the run as a failed one does."""

import pytest
from openfeature import api

# Every scenario of both suites has to pass; none is skipped, also not `@numeric-coercion`.
EXPECTED = {"test_appendix_b.py": 132, "test_provider_tck.py": 65}
_passed: dict[str, int] = {}


def pytest_runtest_logreport(report):
    if report.when == "call" and report.passed:
        name = report.nodeid.split("::")[0].split("/")[-1]
        _passed[name] = _passed.get(name, 0) + 1


def pytest_sessionfinish(session, exitstatus):
    config = session.config
    # Only a run of everything is counted.
    if config.option.keyword or config.option.markexpr or any("::" in str(a) for a in config.args):
        return
    print(f"\nconformance: {_passed}")
    if _passed != EXPECTED:
        print(f"conformance: expected {EXPECTED}")
        session.exitstatus = 1


@pytest.fixture
def world():
    """What the steps of one scenario share."""
    state = type("World", (), {})()
    state.context, state.levels, state.calls, state.events = {}, {}, {}, {}
    state.options, state.cache = None, False
    yield state
    api.shutdown()
