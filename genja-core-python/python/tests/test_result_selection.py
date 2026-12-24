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
