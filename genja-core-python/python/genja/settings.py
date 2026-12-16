"""Python settings API for Genja.

Import settings-facing helpers from this module instead of from ``genja``
directly. The top-level package re-exports these names for compatibility, but
``genja.settings`` is the primary public surface for:

- ``Settings``
- ``CoreConfig``
- ``InventoryConfig``
- ``OptionsConfig``
- ``SSHConfig``
- ``RunnerConfig``
- ``RunnerTaskRetryConfig``
- ``LoggingConfig``

``CoreConfig`` configures managed idle expiry after final usage release.
Capacity eviction and automatic end-of-run cleanup are not enabled by its settings yet.
"""

from .genja import (
    CoreConfig,
    InventoryConfig,
    LoggingConfig,
    OptionsConfig,
    RunnerConfig,
    RunnerTaskRetryConfig,
    SSHConfig,
    Settings,
)


__all__ = [
    "Settings",
    "CoreConfig",
    "InventoryConfig",
    "OptionsConfig",
    "SSHConfig",
    "RunnerConfig",
    "RunnerTaskRetryConfig",
    "LoggingConfig",
]
