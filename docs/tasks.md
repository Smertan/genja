# Tasks

Tasks are the unit of work Genja executes against selected hosts. A task
receives task metadata, the current host, and runtime context, then returns a
structured result for that host.

For several root tasks in sequence, see [Task Lists](task-lists.md), including
ordered results, host-specific blocking, and recovery.

## Define A Task

=== ":fontawesome-brands-rust: Rust"

    Rust tasks use `#[genja_task(...)]` to define metadata and execution in one
    place.

    **Async task body**

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess,
    };
    use genja::genja_task;
    use serde_json::json;

    struct CollectFacts;

    #[genja_task(name = "collect_facts")]
    impl CollectFacts {
        async fn start_async(
            &self,
            host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new().with_result(
                json!({
                    "hostname": host.hostname(),
                    "platform": host.platform(),
                    "facts_collected": true,
                }),
            )))
        }
    }
    ```

    **Blocking task body**

    A synchronous task body uses `start(...)` and
    `BlockingTaskRuntimeContext`. Genja runs it on a blocking worker;
    Genja's `task_timeout` does not apply to blocking task bodies.

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        BlockingTaskRuntimeContext, HostTaskResult, TaskError, TaskSuccess,
    };
    use genja::genja_task;

    struct CollectFactsBlocking;

    #[genja_task(name = "collect_facts_blocking")]
    impl CollectFactsBlocking {
        fn start(
            &self,
            host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new().with_summary(
                format!("collected facts from {}", host.hostname().unwrap_or(host.id())),
            )))
        }
    }
    ```

