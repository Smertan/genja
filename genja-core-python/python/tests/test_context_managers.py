"""Context shutdown, exception precedence, and cancellation-safe observation."""

import asyncio
import logging

import genja
import pytest
from genja.task import Host, TaskSuccessResult, task
from tests.fixtures.retention_runtime import retention_runtime as _runtime


@task(name="context_read", connection_plugin_name="ssh")
class Read:
    def start(self, task, host, context):
        return TaskSuccessResult()


def _retained_runtime(*, close_error=False):
    return _runtime(
        2,
        genja.CoreConfig(
            connection_idle_timeout=3600, reuse_connections_across_runs=True
        ),
        close_error=close_error,
    )


def _assert_shutdown_summary(caplog, report):
    prefix = f"finished shutdown: shutdown_id={report['shutdown_id']} "
    records = [
        record
        for record in caplog.records
        if record.levelno == logging.INFO
        and record.name == "genja.cleanup"
        and record.getMessage().startswith(prefix)
    ]
    assert len(records) == 1
    message = records[0].getMessage()
    counts = {
        disposition: sum(
            entry["disposition"] == disposition for entry in report["entries"]
        )
        for disposition in ("closed", "failed", "unconfirmed", "deferred")
    }
    counts.update(
        total=len(report["entries"]),
        pending_tasks=len(report["pending_tasks"]),
        pending_openings=len(report["pending_openings"]),
    )
    for name, count in counts.items():
        assert f"{name}={count} " in message
    assert message.endswith(f"elapsed_seconds={report['elapsed_seconds']:.6f}")


def test_sync_context_closes_retained_sessions_across_views_and_cannot_be_reopened(
    caplog,
):
    caplog.set_level(logging.INFO)
    runtime, _, closed, _ = _retained_runtime()
    view = runtime.filter_hosts(lambda host: True)
    with view as entered:
        assert entered is view
        assert entered.run_task(Read).cleanup_summary()["retained"] == 2
        assert closed == []
    assert sorted(closed) == ["router0", "router1"]
    report = runtime.shutdown()
    assert {entry["disposition"] for entry in report["entries"]} == {"closed"}
    assert runtime.__exit__(None, None, None) is False
    assert runtime.shutdown() == report
    _assert_shutdown_summary(caplog, report)
    assert len(closed) == 2
    with pytest.raises(ValueError, match="admission has stopped"):
        with runtime:
            pytest.fail("stopped context must not enter")


def test_sync_context_reports_failed_cleanup_without_a_body_exception(caplog):
    caplog.set_level(logging.INFO)
    runtime, _, closed, _ = _retained_runtime(close_error=True)
    with pytest.raises(genja.CleanupError) as caught:
        with runtime:
            runtime.run_task(Read)
    assert len(closed) == 2
    error = caught.value
    assert error.cleanup_error is None
    assert {entry["disposition"] for entry in error.shutdown_report["entries"]} == {
        "failed"
    }
    assert runtime.shutdown() == error.shutdown_report
    _assert_shutdown_summary(caplog, error.shutdown_report)


def test_sync_context_preserves_run_error_results_when_shutdown_also_fails():
    runtime, _, closed, _ = _runtime(2, close_error=True)
    with pytest.raises(genja.RunError) as caught:
        with runtime:
            runtime.run_task(Read)
    error = caught.value
    assert len(closed) == 2
    assert error.run_results.task_results[0].host_summary()["passed"] == 2
    assert error.run_results.cleanup_summary()["failed"] == 2
    assert error.genja_shutdown_report == runtime.shutdown()
    assert isinstance(error.genja_cleanup_error, genja.CleanupError)


def test_nested_context_exit_stops_the_shared_manager_without_counting_scopes():
    runtime = genja.Genja.from_hosts({})
    with runtime:
        with runtime.with_runner("serial"):
            assert runtime.host_count() == 0
        with pytest.raises(ValueError):
            runtime.run_tasks(genja.Tasks())
    assert runtime.shutdown()["entries"] == []


