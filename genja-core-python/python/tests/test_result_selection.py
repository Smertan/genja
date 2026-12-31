import asyncio
import copy

import genja
import pytest
from genja.task import (
    TaskFailureResult,
    TaskSkipResult,
    TaskStatus,
    TaskSuccessResult,
    task,
)
from tests.fixtures.retention_runtime import retention_runtime


@task(name="selection_grandchild")
class SelectionGrandchild:
    def start(self, task, host, context):
        if host.hostname == "10.0.0.1":
            return TaskFailureResult(error="nested failure")
        if host.hostname == "10.0.0.2":
            return TaskSuccessResult(
                status=TaskStatus.PASSED_WITH_WARNINGS, warnings=["check configuration"]
            )
        return TaskSkipResult(reason="nested skip")


@task(name="selection_child", sub_tasks=[SelectionGrandchild])
class SelectionChild:
    def start(self, task, host, context):
        if host.hostname == "10.0.0.2":
            return TaskSuccessResult(
                status=TaskStatus.PASSED_WITH_WARNINGS, warnings=["check configuration"]
            )
        return TaskSuccessResult()


@task(name="selection_root", sub_tasks=[SelectionChild])
class SelectionRoot:
    def start(self, task, host, context):
        if host.hostname == "10.0.0.1":
            return TaskSuccessResult()
        if host.hostname == "10.0.0.2":
            return TaskSkipResult(reason="maintenance")
        return TaskFailureResult(error="root failure")


@pytest.fixture
def selection_case():
    hosts = {
        "router1": {"hostname": "10.0.0.1"},
        "router2": {"hostname": "10.0.0.2"},
        "router3": {"hostname": "10.0.0.3"},
    }
    source = genja.Genja.from_hosts({
        **hosts,
        "unknown": {"hostname": "10.0.0.4"},
    }).with_runner("serial")
    results = source.run_task(
        SelectionRoot,
        run_options=genja.TaskRunOptions(
            subtask_continuation=genja.SubtaskContinuation.ALWAYS,
        ),
    ).task_results[0]
    return genja.Genja.from_hosts(hosts).with_runner("serial"), results


@pytest.mark.parametrize(
    "outcome, scope, expected",
    [
        (genja.ResultOutcome.FAILED, genja.ResultScope.ROOT_ONLY, ["router3"]),
        (
            genja.ResultOutcome.FAILED,
            genja.ResultScope.RECURSIVE,
            ["router1", "router3"],
        ),
        (genja.ResultOutcome.PASSED, genja.ResultScope.ROOT_ONLY, ["router1"]),
        (
            genja.ResultOutcome.PASSED,
            genja.ResultScope.RECURSIVE,
            ["router1", "router2", "router3"],
        ),
        (genja.ResultOutcome.SKIPPED, genja.ResultScope.ROOT_ONLY, ["router2"]),
        (
            genja.ResultOutcome.SKIPPED,
            genja.ResultScope.RECURSIVE,
            ["router2", "router3"],
        ),
    ],
)
def test_outcome_and_scope_matching(selection_case, outcome, scope, expected):
    runtime, results = selection_case
    before = results.to_dict()
    selected = runtime.filter_by_result(results, outcome, scope=scope)
    assert selected.host_ids() == expected
    assert runtime.host_ids() == ["router1", "router2", "router3"]
    assert results.to_dict() == before
    assert selected.inventory() == runtime.inventory()


def test_selection_intersects_existing_filters_and_supports_later_runs(selection_case):
    runtime, results = selection_case
    current = runtime.filter_hosts(lambda host: host["hostname"] == "10.0.0.3")
    failed = current.filter_by_result(
        results, genja.ResultOutcome.FAILED, scope=genja.ResultScope.RECURSIVE
    )
    assert failed.host_ids() == ["router3"]
    later = failed.run_task(SelectionChild).task_results[0]
    assert later.passed_hosts == ["router3"]
    empty = failed.filter_by_result(
        results, genja.ResultOutcome.PASSED, scope=genja.ResultScope.ROOT_ONLY
    )
    assert empty.host_ids() == []
    assert (
        empty.filter_by_result(
            results, genja.ResultOutcome.FAILED, scope=genja.ResultScope.RECURSIVE
        ).host_ids()
        == []
    )


