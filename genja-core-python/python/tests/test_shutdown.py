"""Public shutdown settings, pending work, and cancellation-safe observation."""

import asyncio
import inspect
import threading
from concurrent.futures import ThreadPoolExecutor

import genja
import pytest
from genja.task import Host, TaskSuccessResult, task


def _runtime(timeout=30):
    return genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        settings=genja.Settings(
            core=genja.CoreConfig(shutdown_timeout=timeout),
            runner=genja.RunnerConfig(cleanup_timeout=0.001),
        ),
    )


def test_shutdown_defaults_empty_report_and_shared_filtered_views():
    assert genja.CoreConfig().shutdown_timeout == 30
    runtime = _runtime()
    view = runtime.filter_hosts(lambda host: True)
    report = view.shutdown()
    assert set(report) == {
        "shutdown_id",
        "entries",
        "pending_tasks",
        "pending_openings",
        "elapsed_seconds",
    }
    assert (
        report["entries"] == report["pending_tasks"] == report["pending_openings"] == []
    )
    assert runtime.shutdown(timeout=180) == report
    with pytest.raises(ValueError):
        runtime.run_tasks(genja.Tasks())


@pytest.mark.parametrize(
    "invalid", [0, -1, True, "30", float("inf"), float("nan"), 1e300]
)
def test_shutdown_rejects_invalid_settings_and_overrides_without_stopping_runtime(
    invalid,
):
    with pytest.raises((ValueError, TypeError)):
        genja.CoreConfig(shutdown_timeout=invalid)
    runtime = _runtime()
    with pytest.raises((ValueError, TypeError)):
        runtime.shutdown(timeout=invalid)
    assert runtime.run_tasks(genja.Tasks()).task_results == []
    assert runtime.shutdown()["pending_tasks"] == []


@pytest.mark.parametrize("override", [None, 0.04])
def test_sync_shutdown_releases_gil_and_reports_unfinished_blocking_work(override):
    runtime = _runtime(0.04 if override is None else 30)
    entered = threading.Event()
    release = threading.Event()

    @task(name="shutdown_blocking")
    class Hold:
        def start(self, task, host, context):
            entered.set()
            assert release.wait(5)
            return TaskSuccessResult()

    with ThreadPoolExecutor(max_workers=1) as executor:
        invocation = executor.submit(runtime.run_task, Hold)
        try:
            assert entered.wait(5)
            report = runtime.shutdown(timeout=override)
            assert report["pending_tasks"] == [
                {"hostname": "router1", "task_name": "shutdown_blocking"}
            ]
            assert report["elapsed_seconds"] >= 0.04
            assert report["elapsed_seconds"] < 5
        finally:
            release.set()
        assert invocation.result(5).task_results[0].host_summary()["passed"] == 1
    assert runtime.shutdown(timeout=180) == report


@pytest.mark.asyncio
async def test_async_shutdown_drains_actual_coroutine_and_survives_waiter_cancellation():
    runtime = _runtime()
    entered = asyncio.Event()
    release = asyncio.Event()

    @task(name="shutdown_coroutine")
    class Hold:
        async def start_async(self, task, host, context):
            entered.set()
            await release.wait()
            return TaskSuccessResult()

    invocation = asyncio.create_task(runtime.run_task_async(Hold))
    try:
        await asyncio.wait_for(entered.wait(), 5)
        with pytest.raises(ValueError, match="shutdown_async"):
            runtime.shutdown()
        with pytest.raises(ValueError):
            await runtime.shutdown_async(timeout=0)
        coroutine = runtime.shutdown_async(timeout=0.04)
        assert inspect.iscoroutine(coroutine)
        waiter = asyncio.create_task(coroutine)
        await asyncio.sleep(0.01)
        waiter.cancel()
        await asyncio.gather(waiter, return_exceptions=True)
        report = await asyncio.wait_for(runtime.shutdown_async(timeout=180), 5)
        assert report["pending_tasks"] == [
            {"hostname": "router1", "task_name": "shutdown_coroutine"}
        ]
        assert report["pending_openings"] == []
    finally:
        release.set()
        run = await asyncio.wait_for(invocation, 5)
    assert run.task_results[0].host_summary()["passed"] == 1
    assert await runtime.shutdown_async() == report


@pytest.mark.asyncio
async def test_async_shutdown_waits_for_active_work_that_completes_in_time():
    runtime = _runtime(5)
    entered = asyncio.Event()
    release = asyncio.Event()

    @task(name="shutdown_drain")
    class Hold:
        async def start_async(self, task, host, context):
            entered.set()
            await release.wait()
            return TaskSuccessResult()

    invocation = asyncio.create_task(runtime.run_task_async(Hold))
    try:
        await asyncio.wait_for(entered.wait(), 5)
        waiter = asyncio.create_task(runtime.shutdown_async())
        await asyncio.sleep(0.01)
        assert not waiter.done()
        release.set()
        report = await asyncio.wait_for(waiter, 5)
        assert report["pending_tasks"] == report["pending_openings"] == []
    finally:
        release.set()
        await asyncio.wait_for(invocation, 5)