@pytest.mark.parametrize("close_error", [False, True])
@pytest.mark.parametrize("exception_type", [ValueError, KeyboardInterrupt, SystemExit])
def test_sync_context_preserves_body_exception_identity_and_cause(
    close_error, exception_type
):
    runtime, _, closed, _ = _retained_runtime(close_error=close_error)
    original = exception_type("body failure")
    cause = RuntimeError("original cause")
    original.__cause__ = cause
    with pytest.raises(exception_type) as caught:
        with runtime:
            runtime.run_task(Read)
            raise original
    assert caught.value is original
    assert original.__cause__ is cause
    assert len(closed) == 2
    assert original.genja_shutdown_report == runtime.shutdown()
    if close_error:
        assert isinstance(original.genja_cleanup_error, genja.CleanupError)
        assert (
            original.genja_cleanup_error.shutdown_report
            == original.genja_shutdown_report
        )
        if hasattr(original, "add_note"):
            assert "genja_shutdown_report" in original.__notes__[-1]
    else:
        assert original.genja_cleanup_error is None


def test_body_exception_that_rejects_diagnostics_is_not_replaced(caplog):
    class RestrictedError(Exception):
        def __setattr__(self, name, value):
            if name.startswith("genja_"):
                raise RuntimeError("attributes rejected")
            super().__setattr__(name, value)

    runtime = genja.Genja.from_hosts({})
    original = RestrictedError("original")
    with pytest.raises(RestrictedError) as caught:
        with runtime:
            raise original
    assert caught.value is original
    assert "could not attach context shutdown diagnostics" in caplog.text


@pytest.mark.asyncio
async def test_sync_context_rejects_running_loop_without_stopping_admission():
    runtime = genja.Genja.from_hosts({})
    with pytest.raises(ValueError, match="async with"):
        with runtime:
            pytest.fail("sync context must not enter")
    async with runtime as entered:
        assert entered is runtime
        assert (await runtime.run_tasks_async(genja.Tasks())).task_results == []


@pytest.mark.asyncio
@pytest.mark.parametrize("close_error", [False, True])
async def test_async_context_observes_retained_cleanup_and_repeated_exit(
    close_error, caplog
):
    caplog.set_level(logging.INFO)
    runtime, _, closed, _ = _retained_runtime(close_error=close_error)
    if close_error:
        with pytest.raises(genja.CleanupError) as caught:
            async with runtime as entered:
                assert entered is runtime
                await entered.run_task_async(Read)
        report = caught.value.shutdown_report
        assert {entry["disposition"] for entry in report["entries"]} == {"failed"}
        with pytest.raises(genja.CleanupError) as repeated:
            await runtime.__aexit__(None, None, None)
        assert repeated.value.shutdown_report == report
    else:
        async with runtime as entered:
            assert entered is runtime
            await entered.run_task_async(Read)
            report = await entered.shutdown_async()
        assert await runtime.__aexit__(None, None, None) is False
    assert len(closed) == 2
    assert await runtime.shutdown_async() == report
    _assert_shutdown_summary(caplog, report)
    with pytest.raises(ValueError, match="admission has stopped"):
        async with runtime:
            pytest.fail("stopped context must not enter")


@pytest.mark.asyncio
async def test_async_context_preserves_run_error_results_when_shutdown_also_fails():
    runtime, _, closed, _ = _runtime(2, close_error=True)
    with pytest.raises(genja.RunError) as caught:
        async with runtime:
            await runtime.run_task_async(Read)
    error = caught.value
    assert len(closed) == 2
    assert error.run_results.task_results[0].host_summary()["passed"] == 2
    assert error.run_results.cleanup_summary()["failed"] == 2
    assert error.genja_shutdown_report == await runtime.shutdown_async()
    assert isinstance(error.genja_cleanup_error, genja.CleanupError)


