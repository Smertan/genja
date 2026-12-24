"""Public context protocols and cleanup-error re-exports."""

from typing import Any

from genja import CleanupError, Genja
from genja.lifecycle import CleanupError as LifecycleCleanupError


def synchronous_context(runtime: Genja) -> None:
    with runtime as entered:
        selected: Genja = entered
        selected.host_count()


async def asynchronous_context(runtime: Genja) -> None:
    async with runtime as entered:
        selected: Genja = entered
        selected.host_count()


def cleanup_diagnostics(error: CleanupError) -> None:
    report: dict[str, Any] | None = error.shutdown_report
    underlying: BaseException | None = error.cleanup_error
    public: LifecycleCleanupError = error
    _ = report, underlying, public