@pytest.mark.parametrize(
    "outcome, scope",
    [
        ("failed", genja.ResultScope.ROOT_ONLY),
        (True, genja.ResultScope.ROOT_ONLY),
        (genja.ResultScope.ROOT_ONLY, genja.ResultScope.ROOT_ONLY),
        (genja.ResultOutcome.FAILED, "recursive"),
        (genja.ResultOutcome.FAILED, True),
        (genja.ResultOutcome.FAILED, genja.ResultOutcome.FAILED),
        (None, None),
    ],
)
def test_selection_requires_enum_arguments(selection_case, outcome, scope):
    runtime, results = selection_case
    with pytest.raises(TypeError):
        runtime.filter_by_result(results, outcome, scope=scope)


def test_missing_and_empty_results_do_not_imply_skips(selection_case):
    _, results = selection_case
    missing = genja.Genja.from_hosts({"missing": {"hostname": "10.0.0.5"}})
    empty = (
        genja.Genja
        .from_hosts({})
        .with_runner("serial")
        .run_task(SelectionChild)
        .task_results[0]
    )
    for outcome in [
        genja.ResultOutcome.FAILED,
        genja.ResultOutcome.PASSED,
        genja.ResultOutcome.SKIPPED,
    ]:
        for tree in [results, empty]:
            assert (
                missing.filter_by_result(
                    tree, outcome, scope=genja.ResultScope.RECURSIVE
                ).host_ids()
                == []
            )


def test_selection_requires_results_and_keyword_scope(selection_case):
    runtime, results = selection_case
    with pytest.raises(TypeError):
        runtime.filter_by_result(results, genja.ResultOutcome.FAILED)
    with pytest.raises(TypeError):
        runtime.filter_by_result(
            results, genja.ResultOutcome.FAILED, genja.ResultScope.ROOT_ONLY
        )
    with pytest.raises(TypeError):
        runtime.filter_by_result(
            results.to_dict(),
            genja.ResultOutcome.FAILED,
            scope=genja.ResultScope.ROOT_ONLY,
        )


@pytest.mark.parametrize(
    "enum, value, name",
    [
        (genja.ResultOutcome.FAILED, "failed", "ResultOutcome.FAILED"),
        (genja.ResultOutcome.PASSED, "passed", "ResultOutcome.PASSED"),
        (genja.ResultOutcome.SKIPPED, "skipped", "ResultOutcome.SKIPPED"),
        (genja.ResultScope.ROOT_ONLY, "root_only", "ResultScope.ROOT_ONLY"),
        (genja.ResultScope.RECURSIVE, "recursive", "ResultScope.RECURSIVE"),
    ],
)
def test_selection_enum_values(enum, value, name):
    assert enum.value == value
    assert str(enum) == value
    assert repr(enum) == name
    assert copy.copy(enum) == enum
    assert copy.deepcopy(enum) == enum


@pytest.mark.asyncio
@pytest.mark.parametrize("runner", ["serial", "threaded"])
async def test_selection_reuses_retained_connections_and_shares_shutdown(runner):
    runtime, created, closed, _ = retention_runtime(
        2,
        genja.CoreConfig(
            connection_idle_timeout=60,
            reuse_connections_across_runs=True,
        ),
    )
    runtime = runtime.with_runner(runner)
    seen = {}

    @task(name="selection_session", connection_plugin_name="ssh")
    class Read:
        async def start_async(self, task, host, context):
            connection = context.connection()
            token = await connection.execute_command_async("session identity")
            seen.setdefault(connection.key.hostname, []).append(token)
            return TaskSuccessResult()

    try:
        warm = await runtime.run_task_async(Read)
        frozen = warm.to_dict()
        host_view = runtime.inventory()
        selected = runtime.filter_by_result(
            warm.task_results[0],
            genja.ResultOutcome.PASSED,
            scope=genja.ResultScope.ROOT_ONLY,
        )
        assert created == {"router0": 1, "router1": 1}
        assert closed == []
        assert runtime.host_ids() == ["router0", "router1"]
        assert runtime.inventory() == host_view
        assert warm.to_dict() == frozen
        revisit = await selected.run_task_async(Read)
        assert revisit.cleanup_summary()["retained"] == 2
        assert created == {"router0": 1, "router1": 1}
        assert closed == []
        assert all(
            len(tokens) == 2 and len(set(tokens)) == 1 for tokens in seen.values()
        )
        report = await selected.shutdown_async()
        assert sorted(closed) == ["router0", "router1"]
        assert await runtime.shutdown_async() == report
        after_shutdown = runtime.filter_by_result(
            warm.task_results[0],
            genja.ResultOutcome.PASSED,
            scope=genja.ResultScope.RECURSIVE,
        )
        empty = runtime.filter_by_result(
            warm.task_results[0],
            genja.ResultOutcome.FAILED,
            scope=genja.ResultScope.ROOT_ONLY,
        )
        for view in [runtime, selected, after_shutdown, empty]:
            with pytest.raises(ValueError):
                await view.run_task_async(Read)
        assert all(len(tokens) == 2 for tokens in seen.values())
        assert warm.to_dict() == frozen
    finally:
        await runtime.shutdown_async()