@pytest.mark.asyncio
@pytest.mark.parametrize("close_error", [False, True])
async def test_async_context_preserves_cancelled_body_and_attaches_diagnostics(
    close_error,
):
    runtime, _, closed, _ = _retained_runtime(close_error=close_error)
    entered = asyncio.Event()
    observed = {}

    async def body():
        try:
            async with runtime:
                await runtime.run_task_async(Read)
                entered.set()
                try:
                    await asyncio.Event().wait()
                except asyncio.CancelledError as original:
                    observed["body"] = original
                    raise
        except asyncio.CancelledError as propagated:
            observed["exit"] = propagated
            raise

    owner = asyncio.create_task(body())
    try:
        await asyncio.wait_for(entered.wait(), 5)
        owner.cancel("body cancellation")
        with pytest.raises(asyncio.CancelledError) as caught:
            await asyncio.wait_for(owner, 5)
        # Python 3.10 can reconstruct cancellation at Task.result()/wait_for().
        # Verify Genja's original exception at context exit, before that boundary.
        propagated = observed["exit"]
        assert propagated is observed["body"]
        assert str(propagated) == "body cancellation"
        forwarded = caught.value
        while forwarded is not propagated and forwarded.__context__ is not None:
            forwarded = forwarded.__context__
        assert forwarded is propagated
        assert propagated.genja_shutdown_report == await runtime.shutdown_async()
        assert (
            isinstance(propagated.genja_cleanup_error, genja.CleanupError)
            == close_error
        )
        assert len(closed) == 2
    finally:
        owner.cancel()
        await asyncio.gather(owner, return_exceptions=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("body_error", [False, True])
async def test_repeated_cancellation_during_exit_observes_one_bounded_report(
    body_error,
    caplog,
):
    caplog.set_level(logging.INFO)
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        settings=genja.Settings(core=genja.CoreConfig(shutdown_timeout=0.08)),
    )
    entered = asyncio.Event()
    exiting = asyncio.Event()
    release = asyncio.Event()
    original = ValueError("original body failure")
    observed = {}

    @task(name="context_pending_work")
    class Hold:
        async def start_async(self, task, host, context):
            entered.set()
            await release.wait()
            return TaskSuccessResult()

    invocation = asyncio.create_task(runtime.run_task_async(Hold))

    async def body():
        try:
            async with runtime:
                await entered.wait()
                exiting.set()
                if body_error:
                    raise original
        except BaseException as propagated:
            observed["exit"] = propagated
            raise

    owner = asyncio.create_task(body())
    try:
        await asyncio.wait_for(exiting.wait(), 5)

        async def wait_for_shutdown_admission_stop():
            while True:
                try:
                    runtime._context_enter_native(True)
                except ValueError:
                    return
                await asyncio.sleep(0)

        await asyncio.wait_for(wait_for_shutdown_admission_stop(), 5)
        owner.cancel("first cancellation")
        await asyncio.sleep(0)
        owner.cancel("second cancellation")
        expected = ValueError if body_error else asyncio.CancelledError
        with pytest.raises(expected) as caught:
            await asyncio.wait_for(owner, 5)
        propagated = observed["exit"]
        if body_error:
            assert propagated is caught.value is original
        else:
            assert str(propagated) == "first cancellation"
            forwarded = caught.value
            while forwarded is not propagated and forwarded.__context__ is not None:
                forwarded = forwarded.__context__
            assert forwarded is propagated
        report = propagated.genja_shutdown_report
        assert report["elapsed_seconds"] >= 0.08
        assert report["elapsed_seconds"] < 5
        assert report["pending_tasks"] == [
            {"hostname": "router1", "task_name": "context_pending_work"}
        ]
        assert isinstance(propagated.genja_cleanup_error, genja.CleanupError)
        assert await runtime.shutdown_async(timeout=180) == report
        _assert_shutdown_summary(caplog, report)
    finally:
        release.set()
        await asyncio.wait_for(asyncio.gather(invocation, return_exceptions=True), 5)
        if not owner.done():
            owner.cancel()
        await asyncio.gather(owner, return_exceptions=True)


@pytest.mark.parametrize("body_error", [False, True])
def test_cleanup_initialization_error_is_chained_or_attached_without_masking_body(
    body_error,
):
    from genja.lifecycle import _exit

    cleanup_error = ValueError("observer unavailable")
    original = RuntimeError("original")

    class FailedRuntime:
        def shutdown(self):
            raise cleanup_error

    if body_error:
        assert _exit(FailedRuntime(), original) is False
        assert original.genja_shutdown_report is None
        assert original.genja_cleanup_error.cleanup_error is cleanup_error
    else:
        with pytest.raises(genja.CleanupError) as caught:
            _exit(FailedRuntime(), None)
        assert caught.value.__cause__ is cleanup_error
        assert caught.value.cleanup_error is cleanup_error
        assert caught.value.shutdown_report is None
