"""Hooks and helpers for what the Python SDK does not have (docs/PROVIDERS.md, section 9).

The SDK has the logging hook (`openfeature.hook.logging_hook.LoggingHook`), checks the
types of the answers, and `openfeature.api.shutdown()` resets everything, so there is
no helper for those.
"""

import logging
from collections.abc import Callable
from typing import Any

from openfeature.client import ClientMetadata, OpenFeatureClient
from openfeature.hook import Hook
from openfeature.telemetry import TelemetryAttribute, TelemetryBodyField, create_evaluation_event


class _TelemetryHook(Hook):
    def __init__(self, emit: Callable, exclude_value: bool, exclude_context_id: bool) -> None:
        self._emit = emit
        self._exclude_value = exclude_value
        self._exclude_context_id = exclude_context_id

    def finally_after(self, hook_context, details, hints) -> None:
        try:
            event = create_evaluation_event(hook_context, details)
            attributes: dict[str, Any] = {str(name): value for name, value in event.attributes.items()}
            body: dict[str, Any] = {str(name): value for name, value in event.body.items()}
            if self._exclude_value:
                body.pop(str(TelemetryBodyField.VALUE), None)
            if self._exclude_context_id:
                attributes.pop(str(TelemetryAttribute.CONTEXT_ID), None)
            self._emit(event.name, attributes, body)
        except Exception as error:
            logging.getLogger("biatec_feature_provider").debug(
                "Biatec Feature: telemetry of an evaluation failed: %s", error
            )


def telemetry_hook(
    emit: Callable[[str, dict, dict], None], *, exclude_value: bool = False, exclude_context_id: bool = False
) -> Hook:
    """The telemetry hook of Appendix D: one event `feature_flag.evaluation` for each evaluation.

    `emit` takes the name, the attributes and the body, for example to add an event to the
    current span of OpenTelemetry. The SDK builds such events but has no hook for them.
    """
    return _TelemetryHook(emit, exclude_value, exclude_context_id)


class _ImmutableClientMetadata(ClientMetadata):
    def __init__(self, domain: str | None) -> None:
        object.__setattr__(self, "name", None)
        object.__setattr__(self, "domain", domain)

    def __setattr__(self, name: str, value: Any) -> None:
        raise AttributeError("the metadata of a client cannot be changed")


def freeze_metadata(client: OpenFeatureClient) -> OpenFeatureClient:
    """Makes the metadata that hooks of this client see immutable (specification 4.2.2.2).

    The metadata of this provider is immutable without it. Returns the same client.
    """
    client.get_metadata = lambda: _ImmutableClientMetadata(client.domain)  # type: ignore[method-assign]
    return client
