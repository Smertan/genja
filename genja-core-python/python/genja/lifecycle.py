"""Runtime context cleanup and exception diagnostics.

``Genja`` contexts observe manager-wide shutdown using ``core.shutdown_timeout``.
Explicit shutdown returns incomplete reports; context exit raises ``CleanupError``
when no body exception is active. Body exceptions retain their identity and gain
``genja_shutdown_report`` and ``genja_cleanup_error`` diagnostics where permitted.
"""

from __future__ import annotations

import asyncio
import logging
from typing import TYPE_CHECKING, Any, cast

if TYPE_CHECKING:
    from .genja import Genja

__all__ = ["CleanupError"]


class CleanupError(RuntimeError):
    """Unsuccessful context shutdown, separate from invocation ``RunError``.

    ``shutdown_report`` contains the frozen manager observation, or None if the
    observer could not be initialized. ``cleanup_error`` preserves an underlying
    API exception when present; failed backend closure stays in the report.
    """

    shutdown_report: dict[str, Any] | None
    cleanup_error: BaseException | None

    def __init__(
        self,
        shutdown_report: dict[str, Any] | None,
        cleanup_error: BaseException | None = None,
    ) -> None:
        """Store the shutdown snapshot and any underlying cleanup API exception."""
        super().__init__("Genja context shutdown did not complete successfully")
        self.shutdown_report = shutdown_report
        self.cleanup_error = cleanup_error


def _attach_diagnostics(
    exception: BaseException,
    report: dict[str, Any] | None,
    failure: CleanupError | None,
) -> None:
    """Attach cleanup evidence without replacing an exception that is unwinding."""
    try:
        cast(Any, exception).genja_shutdown_report = report
        cast(Any, exception).genja_cleanup_error = failure
        add_note = getattr(exception, "add_note", None)
        if failure is not None and callable(add_note):
            add_note(
                "Genja context cleanup was incomplete; inspect "
                "genja_shutdown_report and genja_cleanup_error."
            )
    except BaseException:
        # User-defined exceptions can reject attributes or notes. They still win.
        logging.getLogger("genja.cleanup").warning(
            "could not attach context shutdown diagnostics to the body exception"
        )


def _finish_exit(
    exception: BaseException | None,
    report: dict[str, Any] | None,
    error: BaseException | None,
) -> bool:
    """Preserve the body exception or raise a cleanup failure on normal exit."""
    successful = (
        error is None
        and report is not None
        and not report["pending_tasks"]
        and not report["pending_openings"]
        and all(entry["disposition"] == "closed" for entry in report["entries"])
    )
    failure = None if successful else CleanupError(report, error)
    if exception is not None:
        _attach_diagnostics(exception, report, failure)
        return False
    if failure is not None:
        if error is not None and not isinstance(error, Exception):
            _attach_diagnostics(error, report, failure)
            raise error
        raise failure from error
    return False


def _enter(runtime: Genja) -> Genja:
    """Check synchronous entry before returning the same runtime instance."""
    cast(Any, runtime)._context_enter_native(False)
    return runtime


def _exit(runtime: Genja, exception: BaseException | None) -> bool:
    """Observe synchronous shutdown and never suppress a context body exception."""
    try:
        report = runtime.shutdown()
    except BaseException as error:
        return _finish_exit(exception, None, error)
    return _finish_exit(exception, report, None)


async def _enter_async(runtime: Genja) -> Genja:
    """Check async entry when awaited, returning the same runtime instance."""
    cast(Any, runtime)._context_enter_native(True)
    return runtime


async def _exit_async(runtime: Genja, exception: BaseException | None) -> bool:
    """Observe one shielded shutdown despite cancellation of the context owner.

    Repeated cancellation does not restart the manager deadline. An original body
    exception stays primary; otherwise the first cancellation during exit is
    re-raised after observation with the same cleanup diagnostics.
    """
    try:
        observer = asyncio.ensure_future(runtime.shutdown_async())
    except BaseException as error:
        return _finish_exit(exception, None, error)
    cancellation: asyncio.CancelledError | None = None
    report: dict[str, Any] | None = None
    error: BaseException | None = None
    while True:
        try:
            report = await asyncio.shield(observer)
            break
        except asyncio.CancelledError as interrupted:
            if observer.cancelled():
                error = interrupted
                break
            if cancellation is None:
                cancellation = interrupted
        except BaseException as failed:
            error = failed
            break
    original = exception if exception is not None else cancellation
    _finish_exit(original, report, error)
    if exception is None and cancellation is not None:
        raise cancellation
    return False
