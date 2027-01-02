"""A forked child has the locks of its parent, possibly held by a thread that it does not have.

The objects registered here get new ones, so that the child does not hang. The sync stream
does not survive a fork: set the provider in each worker (README).
"""

import os
import weakref

_objects: "weakref.WeakSet" = weakref.WeakSet()


def register(instance) -> None:
    """`instance._after_fork()` runs in a child."""
    _objects.add(instance)


def _in_child() -> None:
    for instance in list(_objects):
        instance._after_fork()


if hasattr(os, "register_at_fork"):
    os.register_at_fork(after_in_child=_in_child)
