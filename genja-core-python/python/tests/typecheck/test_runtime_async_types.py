from __future__ import annotations

from collections.abc import Awaitable
from typing import Any

from genja import (
    Genja,
    TaskListFailureControl,
    TaskListRunOptions,
    TaskListTimeoutControl,
    RunResults,
    TaskRunOptions,
    Tasks,
    SubtaskContinuation,
)
from genja.task import Host, TaskSuccessResult, task


@task(name="typecheck_runtime_async")
class RuntimeAsyncTypecheckTask:
    async def start_async(self, task, host: Host, context) -> TaskSuccessResult:
        return TaskSuccessResult(summary=f"handled {host.hostname}")


def check_runtime_async_types() -> None:
    runtime = Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    })
    tasks = Tasks()
    tasks.add_task(RuntimeAsyncTypecheckTask)
    tasks.add_recovery_task(RuntimeAsyncTypecheckTask)
    recovery_root: bool = tasks[1].is_recovery_root

    one: Awaitable[RunResults] = runtime.run_task_async(RuntimeAsyncTypecheckTask)
    many: Awaitable[RunResults] = runtime.run_tasks_async(tasks)
    list_options = TaskListRunOptions(
        TaskRunOptions(
            task_timeout=0.5,
            subtask_continuation=SubtaskContinuation.ON_PARENT_SUCCESS,
        ),
        TaskListTimeoutControl.SKIP_REMAINING_FOR_HOST,
        TaskListFailureControl.SKIP_REMAINING_FOR_HOST,
    )
    list_options = list_options.with_failure_control(TaskListFailureControl.CONTINUE)
    controlled: Awaitable[RunResults] = runtime.run_tasks_async(
        tasks, run_options=list_options
    )

    _ = one
    _ = many
    _ = controlled
    _ = recovery_root
    shutdown: Awaitable[dict[str, Any]] = runtime.shutdown_async(timeout=180)
    _ = shutdown


def check_run_cleanup_types(run: RunResults) -> None:
    summary: dict[str, Any] = run.cleanup_summary()
    details: list[dict[str, Any]] = run.cleanup_details()
    _ = summary, details


def check_sync_shutdown_types(runtime: Genja) -> dict[str, Any]:
    return runtime.shutdown(timeout=180)
