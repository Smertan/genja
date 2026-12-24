"""Application example behavior on an existing caller-owned asyncio loop."""

import asyncio
import importlib.util
import logging
from pathlib import Path
import signal
import sys

import genja
import pytest
from genja.task import Host, TaskSuccessResult, task
from tests.fixtures.retention_runtime import retention_runtime


@pytest.fixture(scope="module")
def application():
    source = (
        Path(__file__).resolve().parents[3]
        / "genja/examples/python/shutdown_observation.py"
    )
    spec = importlib.util.spec_from_file_location("async_shutdown_example", source)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    yield module
    sys.modules.pop(spec.name, None)


@task(name="async_example_read", connection_plugin_name="ssh")
class Read:
    async def start_async(self, task, host, context):
        return TaskSuccessResult()


def _retained_runtime(*, close_error=False, hosts=2, timeout=5):
    return retention_runtime(
        hosts,
        genja.CoreConfig(
            connection_idle_timeout=60,
            reuse_connections_across_runs=True,
            shutdown_timeout=timeout,
        ),
        close_error=close_error,
    )


def _handlers():
    return signal.getsignal(signal.SIGINT), signal.getsignal(signal.SIGTERM)


def _assert_one_summary(caplog, report):
    prefix = f"finished shutdown: shutdown_id={report['shutdown_id']} "
    summaries = [
        record
        for record in caplog.records
        if record.name == "genja.cleanup"
        and record.levelno == logging.INFO
        and record.getMessage().startswith(prefix)
    ]
    assert len(summaries) == 1


@pytest.mark.asyncio
async def test_async_example_returns_results_and_cached_report_on_the_callers_loop(
    application, caplog
):
    caplog.set_level(logging.INFO)
    runtime, _, closed, _ = _retained_runtime()
    loop = asyncio.get_running_loop()
    handlers = _handlers()
    seen_loops = []

    @task(name="async_example_loop", connection_plugin_name="ssh")
    class OnCallerLoop:
        async def start_async(self, task, host, context):
            seen_loops.append(asyncio.get_running_loop())
            return TaskSuccessResult()

    run, report = await application.run_application_async(runtime, OnCallerLoop)
    assert isinstance(run, genja.RunResults)
    assert run.task_results[0].host_summary()["passed"] == 2
    assert run.cleanup_summary()["retained"] == 2
    assert seen_loops == [loop, loop]
    assert sorted(closed) == ["router0", "router1"]
    assert {entry["disposition"] for entry in report["entries"]} == {"closed"}
    assert await runtime.shutdown_async(timeout=180) == report
    _assert_one_summary(caplog, report)
    await asyncio.sleep(0)
    assert asyncio.get_running_loop() is loop
    assert not loop.is_closed()
    assert _handlers() == handlers


@pytest.mark.asyncio
async def test_async_example_raises_cleanup_error_on_normal_incomplete_exit(
    application, caplog
):
    caplog.set_level(logging.INFO)
    runtime, _, closed, _ = _retained_runtime(close_error=True)
    loop = asyncio.get_running_loop()
    handlers = _handlers()
    with pytest.raises(genja.CleanupError) as caught:
        await application.run_application_async(runtime, Read)
    report = caught.value.shutdown_report
    assert {entry["disposition"] for entry in report["entries"]} == {"failed"}
    assert caught.value.cleanup_error is None
    assert len(closed) == 2
    assert await runtime.shutdown_async() == report
    _assert_one_summary(caplog, report)
    await asyncio.sleep(0)
    assert asyncio.get_running_loop() is loop
    assert not loop.is_closed()
    assert _handlers() == handlers


@pytest.mark.asyncio
async def test_async_example_preserves_existing_run_error_and_collected_results(
    application,
):
    runtime, _, closed, _ = retention_runtime(2, close_error=True)
    with pytest.raises(genja.RunError) as caught:
        await application.run_application_async(runtime, Read)
    error = caught.value
    assert error.run_results.task_results[0].host_summary()["passed"] == 2
    assert error.run_results.cleanup_summary()["failed"] == 2
    assert isinstance(error.genja_cleanup_error, genja.CleanupError)
    assert error.genja_shutdown_report == await runtime.shutdown_async()
    assert len(closed) == 2
    await asyncio.sleep(0)


@pytest.mark.asyncio
async def test_async_example_preserves_execution_error_cause(application):
    class BrokenRunner:
        name = "async_example_broken_runner"
        group = "RunnerPlugin"

        def run_task(
            self, task, hosts, connection_resolver, runner_config, run_options
        ):
            raise ValueError("controlled async example runner failure")

    @task(name="async_example_unstarted")
    class Unstarted:
        async def start_async(self, task, host, context):
            pytest.fail("broken runner must not start a body")

    plugins = genja.PluginManager()
    plugins.register_plugin(BrokenRunner())
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        settings=genja.Settings(runner=genja.RunnerConfig(plugin=BrokenRunner.name)),
        plugin_manager=plugins,
    )
    with pytest.raises(genja.RunError) as caught:
        await application.run_application_async(runtime, Unstarted)
    error = caught.value
    assert error.execution_error is not None
    assert error.__cause__ is error.execution_error
    assert "controlled async example runner failure" in str(error.execution_error)
    assert error.run_results.task_results == []
    assert error.genja_shutdown_report == await runtime.shutdown_async()


@pytest.mark.asyncio
@pytest.mark.parametrize("repeated", [False, True])
async def test_async_example_observes_shutdown_before_propagating_cancellation(
    application, caplog, repeated
):
    caplog.set_level(logging.INFO)
    runtime, _, closed, events = _retained_runtime(hosts=1, timeout=0.08)
    loop = asyncio.get_running_loop()
    handlers = _handlers()
    entered = asyncio.Event()
    release = asyncio.Event()
    observed = []

    @task(name="async_example_hold", connection_plugin_name="ssh")
    class Hold:
        async def start_async(self, task, host, context):
            entered.set()
            try:
                await release.wait()
            except asyncio.CancelledError:
                await release.wait()
            return TaskSuccessResult()

    async def invoke():
        try:
            await application.run_application_async(runtime, Hold)
        except asyncio.CancelledError as error:
            # Observe the annotated exception before Python 3.10 Task reconstruction.
            observed.append(error)
            raise

    async def wait_stopped():
        while True:
            try:
                runtime._context_enter_native(True)
            except ValueError:
                return
            await asyncio.sleep(0)

    owner = asyncio.create_task(invoke())
    try:
        await asyncio.wait_for(entered.wait(), 5)
        owner.cancel("application cancellation")
        await asyncio.wait_for(wait_stopped(), 5)
        if repeated:
            owner.cancel("second cancellation")
            await asyncio.sleep(0)
            owner.cancel("third cancellation")
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(owner, 5)
        assert len(observed) == 1
        report = observed[0].genja_shutdown_report
        assert len(report["pending_tasks"]) == 1
        assert report["entries"][0]["disposition"] == "deferred"
        assert isinstance(observed[0].genja_cleanup_error, genja.CleanupError)
        assert report["elapsed_seconds"] < 2
        assert await runtime.shutdown_async(timeout=180) == report
        assert closed == []
        _assert_one_summary(caplog, report)
        assert asyncio.get_running_loop() is loop
        assert not loop.is_closed()
        assert _handlers() == handlers
    finally:
        release.set()
        close_finished = await asyncio.to_thread(events["router0"].wait, 5)
        if not owner.done():
            owner.cancel()
        await asyncio.gather(owner, return_exceptions=True)
        assert close_finished
