"""Application-owned standalone and existing-loop shutdown helpers for Python 3.10+.

``run_application`` is example code, not a Genja API. Importing this module does
not install signal handlers. The helper owns its loop and restores application
handlers even if a further interrupt abandons shutdown observation.
``run_application_async`` uses its caller's loop and Genja context cleanup;
the surrounding application owns signals and loop teardown.
"""

from __future__ import annotations

import asyncio
import json
import logging
import os
import signal
from contextlib import ExitStack
from typing import Any

from genja.task import GenjaTaskProtocol, Host, TaskSuccessResult, task

from genja import CleanupError, CoreConfig, Genja, RunResults, Settings


def _raise_interrupt(message):
    """Raise at an event-loop callback boundary rather than inside a task/plugin."""
    raise KeyboardInterrupt(message)


def _attach_report(error, report, cleanup_error):
    """Keep the original error primary even if it rejects cleanup attributes."""
    successful = (
        report is not None
        and not report["pending_tasks"]
        and not report["pending_openings"]
        and all(entry["disposition"] == "closed" for entry in report["entries"])
    )
    try:
        error.genja_shutdown_report = report
        error.genja_cleanup_error = (
            None if successful else CleanupError(report, cleanup_error)
        )
    except BaseException:
        logging.getLogger("application.shutdown").warning(
            "Could not attach shutdown diagnostics to the original exception"
        )


def _observe_shutdown(loop, runtime, invocation, primary):
    """Observe on the same live loop, without replacing an original execution error."""
    report = None
    cleanup_error = None
    try:
        report = loop.run_until_complete(runtime.shutdown_async())
    except Exception as error:
        cleanup_error = error
    if report is not None:
        print("shutdown report:", json.dumps(report), flush=True)
    if primary is not None:
        _attach_report(primary, report, cleanup_error)
    elif cleanup_error is not None:
        raise cleanup_error

    # Cancel only the invocation waiter after observing actual work. Do not add
    # an unbounded join after the manager's interval has expired.
    if not invocation.done():
        invocation.cancel()
        loop.run_until_complete(asyncio.sleep(0))
    if invocation.done() and not invocation.cancelled():
        invocation.exception()  # Retrieve any error completed during interruption.
    return report


def run_application(
    runtime: Genja, task_class: type[GenjaTaskProtocol]
) -> tuple[RunResults, dict[str, Any]]:
    """Run one task and observe shutdown on completion, errors, or interruption.

    Call from the main thread of a standalone application, outside another event
    loop. ``core.shutdown_timeout`` supplies the single observation interval.
    Ctrl-C and Unix SIGTERM are re-raised with shutdown diagnostics after cleanup.
    A further interrupt during observation can abandon cleanup immediately.
    """
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        pass
    else:
        raise ValueError("run_application owns its event loop; call it outside asyncio")

    with ExitStack() as resources:
        loop = asyncio.new_event_loop()
        resources.callback(asyncio.set_event_loop, None)
        resources.callback(loop.close)
        asyncio.set_event_loop(loop)

        def interrupt(signum, frame):
            message = "SIGTERM" if signum == signal.SIGTERM else ""
            loop.call_soon_threadsafe(_raise_interrupt, message)

        previous = signal.signal(signal.SIGINT, interrupt)
        resources.callback(signal.signal, signal.SIGINT, previous)
        if os.name == "posix":
            previous = signal.signal(signal.SIGTERM, interrupt)
            resources.callback(signal.signal, signal.SIGTERM, previous)

        async def invoke() -> RunResults:
            return await runtime.run_task_async(task_class)

        invocation = loop.create_task(invoke(), name="application-invocation")
        primary = None
        try:
            run = loop.run_until_complete(invocation)
        except KeyboardInterrupt as interrupted:
            primary = interrupted
            print(f"shutdown requested: {str(interrupted) or 'Ctrl-C'}", flush=True)
            raise
        except BaseException as failed:
            primary = failed
            raise
        finally:
            report = _observe_shutdown(loop, runtime, invocation, primary)
        assert report is not None
        return run, report


async def run_application_async(
    runtime: Genja, task_class: type[GenjaTaskProtocol]
) -> tuple[RunResults, dict[str, Any]]:
    """Run on the caller's loop and observe shutdown through context exit.

    This helper installs no handlers and never closes the caller's loop. Normal
    incomplete exit raises ``CleanupError``; original execution exceptions and
    cancellation retain context cleanup diagnostics. On success, the extra
    shutdown call retrieves the frozen report without repeating cleanup or
    extending the first deadline.
    """
    async with runtime:
        run = await runtime.run_task_async(task_class)
    report = await runtime.shutdown_async()
    return run, report


@task(name="slow_task")
class SlowTask:
    """Local asynchronous work requiring no network device or connection plugin."""

    async def start_async(self, task, host, context):
        """Keep the invocation active long enough to demonstrate an interrupt."""
        print("Task started; press Ctrl-C to request shutdown.", flush=True)
        await asyncio.sleep(120)
        return TaskSuccessResult()


def main():
    """Use a five-second observation to demonstrate reporting unfinished work."""
    logging.basicConfig(level=logging.INFO)
    runtime = Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        settings=Settings(core=CoreConfig(shutdown_timeout=5)),
    )
    try:
        run, report = run_application(runtime, SlowTask)
    except KeyboardInterrupt as interrupted:
        raise SystemExit(143 if str(interrupted) == "SIGTERM" else 130)
    print(run.task_results[0].host_summary())
    if (
        report["pending_tasks"]
        or report["pending_openings"]
        or any(entry["disposition"] != "closed" for entry in report["entries"])
    ):
        raise SystemExit("Shutdown incomplete; inspect the report")


if __name__ == "__main__":
    main()
