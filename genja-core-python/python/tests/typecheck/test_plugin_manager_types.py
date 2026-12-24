from __future__ import annotations

from typing import Any, Awaitable

from genja.plugin_manager import PluginManager
from genja.connection import (
    ConnectionBase,
    ConnectionFailureKind,
    ConnectionKey,
    ConnectionOpenError,
)
from genja.settings import RunnerConfig


class DummyPlugin:
    name = "dummy"

    group = "ProcessorPlugin"


def check_plugin_manager_types() -> None:
    manager = PluginManager()

    plugin: Any = DummyPlugin()
    manager.register_plugin(plugin)

    maybe_name: str | None = manager.deregister_plugin("dummy")
    names: list[str] = manager.plugin_names()
    names_and_groups: list[tuple[str, str]] = manager.plugin_names_and_groups()

    manager.load_python_plugins_from_pyproject()
    manager.load_python_plugins_from_pyproject("pyproject.toml")
    manager.load_rust_plugins_from_directory("plugins")

    _ = maybe_name
    _ = names
    _ = names_and_groups


def check_connection_opening_types() -> None:
    config = RunnerConfig(connection_timeout=0.5)
    timeout: float | None = config.connection_timeout
    error = ConnectionOpenError(
        "temporary transport failure", kind=ConnectionFailureKind.TRANSIENT
    )
    kind: ConnectionFailureKind = error.kind
    _ = timeout, kind


def check_connection_closing_types(
    connection: ConnectionBase,
) -> ConnectionKey | Awaitable[ConnectionKey]:
    return connection.close()