@pytest.mark.asyncio
@pytest.mark.parametrize("runner", ["serial", "threaded"])
async def test_selection_preserves_unconfirmed_timeout_and_blocks_recovery(runner):
    entered = asyncio.Event()
    cancelled = asyncio.Event()
    release = asyncio.Event()
    exited = asyncio.Event()
    later_calls = []

    @task(name="selection_seed")
    class Seed:
        async def start_async(self, task, host, context):
            return TaskSuccessResult()

    @task(name="selection_unconfirmed")
    class Slow:
        async def start_async(self, task, host, context):
            entered.set()
            try:
                try:
                    await release.wait()
                except asyncio.CancelledError:
                    cancelled.set()
                    await release.wait()
                return TaskSuccessResult()
            finally:
                exited.set()

    @task(name="selection_later")
    class Later:
        async def start_async(self, task, host, context):
            later_calls.append(host.hostname)
            return TaskSuccessResult()

    runtime = genja.Genja.from_hosts(
        {"router1": {"hostname": "10.0.0.1"}},
        settings=genja.Settings(
            runner=genja.RunnerConfig(plugin=runner, cleanup_timeout=0.01),
        ),
    )
    try:
        passed = (await runtime.run_task_async(Seed)).task_results[0]
        tasks = genja.Tasks()
        tasks.add_task(Slow)
        tasks.add_task(Later)
        run = await asyncio.wait_for(
            runtime.run_tasks_async(
                tasks,
                run_options=genja.TaskRunOptions(task_timeout=0.2),
            ),
            5,
        )
        assert entered.is_set() and cancelled.is_set() and not exited.is_set()
        failed, skipped = run.task_results
        frozen = run.to_dict()
        details = failed.to_dict()["hosts"]["router1"]["outcome"]["failed"]["details"]
        assert details["local_termination_confirmed"] is False
        assert (
            skipped.to_dict()["hosts"]["router1"]["outcome"]["skipped"]["reason"]
            == "timeout_cleanup_unconfirmed"
        )
        for results, outcome in [
            (failed, genja.ResultOutcome.FAILED),
            (skipped, genja.ResultOutcome.SKIPPED),
            (passed, genja.ResultOutcome.PASSED),
        ]:
            for scope in [genja.ResultScope.ROOT_ONLY, genja.ResultScope.RECURSIVE]:
                selected = runtime.filter_by_result(results, outcome, scope=scope)
                assert selected.host_ids() == ["router1"]
                ordinary = (await selected.run_task_async(Later)).task_results[0]
                assert ordinary.skipped_hosts == ["router1"]
                recovery = genja.Tasks()
                recovery.add_recovery_task(Later)
                recovered = await selected.run_tasks_async(recovery)
                assert recovered.task_results[0].skipped_hosts == ["router1"]
                assert not exited.is_set()
        assert later_calls == []
        assert run.to_dict() == frozen
        assert runtime.host_ids() == ["router1"]
    finally:
        release.set()
        if entered.is_set():
            await asyncio.wait_for(exited.wait(), 5)
        await runtime.shutdown_async()
