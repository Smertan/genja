"""Python connection plugin authoring API for Genja.

Import connection-facing helpers from this module instead of from ``genja``
directly. The top-level package re-exports these names for compatibility, but
``genja.connection`` is the primary public surface for:

- ``ConnectionKey``
- ``ResolvedConnectionParams``
- ``ConnectionPluginBase``
- ``ConnectionBase``
- ``ConnectionFailureKind`` and ``ConnectionOpenError`` for classified opening failures

Connection plugins are registered on ``PluginManager`` and selected by task
metadata. Connection factories and connection methods may be implemented as
either ``def`` or ``async def``; Genja will resolve either form.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from enum import Enum
from typing import Any, Awaitable, ClassVar

from .plugin import PluginBase

class ConnectionFailureKind(str, Enum):
    """Retry eligibility of an opening failure, established from backend errors."""

    TRANSIENT = "transient"
    """Temporary failure eligible for retry after safe cleanup, within limits."""
    PERMANENT = "permanent"
    """Failure that another attempt with the same configuration cannot resolve."""
    UNCLASSIFIED = "unclassified"
    """Unknown retry eligibility; opening stops conservatively."""

class ConnectionOpenError(Exception):
    """Classified failure raised by synchronous or async connection open()."""

    def __init__(
        self,
        message: str,
        *,
        kind: ConnectionFailureKind = ConnectionFailureKind.UNCLASSIFIED,
    ) -> None:
        """Create an opening error with validated enum-valued retry eligibility."""
        ...

    @property
    def kind(self) -> ConnectionFailureKind:
        """Backend-established retry eligibility; classification does not confirm cleanup."""
        ...

class ConnectionKey:
    """Connection lookup key for a host and connection plugin."""

    hostname: str
    """Inventory hostname the connection targets."""

    plugin_name: str
    """Connection plugin name selected for the task."""

    def to_dict(self) -> dict[str, Any]:
        """Return the connection key as a dictionary."""
        ...

class ResolvedConnectionParams:
    """Resolved connection parameters passed to connection instances."""

    hostname: str
    """Inventory hostname the connection targets."""

    port: int | None
    """Network port, if configured."""

    username: str | None
    """Username, if configured."""

    password: str | None
    """Password or secret, if configured."""

    platform: str | None
    """Platform identifier, if configured."""

    extras: Any | None
    """Additional connection options from inventory."""

    def to_dict(self) -> dict[str, Any]:
        """Return resolved connection parameters as a dictionary."""
        ...

class ConnectionBase(ABC):
    """Base class for Python-authored connection instances."""

    @abstractmethod
    def open(
        self,
        params: ResolvedConnectionParams,
    ) -> None | Awaitable[None]:
        """Open using resolved inventory parameters; raise ConnectionOpenError on failure.

        Other exceptions have unclassified retry eligibility. Return only after
        local opening work completes; do not leave detached opening work active.
        """
        ...

    def execute_command(self, command: str) -> str | Awaitable[str]:
        """Execute a command on the connection.

        Override this for command-oriented connection plugins.
        """
        ...

    @abstractmethod
    def close(self) -> ConnectionKey | Awaitable[ConnectionKey]:
        """Close locally and return a ConnectionKey instance.

        Awaitable results are supported. Raise an exception on failure.
        Dictionaries, None, and other invalid returns fail cleanup; diagnostics
        preserve traceback and chained causes.
        The returned key cannot select another cached instance for removal.

        Raises:
            Exception: When backend cleanup fails. Let the backend exception
                propagate, or raise an appropriate exception with ``from exc``
                to preserve its cause. Any exception type is supported.

        Example implementation using Python's built-in ConnectionError:

            def close(self) -> ConnectionKey:
                try:
                    self.session.disconnect()
                except Exception as exc:
                    raise ConnectionError("Failed to close connection") from exc
                return self.key

        Async implementations await backend cleanup before returning the key;
        failures must also propagate or be raised with their original cause.
        """
        ...

    @abstractmethod
    def is_alive(self) -> bool | Awaitable[bool]:
        """Return whether the connection is currently usable."""
        ...

class ConnectionPluginBase(PluginBase):
    """Base class for Python-authored connection plugins."""

    group_name: ClassVar[str]
    """Plugin group name used by Genja's plugin registry."""

    _locked_group_name: ClassVar[str]
    """Internal locked plugin group name."""

    @abstractmethod
    def create(
        self,
        key: ConnectionKey,
    ) -> ConnectionBase | Awaitable[ConnectionBase]:
        """Create a connection instance for a connection key."""
        ...

__all__: list[str]
