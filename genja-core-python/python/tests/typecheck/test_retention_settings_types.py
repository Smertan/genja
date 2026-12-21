import genja
from genja.settings import CoreConfig, Settings


def check_retention_settings_types() -> None:
    core = CoreConfig(
        shutdown_timeout=180,
        connection_idle_timeout=0.125,
        max_idle_connections=10_000,
        reuse_connections_across_runs=True,
    )
    timeout: float | None = core.connection_idle_timeout
    maximum: int | None = core.max_idle_connections
    reuse: bool = core.reuse_connections_across_runs
    shutdown: float = core.shutdown_timeout
    settings = Settings(core=core)
    defaults = genja.CoreConfig(
        connection_idle_timeout=None,
        max_idle_connections=None,
        reuse_connections_across_runs=False,
    )
    _ = timeout, maximum, reuse, shutdown, settings.core, defaults