=== ":fontawesome-brands-python: Python"

    Python tasks use the `@task(...)` decorator and define exactly one of
    `start(...)` or `start_async(...)`.

    **Async task body**

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult, task


    @task(name="collect_facts_async")
    class CollectFactsAsync:
        async def start_async(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            connection = context.connection()
            show_version = None
            if connection is not None:
                show_version = await connection.execute_command_async("show version")

            return TaskSuccessResult(
                summary=f"collected facts from {host.hostname}",
                metadata={
                    "hostname": host.hostname,
                    "platform": host.platform,
                    "show_version": show_version,
                },
            )
    ```

    **Blocking task body**

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult, task


    @task(name="collect_facts")
    class CollectFacts:
        def start(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            return TaskSuccessResult(
                summary=f"collected facts from {host.hostname}",
                metadata={
                    "hostname": host.hostname,
                    "platform": host.platform,
                    "facts_collected": True,
                },
            )
    ```

## Run A Task

Use the `CollectFacts` task defined above. The examples load the inventory and
runner from `settings.yaml` (see [Create Settings](quickstart.md#create-settings)),
then run the task against the selected hosts.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;

    fn main() -> Result<(), genja::GenjaError> {
        let genja = Genja::from_settings_file("settings.yaml")?;
        let results = genja.run_task(CollectFacts, 1)?.into_task_results().remove(0);

        let output = results.to_pretty_json_string().map_err(|err| {
            genja::GenjaError::Message(format!("failed to serialize task results: {err}"))
        })?;
        println!("{output}");

        Ok(())
    }
    ```

    ### Async Variant

    ```rust
    use genja::Genja;

    #[tokio::main]
    async fn main() -> Result<(), genja::GenjaError> {
        let genja = Genja::from_settings_file("settings.yaml")?;
        let results = genja
            .run_task_async(CollectFacts, 1)
            .await?.into_task_results().remove(0);

        let output = results.to_pretty_json_string().map_err(|err| {
            genja::GenjaError::Message(format!("failed to serialize task results: {err}"))
        })?;
        println!("{output}");

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja as genja_lib

    genja = genja_lib.Genja.from_settings_file("settings.yaml")
    results = (genja.run_task(
        CollectFacts,
        run_options=genja_lib.TaskRunOptions(max_depth=1),
    )).task_results[0]

    print(results.to_json(pretty=True))
    ```

`max_depth` bounds how far Genja recursively follows a task's subtask tree.
The root is depth `0`, its children are depth `1`, and each further generation
adds one. A task node beyond the limit does not run; Genja records a failed
host result at that node. Use `0` for a task with no subtasks, or set the
limit high enough for the deepest subtask you intend to run.

## Inspect Results

High-level task calls return `RunResults`: an ordered `task_results` collection
and one invocation `cleanup` report. A single-task call has one root; subtasks
stay inside that root. A task-list call may have several roots or none. Check
both host outcomes and cleanup evidence before treating the run as successful.

To select hosts for a later diagnostic or recovery task, use
[result-based host selection](inventory.md#selecting-hosts-by-result). Choose one
root's result tree, an outcome, and whether to include nested subtask results.
The resulting selection preserves execution eligibility and cleanup guards;
matching an outcome does not mark a host recovered or confirm cleanup.

=== ":fontawesome-brands-rust: Rust"

    Keep the wrapper when inspecting cleanup, and select a root for task summaries:

    ```rust
    let run = genja.run_task(CollectFacts, 1)?;
    let results = &run.task_results()[0];
    println!("cleanup successful: {}", run.cleanup().is_successful());
    ```

    ```rust
    let summary = results.task_summary();
    let hosts = summary.hosts();

    println!(
        "passed={} failed={} skipped={}",
        hosts.passed(),
        hosts.failed(),
        hosts.skipped(),
    );

    for host_id in results.failed_hosts() {
        println!("failed host: {host_id}");
    }
    ```

=== ":fontawesome-brands-python: Python"

    Keep the wrapper when inspecting cleanup, and select a root for host summaries:

    ```python
    run = genja.run_task(CollectFacts, run_options=genja_lib.TaskRunOptions(max_depth=1))
    results = run.task_results[0]
    print(run.cleanup)
    ```

    ```python
    print(results.host_summary())

    for host_id in results.failed_hosts:
        print(f"failed host: {host_id}")
    ```

Use `task_summary()` when you need recursive counts for a task tree with
sub-tasks. See [Result Formats](#result-formats) for normalized and raw output.

Execution errors and unsuccessful required cleanup preserve collected results.
Preflight errors, such as invalid configuration or a missing runner, occur before
task execution. Failed host outcomes alone are recorded in the task trees.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    match genja.run_task(CollectFacts, 1) {
        Ok(run) => println!("{} root(s)", run.task_results().len()),
        Err(genja::GenjaError::Run(error)) => {
            println!("cleanup: {:?}", error.results().cleanup());
            println!("collected roots: {}", error.results().task_results().len());
            if let Some(original) = error.execution_error() {
                eprintln!("execution: {original}");
            }
        }
        Err(error) => return Err(error),
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja

    try:
        run = runtime.run_task(CollectFacts)
    except genja.RunError as error:
        print(error.run_results.cleanup)
        print(error.run_results.task_results)
        if error.execution_error is not None:
            print(error.execution_error)  # also available as error.__cause__
    ```

`RunResults` JSON has `task_results` and `cleanup` fields. Each task tree uses
the [result format](#result-formats) selected by the exporter. Cleanup is separate
from host outcomes and appears once for the whole invocation, including an empty list.

## Ordered Task Lists And Recovery

To run several root tasks in order, inspect their results, and recover a host
after failure or confirmed timeout cleanup, follow the [Task Lists guide](task-lists.md).
Each root may have its own nested [subtask tree](#sub-tasks).

## Sub-Tasks

Sub-tasks let a task define child work that runs after the parent task. Use
sub-tasks for execution trees such as deploy, validate, and collect logs.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use std::sync::Arc;
    use genja::genja_core::task::Task;
    use genja::genja_task;

    struct ValidateConfig;

    #[genja_task(name = "validate_config")]
    impl ValidateConfig {
        async fn start_async(
            &self,
            _host: &genja::genja_core::inventory::Host,
            _context: &genja::genja_core::task::TaskRuntimeContext,
        ) -> Result<genja::genja_core::task::HostTaskResult, genja::genja_core::task::TaskError> {
            Ok(genja::genja_core::task::HostTaskResult::passed(
                genja::genja_core::task::TaskSuccess::new(),
            ))
        }
    }

    struct DeployConfig;

    #[genja_task(name = "deploy_config")]
    impl DeployConfig {
        async fn start_async(
            &self,
            _host: &genja::genja_core::inventory::Host,
            _context: &genja::genja_core::task::TaskRuntimeContext,
        ) -> Result<genja::genja_core::task::HostTaskResult, genja::genja_core::task::TaskError> {
            Ok(genja::genja_core::task::HostTaskResult::passed(
                genja::genja_core::task::TaskSuccess::new(),
            ))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            vec![Arc::new(ValidateConfig)]
        }
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult, task


    @task(name="validate_config")
    class ValidateConfig:
        def start(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            return TaskSuccessResult(summary=f"validated {host.hostname}")


    @task(name="deploy_config", sub_tasks=[ValidateConfig])
    class DeployConfig:
        def start(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            return TaskSuccessResult(summary=f"deployed {host.hostname}")
    ```

### Subtask Continuation

=== ":fontawesome-brands-rust: Rust"

    **Default: `SubtaskContinuation::OnParentSuccess`.** Genja runs a subtask
    on a host only when its parent's final result is `Passed` or
    `PassedWithWarnings`. If the parent is `Failed` or `Skipped`, Genja records
    `Skipped` for the omitted subtask without calling its execution or start
    hooks. This decision repeats at each depth; callers do not need to set the
    default explicitly.

    Select `SubtaskContinuation::Always` to allow subtasks after a failed or
    skipped parent when execution can continue. Depth limits and timeout
    safety stops still apply. Ordered root lists use separate controls.

    ```rust
    use genja::{SubtaskContinuation, TaskRunOptions};

    let options = TaskRunOptions::new(2)
        .with_subtask_continuation(SubtaskContinuation::Always);
    let results = genja.run_task_with_options(my_task, options)?.into_task_results().remove(0);
    ```

=== ":fontawesome-brands-python: Python"

    **Default: `genja.SubtaskContinuation.ON_PARENT_SUCCESS`.** Genja runs a
    subtask on a host only when its parent's final result is `Passed` or
    `PassedWithWarnings`. If the parent is `Failed` or `Skipped`, Genja records
    `Skipped` for the omitted subtask without calling its execution or start
    hooks. This decision repeats at each depth; callers do not need to set the
    default explicitly.

    Select `genja.SubtaskContinuation.ALWAYS` to allow subtasks after a failed
    or skipped parent when execution can continue. Depth limits and timeout
    safety stops still apply. Ordered root lists use separate controls.

    ```python
    import genja

    options = genja.TaskRunOptions(
        max_depth=2,
        subtask_continuation=genja.SubtaskContinuation.ALWAYS,
    )
    results = (runtime.run_task(MyTask, run_options=options)).task_results[0]
    ```

## Task Metadata

Task metadata declares a task's identity and optional capabilities. The settings
are grouped below; follow the links for behavior
and full examples.

=== ":fontawesome-brands-rust: Rust"

    Rust tasks are usually defined with `#[genja_task(...)]`. The macro is
    re-exported from the `genja` crate, so application code should normally import
    it from there:

    ```rust
    use genja::genja_task;
    ```

    The macro applies to an inherent `impl` block. It generates the task metadata
    and the `Task` implementation from the methods and attributes on that block.
    Most task authors work with the task struct and `#[genja_task]` implementation
    directly. `TaskDefinition` is Genja's runtime wrapper around a task instance; it
    is mainly used by registry, task-list, and lower-level runtime APIs rather than
    ordinary task authoring code.

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess,
    };
    use genja::genja_task;

    struct BackupConfig;

    #[genja_task(
        name = "backup_config",
        connection_plugin_name = "ssh",
        processors = ["audit"]
    )]
    impl BackupConfig {
        async fn start_async(
            &self,
            host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary(format!(
                    "backed up {}",
                    host.hostname().unwrap_or(host.id())
                )),
            ))
        }
    }
    ```

    **Identity and integrations**

    - `name`: task name shown in results and task trees
    - `connection_plugin_name`: connection to open; see
      [Connections](connection.md#select-a-connection-plugin)
    - `processors`: lifecycle hooks; see [Processors](#processors)

    **Execution policies**

    - `retry(...)`: authorization, attempt count, delay, and policy; see
      [Task Retry Overrides](#task-retry-overrides)
    - `task_timeout`: per-task async deadline in seconds; see
      [Runtime Invocation Options](#runtime-invocation-options)
    - `idempotency`: task-authored convergence checks; see
      [Idempotency Checks](#idempotency-checks)
    - `session_verification(...)`: post-change connection checks; see
      [Session Verification](#session-verification)
    - `supports_dry_run`: dry-run entrypoint opt-in; see
      [Dry-Run Execution](#dry-run-execution)

    **Composition and discovery**

    - `options(...)` helper: task-authored JSON data; see
      [Task-Authored Options](#task-authored-options)
    - `sub_tasks(...)` helper: nested child tasks; see [Sub-Tasks](#sub-tasks)
    - Stable task IDs and JSON construction: see
      [Task Registration](task-registration.md)

    **Grouped metadata** is written as nested macro arguments, not dotted keys:

    ```rust
    #[genja_task(
        name = "backup_config",
        connection_plugin_name = "ssh",
        retry(
            allow = true,
            max_attempts = 3,
            delay_ms = 500
        ),
        session_verification(
            max_attempts = 3,
            delay_ms = 5000
        )
    )]
    impl BackupConfig {
        // task methods
    }
    ```

    Define exactly one task entrypoint in the macro `impl` block:

    - `async fn start_async(...)` for async task bodies
    - `fn start(...)` for blocking task bodies

    The macro can also read optional helper methods from the same `impl` block, such
    as `options(...)` and `sub_tasks(...)`. Use those helpers when a task needs
    dynamic JSON options or child tasks in a task tree.

    For stable discovery and JSON construction by task ID, see
    [Task Registration](task-registration.md).

=== ":fontawesome-brands-python: Python"

    Python tasks use the `@task(...)` decorator for static task metadata.

    **Identity and integrations**

    - `name`: task name shown in results and task trees
    - `connection_plugin_name`: connection to open; see
      [Connections](connection.md#select-a-connection-plugin)
    - `processors`: lifecycle hooks; see [Processors](#processors)

    **Execution policies**

    - `retry`: task-level retry configuration; see
      [Task Retry Overrides](#task-retry-overrides)
    - `task_timeout`: per-task async deadline in seconds; see
      [Runtime Invocation Options](#runtime-invocation-options)
    - `idempotency`: task-authored convergence checks; see
      [Idempotency Checks](#idempotency-checks)
    - `session_verification`: post-change connection checks; see
      [Session Verification](#session-verification)
    - `supports_dry_run`: dry-run entrypoint opt-in; see
      [Dry-Run Execution](#dry-run-execution)

    **Composition and discovery**

    - `options`: task-authored JSON data; see
      [Task-Authored Options](#task-authored-options)
    - `sub_tasks`: nested child tasks; see [Sub-Tasks](#sub-tasks)
    - `registration`: stable task catalog metadata; see
      [Task Registration](task-registration.md)

## Task Inputs

Each task receives:

- task metadata: task name, options, processors, connection plugin, and sub-task
  metadata
- host data: hostname, port, username, password, platform, and inventory `data`
- runtime context: a `TaskRuntimeContext` value created by the runtime for the
  current task execution

Use task metadata for values that belong to the task definition. Use host data
for values that vary by inventory target. Use runtime context for values the
runner resolves while executing, such as the current retry attempt or an
optional task connection.

## Task-Authored Options

Task-authored `options` is JSON-serializable metadata supplied by the task
author and passed into task execution. It does not set runtime invocation
controls such as dry-run, deadlines, or subtask continuation.

=== ":fontawesome-brands-rust: Rust"

    Rust tasks expose dynamic options by defining an `options()` helper method
    inside the `#[genja_task(...)]` impl.

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess,
    };
    use genja::genja_task;
    use serde_json::json;

    struct BackupConfig {
        options: serde_json::Value,
    }

    #[genja_task(name = "backup_config")]
    impl BackupConfig {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let backup_path = self
                .options()
                .and_then(|options| options.get("backup_path"))
                .and_then(|value| value.as_str())
                .unwrap_or("/tmp/configs");

            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_summary(format!("backup path is {backup_path}")),
            ))
        }

        fn options(&self) -> Option<&serde_json::Value> {
            Some(&self.options)
        }
    }

    let task = BackupConfig {
        options: json!({"backup_path": "/tmp/configs", "compress": true}),
    };
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult, task


    @task(
        name="backup_config",
        options={"backup_path": "/tmp/configs", "compress": True},
    )
    class BackupConfig:
        def start(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            return TaskSuccessResult(
                summary=f"backup path is {task.options['backup_path']}",
            )
    ```

## Sync And Async Execution

=== ":fontawesome-brands-rust: Rust"

    Rust task execution has both sync and async entrypoints:

    - `run_task(...)` / `run_tasks(...)` for synchronous callers
    - `run_task_async(...)` / `run_tasks_async(...)` for callers already inside
      a Tokio runtime

    The sync wrappers return an error when called from an active Tokio runtime.
    In that case, use the async variants instead.

=== ":fontawesome-brands-python: Python"

    Python also exposes both sync and async entrypoints:

    - `run_task(...)` / `run_tasks(...)` for synchronous callers
    - `run_task_async(...)` / `run_tasks_async(...)` for async Python callers

    Use the async entrypoints when composing Genja with `asyncio.gather(...)`,
    `asyncio.wait_for(...)`, or other coroutine-based application code.

    Async task bodies and async idempotency checks submitted through these
    entrypoints run on the caller's Python event loop with both built-in runners,
    including when no task timeout is configured. They can await managed connection
    commands without occupying the Rust worker that executes those commands.

## Runtime Context

`TaskRuntimeContext` is passed into every task entrypoint call by the runtime.
It describes the current execution state for that specific host run.

The first execution has attempt `1`, the first retry has attempt `2`, and so on.

=== ":fontawesome-brands-rust: Rust"

    Use the context to inspect the current attempt or resolved connection:

    - `current_attempt()`: the 1-based attempt currently running
    - `connection()`: returns a revocable managed connection handle, if any
    - `retain_task_usage()`: returns an optional lifetime guard for actual work
      scheduled outside the task future; move the guard into that worker so
      shutdown can observe it after caller cancellation. Keeping a context clone
      alone does not extend task-work lifetime.
    - `has_connection()`: reports whether a connection was resolved

    ```rust
    async fn start(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        println!(
            "host={:?} attempt={}",
            host.hostname(),
            context.current_attempt()
        );
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
    ```

=== ":fontawesome-brands-python: Python"

    Use the task-facing context to inspect the current attempt or resolved
    connection:

    - `current_attempt`: the 1-based attempt currently running
    - `connection()`: returns a managed `TaskConnection` or `None`
    - `has_connection()`: returns `True` when a connection was resolved

    Depth bookkeeping stays internal to the runtime.

    Use `execute_command(...)` in blocking tasks and await
    `execute_command_async(...)` in async tasks. Operations use exclusive tracked
    access to the shared connection. The handle exposes `key` and `is_alive()`;
    plugin instances and custom plugin attributes are not exposed. Retaining a
    handle after its task-host execution ends does not extend its authorization.

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult


    def start(
        self,
        task: TaskInfo,
        host: Host,
        context: TaskRuntimeContext,
    ) -> TaskSuccessResult:
        print(
            f"task={task.name} "
            f"host={host.hostname} "
            f"attempt={context.current_attempt}"
        )
        return TaskSuccessResult()
    ```

## Result Types

A task returns one outcome per host: passed, failed, or skipped. The examples
below show how task authors construct each outcome. To read the results after
execution, see [Inspect Results](#inspect-results).

### Passed: Successful Output

A passed result can carry structured output in its optional `result` payload.
It can also include a summary, change status, a diff, warnings, messages, and
metadata. A success with important non-fatal warnings may be
`PassedWithWarnings`; it still counts as passed in host summaries.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::task::{HostTaskResult, TaskSuccess};

    let passed = HostTaskResult::passed(
        TaskSuccess::new()
            .with_summary("ok")
            .with_result(serde_json::json!({"facts_collected": true})),
    );
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import TaskSuccessResult

    passed = TaskSuccessResult(
        summary="ok",
        result={"facts_collected": True},
    )
    ```

    Python result models validate task-authored payloads and provide defaults.

### Failed: Failure Outcome

A failed result describes what went wrong. It can include a message, failure
kind, retryability, details, warnings, and messages. Mark a failure retryable
only when another attempt is safe. Genja does not infer whether a task is safe
to repeat or idempotent; retry policy and the failure's retryability decide
whether another attempt runs.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::task::{HostTaskResult, TaskFailure, TaskFailureKind};

    let failed = HostTaskResult::failed(
        TaskFailure::new(std::io::Error::other("temporary connection failure"))
            .with_kind(TaskFailureKind::Connection)
            .with_retryable(true),
    );
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import TaskFailureKind, TaskFailureResult

    failed = TaskFailureResult(
        message="temporary connection failure",
        kind=TaskFailureKind.CONNECTION,
        retryable=True,
    )
    ```

    For an enum-valued field such as `TaskFailureResult.kind`, pass the enum
    member `TaskFailureKind.CONNECTION`, not the string `"connection"`.
    Successful results do not need a failure kind.

#### Failure Kinds

Failure kinds classify the cause. Their serialized values are:

- `connection`
- `authentication`
- `validation`
- `timeout`
- `command`
- `unsupported`
- `internal`
- `external`

### Skipped: Work Not Applied

A skipped result records why the task did not apply to a host. Give it a
machine-readable reason and a human-readable message.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::task::{HostTaskResult, TaskSkip};

    let skipped = HostTaskResult::skipped_with_detail(
        TaskSkip::new()
            .with_reason("unsupported_platform")
            .with_message("host platform is not supported"),
    );
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import TaskSkipResult

    skipped = TaskSkipResult(
        reason="unsupported_platform",
        message="host platform is not supported",
    )
    ```

Return a classified failed or skipped result when the task knows the outcome.
Reserve raised errors for unexpected internal errors; see
[Error Behavior](#error-behavior).

## Error Behavior

A task can finish a host in three normal states:

- passed: the task completed successfully
- failed: the task ran and determined that the host failed
- skipped: the task intentionally did not apply to that host

=== ":fontawesome-brands-rust: Rust"

    Task entrypoints return `Result<HostTaskResult, TaskError>`. Returning
    `Ok(HostTaskResult::failed(...))` records a classified host failure.
    Returning `Err(TaskError)` reports an execution error from the task
    implementation.

=== ":fontawesome-brands-python: Python"

    Task entrypoints return `TaskSuccessResult`, `TaskFailureResult`, or
    `TaskSkipResult`. If the method raises an exception, the runtime records it
    as a failed task execution for that host.

The `core.raise_on_error` setting is not currently used as a task execution
policy. Task failures and task entrypoint errors are recorded in the result tree
regardless of that setting.

Sub-tasks run after their parent task for the same host. The runner enforces
the configured maximum depth, so a task tree can be defined once and run with
different depth limits depending on the workflow.

## Runtime Invocation Options

`TaskRunOptions` controls how a task or task list runs for one invocation.
It is separate from the task-authored `options` payload described in
[Task-Authored Options](#task-authored-options). Its controls are:

- `max_depth`: safety bound for recursive subtask execution, starting at `0`
  for the root task. A deeper task records a failed host result.
- `dry_run`: request dry-run entrypoints on tasks that support them. Defaults
  to `false`.
- `task_timeout`: optional deadline for each async task on each host. A
  task-declared limit takes precedence over this invocation value, which takes
  precedence over the runner default. An explicit limit on a blocking task is
  rejected before it begins.
- `subtask_continuation`: controls whether children run after their parent;
  see [Subtask Continuation](#subtask-continuation).

=== ":fontawesome-brands-rust: Rust"

    Supply `max_depth` in `TaskRunOptions::new(...)`. The default subtask
    continuation mode is `SubtaskContinuation::OnParentSuccess`; select
    `SubtaskContinuation::Always` only when children should be considered
    after a failed or skipped parent.

    A Rust async task timeout starts separately for each task on each host. It
    covers connection setup, convergence checks, attempts, retry waits, and
    verification. A subtask may declare a different limit; its clock begins
    when that subtask starts. Expiry produces a non-retryable host timeout with
    the phase and attempt in the failure details. Blocking tasks reject a
    declared timeout before connection setup. After async expiry, Genja
    observes local connection cleanup within `runner.cleanup_timeout` (five seconds
    by default) without
    extending the deadline. A timed-out subtask skips later siblings on that
    host.

=== ":fontawesome-brands-python: Python"

    `TaskRunOptions.max_depth` may be omitted to use the runner setting. The
    default subtask continuation mode is
    `genja.SubtaskContinuation.ON_PARENT_SUCCESS`; select
    `genja.SubtaskContinuation.ALWAYS` only when children should be considered
    after a failed or skipped parent.

    Python blocking tasks reject a declared timeout. Python async tasks
    without a Genja-managed connection can use an effective timeout through
    `run_task_async()` or `run_tasks_async()`, where Genja can request coroutine
    cancellation and observe its completion. Python async tasks requiring
    connection setup, and synchronous Python invocation methods, reject that
    deadline before execution until their bridge paths can observe
    cancellation. Use connection-plugin timeouts for blocking connection work.

For ordered root lists, `TaskListRunOptions` adds host-specific failure
and timeout controls. See [Per-Host Defaults](task-lists.md#per-host-defaults)
and [Allow Later Roots to Continue](task-lists.md#allow-later-roots-to-continue).

## Advanced Task Execution

The following controls shape retries, convergence checks, verification,
dry-run behavior, and processor hooks. Set task-authored behavior in the task
macro or decorator, and select invocation behavior with run options.

### Task Lifecycle Composition

Retry, idempotency, dry-run, and session verification are independent controls
that answer different questions during task execution:

| Feature | Question it answers |
| --- | --- |
| Retry | Should a retryable failed application attempt run again? |
| Idempotency | Is the desired managed state already present? |
| Dry-run | What would the task do without applying a change? |
| Session verification | Can a new management session connect after an applied change? |

For normal execution, Genja composes these controls in a fixed order:

1. Run the idempotency pre-check, if enabled.
2. Skip the task entrypoint if the pre-check reports convergence.
3. Run the task entrypoint.
4. Retry only when retry policy allows it and the task result is retryable.
5. If session verification is enabled and the application result is passed with
   `changed=true`, replace the task connection.
6. If idempotency post-check verification is enabled, run the post-check. When
   session verification is also enabled, this post-check runs through the
   replacement session.

Dry-run uses a different lifecycle:

1. Resolve and open any declared task connection.
2. Run only `dry_run(...)` or `dry_run_async(...)`.
3. Do not run idempotency checks.
4. Do not run session verification.
5. Return the planned result without applying a change.

The controls do not imply each other. Retry does not prove convergence or
new-session access. Idempotency does not prove that a new management session can
connect. Session verification does not rerun task application. Dry-run reports
planned behavior and does not trigger post-change checks.

### Task Retry Overrides

Task retry metadata overrides runner defaults for that task, field by field.
Retries occur only when the returned failure is marked `retryable`. A subtask
inherits its parent's selected algorithm unless it selects its own; its retry
count and delay still resolve from its own metadata and runner defaults.

The authored fields are `allow` (whether retries are permitted),
`max_attempts` (total attempts), `delay_ms` (base wait), and `policy`
(built-in algorithm). Exponential retry also accepts `factor` (multiplier)
and `max_delay_ms` (per-wait cap).

`delay_ms` is the base delay; the selected algorithm determines later waits.
`TaskSpec.overrides.retry` replaces authored retry metadata for that root only.

=== ":fontawesome-brands-rust: Rust"

    Use `retry(...)` in the task macro:

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskFailure, TaskFailureKind, TaskRuntimeContext,
    };
    use genja::genja_task;

    struct RetryableBackup;

    #[genja_task(
        name = "retryable_backup",
        connection_plugin_name = "ssh",
        retry(allow = true, max_attempts = 3, delay_ms = 500)
    )]
    impl RetryableBackup {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::failed(
                TaskFailure::new(std::io::Error::other("temporary rate limit"))
                    .with_kind(TaskFailureKind::External)
                    .with_retryable(true),
            ))
        }
    }
    ```

    To select exponential retry, add
    `policy = TaskRetryPolicyKind::Exponential`, `factor = 3`, and
    `max_delay_ms = 60000` inside `retry(...)`. Import
    `genja_core::task::TaskRetryPolicyKind`; the factor and cap are optional
    when using the defaults of 2 and 86,400,000 ms. The Rust builder uses
    `TaskRetryConfig::builder().policy(TaskRetryPolicyKind::Exponential)`.

=== ":fontawesome-brands-python: Python"

    Use `TaskRetryConfig` in the task decorator. For v0.5.x names, see
    [Migrating task retry names from v0.5.x](settings.md#migrating-task-retry-names-from-v05x).

    ```python
    from genja.task import (
        Host, TaskRetryConfig, TaskRetryPolicyKind, TaskFailureResult,
        TaskFailureKind, TaskInfo, TaskRuntimeContext, task,
    )

    @task(
        name="retryable_backup",
        connection_plugin_name="ssh",
        retry=TaskRetryConfig(
            allow=True, max_attempts=3, delay_ms=500,
            policy=TaskRetryPolicyKind.EXPONENTIAL,
            factor=3, max_delay_ms=60000,
        ),
    )
    class RetryableBackup:
        def start(
            self, task: TaskInfo, host: Host, context: TaskRuntimeContext,
        ) -> TaskFailureResult:
            return TaskFailureResult(
                message=f"temporary rate limit on {host.hostname}",
                kind=TaskFailureKind.EXTERNAL,
                retryable=True,
            )
    ```

    Python supports the built-in retry policies. Custom `TaskRetryPolicy`
    implementations are not exposed by the Python API.

### Custom Retry Policies { #custom-retry-policies-rust-only }

Subtasks inherit their parent's algorithm unless they select a built-in
policy themselves. Each task retains its own `allow`, `max_attempts`, and
`delay_ms` values and tracks attempts separately for each host.

=== ":fontawesome-brands-rust: Rust"

    The selected runner must support custom policies. The built-in `serial` and
    `threaded` runners do; a custom Rust runner must declare support or Genja
    returns an error before running the task. See
    [Custom Retry Policy Support](plugins/runners.md#custom-retry-policy-support) for runner
    authors.

    Implement `TaskRetryPolicy` to choose a wait after an eligible failure. The
    runtime checks retry authorization, the task's attempt limit, and the
    failure's `retryable` flag before calling the policy:

    ```rust
    use genja_core::task::{TaskRetryContext, TaskRetryDecision, TaskRetryPolicy};
    use std::time::Duration;

    struct ImmediateRetry;

    impl TaskRetryPolicy for ImmediateRetry {
        fn decide(&self, _context: &TaskRetryContext<'_>) -> TaskRetryDecision {
            TaskRetryDecision::RetryAfter(Duration::ZERO)
        }
    }

    // One task tree, with synchronous or asynchronous invocation:
    let results = genja.run_task_with_retry_policy(my_task, 1, ImmediateRetry)?.into_task_results().remove(0);
    // genja.run_task_with_retry_policy_async(my_task, 1, ImmediateRetry).await?.into_task_results().remove(0);
    ```

    For a task that supports dry-run, pass runtime options alongside the policy:

    ```rust
    use genja::TaskRunOptions;

    let options = TaskRunOptions::new(1).with_dry_run(true);
    let results = genja.run_task_with_retry_policy_and_options(
        my_dry_run_task,
        options,
        ImmediateRetry,
    )?.into_task_results().remove(0);
    ```

    The async form is `run_task_with_retry_policy_and_options_async(...)`.

    For a list, add each task with its own policy directly:

    ```rust
    use genja_core::task::{ExponentialRetry, Tasks};

    let mut tasks = Tasks::new();
    tasks.add_task_with_retry_policy(RetryableBackup, ImmediateRetry);
    tasks.add_task_with_retry_policy(
        RetryableBackup,
        ExponentialRetry::new(3, 60_000)?,
    );
    let results = genja.run_tasks(tasks, 1)?.into_task_results();
    ```

    `add_task(task)` still adds a task without an invocation policy. For a policy
    shared as a fallback across the list, use `run_tasks_with_retry_policy(...)`
    or its async form. To combine a list-wide fallback with dry-run, use
    `run_tasks_with_retry_policy_and_options(...)` or its async form.
    `TaskDefinition::with_retry_policy(...)` remains available
    when a caller already has a task definition to customize.

=== ":fontawesome-brands-python: Python"

    Select built-in retry policies through task or runner settings. The Python
    API does not expose custom `TaskRetryPolicy` implementations.

### Idempotency Checks

Idempotency is declared by the task author. When enabled, Genja checks the
current host state before calling the normal task entrypoint. If the host is
already converged, Genja records a passed result with `changed=false` and does
not call `start(...)` or `start_async(...)`.

Modes:

- `Disabled`: default behavior; no convergence check runs
- `Check`: run one pre-execution check
- `CheckAndVerify`: run the pre-execution check, apply when needed, then run the
  same check again after a passed application result

The check hook must match the task execution mode:

- blocking tasks implement `check(...)`
- async tasks implement `check_async(...)`

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, IdempotencyCheck, IdempotencyMode, TaskError,
        TaskRuntimeContext, TaskSuccess,
    };
    use genja::genja_task;

    struct EnsureNtp;

    #[genja_task(
        name = "ensure_ntp",
        connection_plugin_name = "ssh",
        idempotency = IdempotencyMode::CheckAndVerify,
    )]
    impl EnsureNtp {
        async fn check_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            let connection = context.connection().expect("ssh connection is configured");
            let mut connection = connection.lock().await.map_err(TaskError::new)?;
            let running = connection
                .execute_command("show running-config | include ^ntp server")
                .await?;

            let desired = "ntp server 192.0.2.10";
            if running.lines().any(|line| line.trim() == desired) {
                return Ok(IdempotencyCheck::converged(format!(
                    "{desired} is already configured"
                )));
            }

            Ok(IdempotencyCheck::change_required(format!("+{desired}"))
                .with_details(serde_json::json!({
                    "current": running,
                    "desired": desired,
                })))
        }

        async fn start_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let desired = "ntp server 192.0.2.10";
            let connection = context.connection().expect("ssh connection is configured");
            let mut connection = connection.lock().await.map_err(TaskError::new)?;
            connection
                .execute_command(format!("configure terminal\n{desired}\nend"))
                .await?;

            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_diff(format!("+{desired}"))
                    .with_summary("Configured NTP server"),
            ))
        }
    }

    let genja = Genja::from_settings_file("settings.yaml")?;
    let results = genja.run_task(EnsureNtp, 1)?.into_task_results().remove(0);
    # Ok::<(), genja::GenjaError>(())
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import asyncio

    import genja as genja_lib
    from genja.task import (
        Host,
        IdempotencyCheckResult,
        IdempotencyMode,
        TaskInfo,
        TaskRuntimeContext,
        TaskSuccessResult,
        task,
    )


    @task(
        name="ensure_ntp",
        connection_plugin_name="ssh",
        idempotency=IdempotencyMode.CHECK_AND_VERIFY,
        options={"server": "192.0.2.10"},
    )
    class EnsureNtp:
        async def check_async(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> IdempotencyCheckResult:
            connection = context.connection()
            running = await connection.execute_command_async(
                "show running-config | include ^ntp server"
            )

            desired = f"ntp server {task.options['server']}"
            if desired in {line.strip() for line in running.splitlines()}:
                return IdempotencyCheckResult.converged(
                    summary=f"{desired} is already configured",
                )

            return IdempotencyCheckResult.change_required(
                diff=f"+{desired}",
                details={
                    "current": running,
                    "desired": desired,
                },
            )

        async def start_async(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            connection = context.connection()
            desired = f"ntp server {task.options['server']}"
            await connection.execute_command_async(f"configure terminal\n{desired}\nend")

            return TaskSuccessResult(
                changed=True,
                diff=f"+{desired}",
                summary="Configured NTP server",
            )


    async def main() -> None:
        genja = genja_lib.Genja.from_settings_file("settings.yaml")
        results = (await genja.run_task_async(
            EnsureNtp,
            run_options=genja_lib.TaskRunOptions(max_depth=1),
        )).task_results[0]

        print(results.to_json(pretty=True))


    asyncio.run(main())
    ```

`CheckAndVerify` reuses the same check hook for post-application verification.
If the second check still reports `ChangeRequired`, Genja records a validation
failure. Verification only runs after the normal task entrypoint returns a
passed result.

If session verification is also enabled, Genja replaces the task connection
before running the `CheckAndVerify` post-check. The post-check therefore proves
state convergence through the newly established management session.

Idempotency checks should be read-only. They may open declared connections,
run inspection commands, normalize current state, calculate diffs, and return
diagnostic details. They should not apply configuration, save configuration,
create or delete resources, or call mutating task entrypoints.

Dry-run remains separate from idempotency. If dry-run is requested, Genja calls
the task dry-run hook and does not automatically call the idempotency check.
Task authors may call shared private inspection code from both hooks, but
dependent sub-tasks should account for parent dry-run behavior explicitly.

### Session Verification

Session verification is task-authored metadata for changes that can affect
management access, such as ACLs, authentication, routing, interfaces, and
control-plane configuration. It proves that Genja can close the existing
management connection and establish a genuinely new authenticated session after
the task applies a change.

Session verification is separate from retry and idempotency:

- retry controls whether a failed task application may run again
- idempotency checks whether desired managed state is present
- session verification checks whether a new management session can connect

Session verification runs only when all of these are true:

- the task declares session verification
- execution is not dry-run
- the task entrypoint returns a passed result
- the passed result has `changed=true`

It does not run after failed results, skipped results, unchanged passed results,
or dry-run execution. Session establishment attempts are not task application
retries; Genja does not call `start(...)` or `start_async(...)` again when a
replacement session attempt fails.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    #[genja_task(
        name = "replace_management_acl",
        connection_plugin_name = "ssh",
        session_verification(
            max_attempts = 3,
            delay_ms = 5000
        )
    )]
    impl ReplaceManagementAcl {
        // task methods
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import SessionVerificationConfig, task


    @task(
        name="replace_management_acl",
        connection_plugin_name="ssh",
        session_verification=SessionVerificationConfig(
            max_attempts=3,
            delay_ms=5000,
        ),
    )
    class ReplaceManagementAcl:
        # task methods
        ...
    ```

`max_attempts` defaults to `1` and must be greater than `0`. `delay_ms`
defaults to `0` and must be greater than or equal to `0`. Session verification
requires `connection_plugin_name` because there is no management connection to
replace without a declared connection plugin.

When session verification succeeds, Genja preserves the original passed task
result and records session-verification execution metadata. When a new session
cannot be established, Genja records a host-scoped connection failure. The
failure states that the change may already have been applied and that automatic
rollback is unavailable. Other hosts continue according to normal runner
behavior.

When the task also enables the idempotency post-check, Genja replaces the
connection before running it. The post-check therefore runs through the
replacement session. With idempotency disabled, successful replacement session
establishment is the verification. See [Idempotency Checks](#idempotency-checks)
for the Rust and Python mode names.

### Dry-Run Execution

Dry-run is an execution mode requested by the runtime. Task authors opt in by
declaring support and implementing the matching dry-run entrypoint.
If dry-run is requested for a task that does not declare support, Genja records
a host failure before calling the task body.

=== ":fontawesome-brands-rust: Rust"

    Declaring dry-run support without the matching dry-run method fails during
    macro expansion.

    ```rust
    use genja::Genja;
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskRunOptions, TaskRuntimeContext, TaskSuccess,
    };
    use genja::genja_task;

    struct ConfigureInterface;

    #[genja_task(
        name = "configure_interface",
        connection_plugin_name = "ssh",
        supports_dry_run = true,
    )]
    impl ConfigureInterface {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new().with_changed(true)))
        }

        async fn dry_run_async(
            &self,
            host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            assert!(context.dry_run());

            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_diff("- shutdown\n+ no shutdown")
                    .with_summary(format!("would update {}", host.hostname().unwrap_or("host"))),
            ))
        }
    }

    let genja = Genja::from_settings_file("settings.yaml")?;
    let results = genja.run_task_with_options(
        ConfigureInterface,
        TaskRunOptions::new(1).with_dry_run(true),
    )?.into_task_results().remove(0);
    # Ok::<(), genja::GenjaError>(())
    ```

=== ":fontawesome-brands-python: Python"

    Declaring dry-run support without the matching dry-run method fails during
    task decoration.

    ```python
    import genja as genja_lib
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult, task


    @task(
        name="configure_interface",
        connection_plugin_name="ssh",
        supports_dry_run=True,
    )
    class ConfigureInterface:
        def start(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            return TaskSuccessResult(changed=True)

        def dry_run(
            self,
            task: TaskInfo,
            host: Host,
            context: TaskRuntimeContext,
        ) -> TaskSuccessResult:
            assert context.dry_run

            return TaskSuccessResult(
                changed=True,
                diff="- shutdown\n+ no shutdown",
                summary=f"would update {host.hostname}",
            )


    genja = genja_lib.Genja.from_settings_file("settings.yaml")
    results = (genja.run_task(
        ConfigureInterface,
        run_options=genja_lib.TaskRunOptions(max_depth=1, dry_run=True),
    )).task_results[0]
    ```

During dry-run, Genja resolves the task normally and opens any declared task
connection before calling `dry_run(...)` or `dry_run_async(...)`. This validates
inventory, settings, plugin lookup, credentials, and connection establishment,
but opening a connection can still create external side effects such as login
audit records, sessions, locks, or rate-limit usage.

Dry-run entrypoints return the same result types as normal execution. Use
`changed=True` when normal execution is expected to change managed state, use
`changed=False` when the target is already in the desired state, and use `diff`,
`summary`, and `metadata` to describe the planned change. Serialized host
execution metadata includes `dry_run`, so consumers can distinguish a planned
change from an applied change.

Dry-run dispatch does not automatically invoke idempotency checks. Idempotency
checks inspect current state, while dry-run does not mutate state; automatically
checking child tasks can be misleading when a parent dry-run would have created
the prerequisite state. Task authors who want dry-run to reuse idempotency logic
can call their check hook from their dry-run hook, but dependent sub-tasks should
account for parent dry-run behavior explicitly.

Dry-run also does not run session verification. Session verification proves
post-change access after an applied change, and dry-run reports planned behavior
without applying that change.

### Processors

Processors are lifecycle hooks selected by task metadata. They are documented
in detail in [Processors](processors.md).

Use processors when task results need audit metadata, lightweight tracing, or
centralized result decoration. Tasks opt into them by plugin name:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_task;

    struct BackupConfig;

    #[genja_task(name = "backup_config", processors = ["audit"])]
    impl BackupConfig {
        async fn start_async(
            &self,
            _host: &genja::genja_core::inventory::Host,
            _context: &genja::genja_core::task::TaskRuntimeContext,
        ) -> Result<genja::genja_core::task::HostTaskResult, genja::genja_core::task::TaskError> {
            Ok(genja::genja_core::task::HostTaskResult::passed(
                genja::genja_core::task::TaskSuccess::new(),
            ))
        }
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    from genja.task import TaskSuccessResult, task


    @task(name="backup_config", processors=["audit"])
    class BackupConfig:
        def start(self, task, host, context):
            return TaskSuccessResult(summary=f"backed up {host.hostname}")
    ```


## Result Formats

### Run Results

High-level invocations return `RunResults`. Its exports contain two top-level
fields: `task_results`, an ordered list of root task trees, and `cleanup`, one
report for the entire invocation. Single-task calls contain one root; an empty
task list contains no roots. Subtasks stay inside their parent's result tree.

This normalized run excerpt omits task timing and detailed close evidence:

```json
{
  "task_results": [
    {
      "task_name": "collect_facts",
      "hosts": {
        "router1": {
          "outcome": {
            "passed": {
              "summary": "collected facts"
            }
          }
        }
      },
      "sub_tasks": {}
    }
  ],
  "cleanup": {
    "run_id": 42,
    "entries": [
      {
        "hostname": "router1",
        "plugin_name": "ssh",
        "generation": 7,
        "disposition": "closed"
      }
    ],
    "elapsed_seconds": 0.002
  }
}
```

### Cleanup Summary And Details

Each cleanup entry describes a tracked connection instance, so cleanup counts
can differ from host counts. `generation` is absent for initial-opening cleanup.
The optional `close` object contains the close evidence described below; shared
and intentionally retained instances have no close object. An invocation with
no tracked connections has an empty `entries` list.

| Cleanup disposition | Meaning at the observation boundary |
| --- | --- |
| `closed` | Local closure is confirmed. |
| `failed` | Closure returned an error. |
| `unconfirmed` | Local cleanup could not be confirmed. |
| `deferred` | Closure waits for active usage to finish. |
| `shared` | Another active invocation owns the connection. |
| `retained` | Explicit cross-run policy retains the connection. |

Cleanup snapshots do not change after return and do not rewrite host outcomes.
On execution or required cleanup failure, access the same wrapper through the
[run error](#inspect-results).

`cleanup_summary()` reports the run ID, total instance count, all six disposition
counts, and elapsed observation seconds. Its counts add up to `total`; an empty
report has zero counts. `cleanup_details()` exposes the same instance entries as
the full cleanup report. Both read the final snapshot, including when accessed
through a run error, and do not consult live backend state. These helpers do not
add fields to the exported run JSON.

Here, `run` is a local variable holding the `RunResults` returned by a high-level
task invocation. The examples assume a configured runtime and a `CollectFacts`
task:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    let run = genja.run_task(CollectFacts, 1)?;
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    run = runtime.run_task(CollectFacts)
    ```

For a successful run with one connection, `run.cleanup_summary()` produces this summary:

```json
{
  "run_id": 42,
  "total": 1,
  "closed": 1,
  "failed": 0,
  "unconfirmed": 0,
  "deferred": 0,
  "shared": 0,
  "retained": 0,
  "elapsed_seconds": 0.002
}
```

For that same run, `run.cleanup_details()` provides the connection's close evidence:

```json
[
  {
    "hostname": "router1",
    "plugin_name": "ssh",
    "generation": 7,
    "disposition": "closed",
    "close": {
      "hostname": "router1",
      "plugin_name": "ssh",
      "generation": 7,
      "reason": "run_finalization",
      "state": "closed",
      "close_requested": true,
      "close_returned": true,
      "close_success": true,
      "deferred_active_use": false,
      "lifecycle_pending": false,
      "elapsed_seconds": 0.001
    }
  }
]
```

`disposition` describes the invocation's final observation; `close` records the
instance's closure. A failed close includes `close.error` with a `message` and
sets `close_success` to false. Successful closure omits `error`. Shared and
intentionally retained entries omit `close`, and no tracked connections produces
an empty detail list. The close elapsed time describes that instance's operation;
the summary elapsed time describes the whole run's cleanup observation.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    let run = genja.run_task(CollectFacts, 1)?;
    println!("{}", run.to_pretty_json_string()?);
    println!("{}", run.to_raw_pretty_json_string()?);

    let results = &run.task_results()[0];
    println!("{}", results.to_pretty_json_string()?); // one task tree
    println!("cleanup: {:?}", run.cleanup());
    println!("summary: {:?}", run.cleanup_summary());
    println!("{}", serde_json::to_string_pretty(run.cleanup_details())?);
    for entry in run.cleanup_details() {
        println!("{} {} {:?}", entry.hostname, entry.plugin_name, entry.disposition);
    }
    ```

    The summary is a typed `RunCleanupSummary`; details borrow a slice of
    `RunCleanupEntry` values. On a run error, use
    `error.results().cleanup_summary()` and `error.results().cleanup_details()`.

=== ":fontawesome-brands-python: Python"

    ```python
    run = runtime.run_task(CollectFacts)
    print(run.to_json(pretty=True))
    data = run.to_dict()
    raw = run.to_dict(raw=True)

    results = run.task_results[0]
    print(results.to_json(pretty=True))  # one task tree
    print(run.cleanup)
    print(run.cleanup_summary())
    import json
    print(json.dumps(run.cleanup_details(), indent=2))
    for entry in run.cleanup_details():
        print(entry["hostname"], entry["plugin_name"], entry["disposition"])
    ```

    The summary is a dictionary and details are a list of dictionaries. Each call
    returns an independent copy. On a run error, use
    `error.run_results.cleanup_summary()` and `error.run_results.cleanup_details()`.

The runtime logs one summary for the observed invocation, using the same run ID
and counts. See [Run Cleanup Logs](logging-troubleshooting.md#run-cleanup-logs).

### Host Results

Each root in `task_results` contains per-host outcomes and execution metadata.
The examples below use `results` for one root selected from `run`, as shown above.

Both run and task-result exporters expose normalized and raw output:

- normalized output: default, with lowercase outcome keys and display timestamps and durations
- raw output: the underlying serialized timestamps and duration fields

Both modes retain each host's `outcome` object. Normalized keys use snake_case;
raw keys retain the Rust enum variant names. Connection cleanup fields have the
same schema in both modes.

| Normalized outcome key | Raw outcome key |
| --- | --- |
| `passed` | `Passed` |
| `passed_with_warnings` | `PassedWithWarnings` |
| `failed` | `Failed` |
| `skipped` | `Skipped` |

Per-host `execution_metadata` contains task timing, `attempts`, `retried`,
`retry_exhausted`, and `dry_run` at the top level. Additional execution domains
are nested: `connection` for initial setup and `session_verification` for
post-change replacement sessions. Task-authored output uses the result's `metadata` field.

For example, successful setup after one transient failure records:

```json
{
  "execution_metadata": {
    "attempts": 1,
    "retried": false,
    "retry_exhausted": false,
    "dry_run": false,
    "connection": {
      "attempts": 2,
      "max_attempts": 3,
      "cache_reused": false,
      "outcome": "opened",
      "recovered": true,
      "last_failure": {
        "kind": "transient",
        "message": "Connection service temporarily unavailable"
      },
      "cleanup": {
        "grace_seconds": 5.0,
        "elapsed_seconds": 0.001,
        "local_termination_confirmed": true,
        "connection_close_observed": true,
        "external_state_known": false
      }
    }
  }
}
```

This is a metadata excerpt; timing and other host result fields are omitted.
`connection` is absent when initial setup was not observed, including tasks
without a connection requirement and validation failures before setup. A task
reusing a live cached connection has zero connection `attempts`,
`cache_reused: true`, and `outcome: "cache_reused"`. A later task failure does not change the
connection outcome. Successful connection recovery does not itself produce a
task warning or increment task attempt counters.

The connection section uses the same schema across normalized and raw serialized
results:

| Field | Meaning |
| --- | --- |
| `attempts`, `max_attempts` | Opening attempts started and their total configured limit. Lock waits and cache reuse consume no attempts. |
| `outcome` | `opened`, `cache_reused`, or `failed`. |
| `recovered` | Setup succeeded after an earlier failure. Included only when true; absence means false. |
| `retry_exhausted` | An eligible failure reached the limit. Included only when true; absence means false, including permanent failure, task deadline, or unconfirmed cleanup. |
| `timeout_seconds` | Configured per-attempt limit, omitted when unset. |
| `stop_reason` | On failure: `attempts_exhausted`, `permanent_failure`, `unclassified_failure`, `task_deadline`, or `cleanup_unconfirmed`. |
| `last_failure` | Last backend classification (`transient`, `permanent`, `unclassified`) and diagnostic, retained after recovery. |
| `timeout` | When observed: `attempt_timeouts` and `task_deadline_expired`. A per-attempt timeout can exhaust retries; the overall task deadline prevents another attempt. |
| `cleanup` | When needed: observation budget and elapsed seconds, whether local opening finished and cleanup succeeded, and whether the last instance's close returned (including errors). This covers initial setup only; the budget is shared with later task cleanup. |

Optional fields are omitted when inapplicable. Connection `recovered` and
`retry_exhausted` are serialized only when true. Top-level task `retried` and
`retry_exhausted` fields are serialized as
booleans, including false values. The connection summary records the last failure
without a per-attempt history. Consumers can select `execution_metadata.connection` or individual
nested fields when processing results, without parsing diagnostic text.
Timeout and connection failure diagnostics are in `outcome.failed.details` in
normalized output, or `outcome.Failed.details` in raw output.
`connection.cleanup` describes initial setup observations; task execution cleanup
is reported in the failure details.

When closure is needed, `connection.cleanup.close` contains a snapshot of that
instance's close operation. Connection setup, timeout, and failed fresh-session
verification also expose an available snapshot in
`outcome.failed.details.connection_close` in normalized output
(`outcome.Failed.details.connection_close` in raw output). These diagnostics preserve the original
execution failure and describe local connection cleanup:

| Close field | Meaning |
| --- | --- |
| `hostname`, `plugin_name` | Inventory identity; resolved credentials are excluded. |
| `generation` | Managed instance identity, omitted for unmanaged and initial-opening instances. |
| `reason` | The event that initiated cleanup of this connection instance. Later cleanup requests share the same close operation and do not replace its recorded reason. Values: `opening_cleanup`, `task_timeout`, `parameter_change`, `unhealthy`, `replacement`, `abandoned_replacement`, `idle_expiry`, `idle_capacity` (the configured idle connection count was exceeded), `run_finalization` (end-of-run cleanup), or `shutdown` (manager-wide shutdown). |
| `state` | `pending`, `closed`, `failed`, `unconfirmed`, or `not_required`. A failed close returned an error; unconfirmed completion includes worker failure without a returned close. |
| `close_requested`, `close_returned`, `close_success` | Separate facts: requesting closure, observing its return, and observing success. |
| `deferred_active_use` | Closure currently waits for another lease or admitted operation. |
| `lifecycle_pending` | The key's lifecycle gate is held by another acquisition, replacement, or cleanup observer. A closed old instance alone does not confirm that owned replacement work ended. |
| `elapsed_seconds` | Time since the close request, frozen when the local operation finishes. Observation budgets have their own elapsed counters. |
| `error` | Optional diagnostic object with a `message`; Python backend exceptions include traceback and chained causes. |

Snapshots describe the observation at result creation. Backend work can continue
after the cleanup budget expires. A closed connection does not prove that remote
work stopped. Failed fresh-session setup also includes `connection_setup_error`
with its classification and primary diagnostic.

Task-timeout failure details also contain `connection_close_observed` and
`connection_close_success`. The first records whether the backend close returned,
including an error return; the second records successful local closure. For a
returned close error they are `true` and `false`, respectively, and the optional
`connection_close` snapshot has `state: "failed"` with an error diagnostic.
These two top-level booleans describe task-timeout cleanup; inspect the nested
snapshot's `close_returned` and `close_success` for other close observations.

For successful local closure after a task timeout, the relevant fields in
`outcome.failed.details` look like this (other fields omitted):

```json
{
  "connection_close_requested": true,
  "connection_close_observed": true,
  "connection_close_success": true,
  "connection_close": {
    "reason": "task_timeout",
    "state": "closed",
    "close_requested": true,
    "close_returned": true,
    "close_success": true,
    "deferred_active_use": false,
    "lifecycle_pending": false
  }
}
```

The optional `error` field is absent on success. Successful cleanup preserves the
task's timeout failure; it does not turn the host outcome into a passed result.
Both APIs expose this output through the access examples below.

A passed host result can also retain initial-setup cleanup observations when an
opening attempt fails, its instance closes successfully, and a later attempt
opens a working session. In that case,
`execution_metadata.connection.cleanup.close.state` is `closed` and
`close_success` is `true`; those observations describe the discarded instance.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    let json = results.to_pretty_json_string().map_err(|err| {
        genja::GenjaError::Message(format!("failed to serialize task results: {err}"))
    })?;
    println!("{json}");

    let raw_json = results.to_raw_pretty_json_string().map_err(|err| {
        genja::GenjaError::Message(format!("failed to serialize raw task results: {err}"))
    })?;
    println!("{raw_json}");
    ```

    Connection `recovered` and `retry_exhausted` are booleans in the Rust metadata
    API even when false values are omitted from serialized output.

    Per-host timing and retry data are on
    `HostTaskResult.execution_metadata`, outside success and failure payloads.
    For example:

    ```rust
    if let Some(failure) = host_result.failure() {
        println!("failed: {}", failure.message());
    }

    if let Some(duration) = host_result.execution_metadata().duration_display() {
        println!("duration: {duration}");
    }
    ```

    Read cleanup facts from a host's failure details when present:

    ```rust
    if let Some(details) = results
        .host_result("router1")
        .and_then(|host| host.failure())
        .and_then(|failure| failure.details())
    {
        for field in [
            "connection_close_observed",
            "connection_close_success",
            "connection_close",
        ] {
            if let Some(value) = details.get(field) {
                println!("{field}: {value}");
            }
        }
    }
    ```

    Initial-setup close observations also have a typed metadata accessor, including
    cleanup from an opening attempt followed by successful recovery:

    ```rust
    if let Some(close) = results
        .host_result("router1")
        .and_then(|host| host.execution_metadata().connection())
        .and_then(|connection| connection.cleanup.as_ref())
        .and_then(|cleanup| cleanup.close.as_ref())
    {
        println!("setup close state: {:?}", close.state);
        println!("setup close succeeded: {}", close.close_success);
        if let Some(error) = &close.error {
            println!("setup close error: {error}");
        }
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    print(results.to_json(pretty=True))
    data = results.to_dict()

    print(results.to_json(raw=True, pretty=True))
    raw = results.to_dict(raw=True)
    ```

    Python result helpers expose `to_dict()` for the JSON-compatible form
    consumed by the runtime.

    Access normalized failure details under `outcome.failed.details`:

    ```python
    host = results.to_dict()["hosts"]["router1"]
    failure = host.get("outcome", {}).get("failed", {})
    details = failure.get("details") or {}

    for field in (
        "connection_close_observed",
        "connection_close_success",
        "connection_close",
    ):
        if field in details:
            print(f"{field}: {details[field]}")
    ```

    With `results.to_dict(raw=True)`, the corresponding outcome key is `Failed`.
    `to_json()` uses the same normalized keys; `to_json(raw=True)` uses raw keys.
    This switch is available on `RunResults` and `TaskResults`. An individual native
    `HostTaskResult.to_dict()` uses Rust variant names, as do instance-level
    processor callback payloads.

    Initial-setup close observations are also available in execution metadata,
    including cleanup from an opening attempt followed by successful recovery:

    ```python
    connection = host.get("execution_metadata", {}).get("connection", {})
    close = connection.get("cleanup", {}).get("close")
    if close is not None:
        print("setup close state:", close["state"])
        print("setup close succeeded:", close["close_success"])
        if "error" in close:
            print("setup close error:", close["error"]["message"])
    ```

Within each normalized task tree, success fields such as `summary`, `metadata`, and
`messages` belong to the `outcome.passed` payload. Failure details belong to
`outcome.failed.details`. This single-task-tree excerpt omits timing and execution metadata:

```json
{
  "task_name": "collect_facts",
  "hosts": {
    "router1": {
      "outcome": {
        "passed": {
          "summary": "collected facts from 10.0.0.1",
          "metadata": {
            "platform": "ios"
          }
        }
      }
    }
  },
  "sub_tasks": {}
}
```

## Repository Examples

The repository includes task examples for both languages:

=== ":fontawesome-brands-rust: Rust"

    ```bash
    cargo run -p genja --example run_task
    cargo run -p genja --example run_task_tree
    ```

=== ":fontawesome-brands-python: Python"

    ```bash
    python genja/examples/python/run_task.py
    python genja/examples/python/run_task_tree.py
    ```
