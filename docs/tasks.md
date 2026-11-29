# Tasks

Tasks are the unit of work Genja executes against selected hosts. A task
receives task metadata, the current host, and runtime context, then returns a
structured result for that host.

For an ordered list of tasks and a recovery step after a host failure, see
[Ordered Task Lists And Recovery](#ordered-task-lists-and-recovery).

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
                show_version = await connection.execute_command("show version")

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
runner from `settings.yaml`, then run the task against the selected hosts.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;

    fn main() -> Result<(), genja::GenjaError> {
        let genja = Genja::from_settings_file("settings.yaml")?;
        let results = genja.run_task(CollectFacts, 1)?;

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
            .await?;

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
    results = genja.run_task(
        CollectFacts,
        run_options=genja_lib.TaskRunOptions(max_depth=1),
    )

    print(results.to_json(pretty=True))
    ```

The maximum depth controls nested sub-task execution. Use `0` when only the
top-level task should run, and a higher value when sub-tasks are expected.

## Inspect Results

`run_task(...)` returns a task result tree. Check the host summary before
assuming the task succeeded for every host.

=== ":fontawesome-brands-rust: Rust"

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

    ```python
    print(results.host_summary())

    for host_id in results.failed_hosts:
        print(f"failed host: {host_id}")
    ```

Use `task_summary()` when you need recursive counts for a task tree with
sub-tasks. See [Result Formats](#result-formats) for normalized and raw output.

## Task Metadata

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

    The common macro options are:

    - `name`: task name shown in results and task trees
    - `connection_plugin_name`: connection plugin to open before task execution
    - `processors`: processor plugin names to run around task execution
    - `retry.allow`: optional task-level override for whether retries are allowed
    - `retry.max_attempts`: optional task-level override for total task attempts
    - `retry.delay_ms`: optional base delay in milliseconds between retry attempts
    - `retry.policy`: optional `TaskRetryPolicyKind` algorithm selection
    - `retry.factor` and `retry.max_delay_ms`: optional exponential multiplier and per-wait cap
    - `task_timeout`: optional timeout for this task in seconds, including fractions
    - `session_verification.max_attempts`: optional post-change new-session attempt count
    - `session_verification.delay_ms`: optional fixed delay in milliseconds between new-session attempts
    - `supports_dry_run`: opt into runtime dry-run dispatch
    - `idempotency`: opt into task-authored convergence checks with
      `IdempotencyMode::Check` or `IdempotencyMode::CheckAndVerify`

    A Rust async task timeout starts separately for each task on each host. It covers the
    connection, convergence checks, attempts, retry waits, and verification. A
    subtask can declare a different limit; its clock begins when that subtask
    starts. Expiry is reported as a non-retryable host timeout with the phase and
    attempt in the failure details. Blocking tasks reject a declared timeout before
    connection setup. After async expiry, Genja observes local connection cleanup
    for at most five seconds without extending the task deadline. A timed-out
    subtask skips later sibling subtasks on that host.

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

    To select exponential retry for a Rust task, add
    `policy = TaskRetryPolicyKind::Exponential`, `factor = 3`, and
    `max_delay_ms = 60000` inside `retry(...)`. Import
    `genja_core::task::TaskRetryPolicyKind`; the factor and cap are optional when
    using the defaults of 2 and 86,400,000 ms. The Rust builder uses
    `TaskRetryConfig::builder().policy(TaskRetryPolicyKind::Exponential)`.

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

    Common decorator options:

    - `name`: task name shown in results and task trees
    - `connection_plugin_name`: connection plugin to open before task execution
    - `processors`: processor plugin names to run around task execution
    - `sub_tasks`: child tasks to execute beneath the current task
    - `retry`: optional grouped task-level retry overrides
    - `task_timeout`: optional timeout for this task in seconds, including fractions
    - `session_verification`: optional post-change new-session verification metadata
    - `supports_dry_run`: opt into runtime dry-run dispatch
    - `idempotency`: opt into task-authored convergence checks with
      `IdempotencyMode.CHECK` or `IdempotencyMode.CHECK_AND_VERIFY`
    - `registration`: optional stable task catalog metadata; see
      [Task Registration](task-registration.md)

    Python blocking tasks reject a declared timeout. Python async tasks without a
    Genja-managed connection can use an effective timeout through
    `run_task_async()` or `run_tasks_async()`, where Genja can request coroutine
    cancellation and observe its completion. Python async tasks requiring connection
    setup, and synchronous Python invocation methods, reject that deadline before
    execution until their bridge paths can observe cancellation.
    Use connection-plugin timeouts for blocking connection work.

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
    let results = genja.run_task_with_options(my_task, options)?;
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
    results = runtime.run_task(MyTask, run_options=options)
    ```

## Custom Retry Policies (Rust only)

**Rust only:** Python tasks can select the built-in retry policies, but cannot
provide a custom `TaskRetryPolicy` implementation.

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
let results = genja.run_task_with_retry_policy(my_task, 1, ImmediateRetry)?;
// genja.run_task_with_retry_policy_async(my_task, 1, ImmediateRetry).await?;
```

For a task that supports dry-run, pass runtime options alongside the policy:

```rust
use genja::TaskRunOptions;

let options = TaskRunOptions::new(1).with_dry_run(true);
let results = genja.run_task_with_retry_policy_and_options(
    my_dry_run_task,
    options,
    ImmediateRetry,
)?;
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
let results = genja.run_tasks(tasks, 1)?;
```

`add_task(task)` still adds a task without an invocation policy. For a policy
shared as a fallback across the list, use `run_tasks_with_retry_policy(...)`
or its async form. To combine a list-wide fallback with dry-run, use
`run_tasks_with_retry_policy_and_options(...)` or its async form.
`TaskDefinition::with_retry_policy(...)` remains available
when a caller already has a task definition to customize.
Subtasks inherit their parent's algorithm unless they select a built-in
policy themselves. Each task retains its own `allow`, `max_attempts`, and
`delay_ms` values and tracks attempts separately for each host.

## Task Retry Overrides

Task retry metadata overrides runner defaults for that task, field by field.
Retries occur only when the returned failure is marked `retryable`. A subtask
inherits its parent's selected algorithm unless it selects its own; its retry
count and delay still resolve from its own metadata and runner defaults.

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
    implementations are available to Rust callers only.

`delay_ms` is the base delay; the selected algorithm determines later waits.
`TaskSpec.overrides.retry` replaces authored retry metadata for that root only.

## Session Verification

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

## Runtime Context

`TaskRuntimeContext` is passed into every task entrypoint call by the runtime.
It describes the current execution state for that specific host run.

The first execution has attempt `1`, the first retry has attempt `2`, and so on.

=== ":fontawesome-brands-rust: Rust"

    Use the context to inspect the current attempt or resolved connection:

    - `current_attempt()`: the 1-based attempt currently running
    - `connection()`: returns the resolved connection, if any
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
    - `connection()`: returns the resolved connection object or `None`
    - `has_connection()`: returns `True` when a connection was resolved

    Depth bookkeeping stays internal to the runtime.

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

- `max_depth`: maximum subtask depth, starting at 0 for the root task. Rust
  callers provide it in `TaskRunOptions::new(...)`; Python callers may omit it
  to use the runner setting.
- `dry_run`: request dry-run entrypoints on tasks that support them. Defaults
  to `false`.
- `task_timeout`: optional deadline for each async task on each host. A
  task-declared limit takes precedence over this invocation value, which takes
  precedence over the runner default. An explicit limit on a blocking task is
  rejected before it begins.
- `subtask_continuation`: choose `OnParentSuccess` / `ON_PARENT_SUCCESS`
  (the default) or `Always` / `ALWAYS`. See [Subtask Continuation](#subtask-continuation).

For ordered root-task lists, `TaskListRunOptions` wraps `TaskRunOptions` and
adds two independent host controls:

| Control | Rust / Python option | Effect on later ordinary roots on that host |
| --- | --- | --- |
| `failure_control` | `SkipRemainingForHost` / `SKIP_REMAINING_FOR_HOST` (default) | Skip after any finalized failure in a root or descendant. |
| `failure_control` | `Continue` / `CONTINUE` | A failure adds no failure block; timeout control still applies. |
| `timeout_control` | `SkipRemainingForHost` / `SKIP_REMAINING_FOR_HOST` (default) | Skip after a root or descendant deadline expires. |
| `timeout_control` | `Continue` / `CONTINUE` | A deadline adds no timeout block; failure control still applies because a timeout is also a failed result. |

Genja calls a runner's `run_tasks(...)` list override only when both controls
are `Continue`. With either default blocking control, Genja calls `run_task(...)`
once per root so it can update host eligibility between roots. This means a
custom runner's batch override will not be used by default. See
[Task List Execution](plugins/runners.md#task-list-execution) for runner
implementation details.

Blocks apply only to the affected host and this list invocation. Mark a
recovery root with `Tasks::add_recovery_task(...)` or
`TaskDefinition::with_recovery_root()` in Rust, or
`Tasks.add_recovery_task(...)` in Python. It may run on a failure-blocked host
or after confirmed timeout cleanup, and clears the blocks only when its entire
tree passes. Unconfirmed timeout cleanup prevents recovery. Multiple recovery
roots may appear in one list; a later one can retry after an earlier recovery
fails. Recovery roots also run on healthy hosts, so they should handle hosts
that need no repair. Neither list control changes parent-subtask continuation.

## Ordered Task Lists And Recovery

Add roots to `Tasks` in execution order. Use `add_recovery_task(...)` to mark a
root that can run on a host blocked by an earlier failure or confirmed timeout.
The recovery task uses the usual passed, failed, or skipped result; there is no
special recovery result. Its root and every child must pass to unblock the host.
The recovery root also runs on healthy hosts, so it should handle hosts that
need no repair.

In this example the check runs first. If it fails, Genja skips ordinary roots
until the recovery root passes. Both snippets use in-memory state to show the
result flow; replace the repair and verification with device operations.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use genja::genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskFailure, TaskRuntimeContext, TaskSuccess, Tasks,
    };
    use genja::{Genja, genja_task};

    struct CheckConnection {
        healthy: Arc<AtomicBool>,
    }

    #[genja_task(name = "check_connection")]
    impl CheckConnection {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            if self.healthy.load(Ordering::SeqCst) {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            } else {
                Ok(HostTaskResult::failed(TaskFailure::new(
                    std::io::Error::other("connection check failed"),
                )))
            }
        }
    }

    struct RepairAndVerifyConnection {
        healthy: Arc<AtomicBool>,
        repair_succeeds: bool,
    }

    #[genja_task(name = "repair_connection")]
    impl RepairAndVerifyConnection {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            // Replace this assignment with the repair operation.
            self.healthy.store(self.repair_succeeds, Ordering::SeqCst);
            if self.healthy.load(Ordering::SeqCst) {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            } else {
                Ok(HostTaskResult::failed(TaskFailure::new(
                    std::io::Error::other("repair did not verify"),
                )))
            }
        }
    }

    struct DeployConfig;

    #[genja_task(name = "deploy_config")]
    impl DeployConfig {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }
    }

    fn main() -> Result<(), genja::GenjaError> {
        let mut hosts = Hosts::new();
        hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
        let genja = Genja::from_inventory(Inventory::builder().hosts(hosts).build());
        let healthy = Arc::new(AtomicBool::new(false));

        let mut tasks = Tasks::new();
        tasks.add_task(CheckConnection {
            healthy: Arc::clone(&healthy),
        });
        tasks.add_recovery_task(RepairAndVerifyConnection {
            healthy,
            repair_succeeds: true,
        });
        tasks.add_task(DeployConfig);

        let results = genja.run_tasks(tasks, 0)?;
        assert!(results[0].host_result("router1").unwrap().is_failed());
        assert!(results[1].host_result("router1").unwrap().is_passed());
        assert!(results[2].host_result("router1").unwrap().is_passed());
        // If repair_succeeds were false, results[2] would be skipped.
        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import asyncio
    import genja
    from genja.task import Host, TaskFailureResult, TaskSuccessResult, task

    # Example state for one host. Replace these checks with real device work.
    connection_healthy = False
    repair_succeeds = True

    @task(name="check_connection")
    class CheckConnection:
        async def start_async(self, task, host, context):
            if connection_healthy:
                return TaskSuccessResult(summary="connection healthy")
            return TaskFailureResult(message="connection check failed")

    @task(name="repair_connection")
    class RepairAndVerifyConnection:
        async def start_async(self, task, host, context):
            global connection_healthy
            connection_healthy = repair_succeeds  # Perform the repair here.
            if connection_healthy:  # Verify the repair here.
                return TaskSuccessResult(summary="connection verified")
            return TaskFailureResult(message="repair did not verify")

    @task(name="deploy_config")
    class DeployConfig:
        async def start_async(self, task, host, context):
            return TaskSuccessResult(summary="deployed")

    tasks = genja.Tasks()
    tasks.add_task(CheckConnection)
    tasks.add_recovery_task(RepairAndVerifyConnection)
    tasks.add_task(DeployConfig)

    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    }).with_runner("serial")
    results = asyncio.run(runtime.run_tasks_async(tasks))
    assert results[0].failed_hosts == ["router1"]
    assert results[1].passed_hosts == ["router1"]
    assert results[2].passed_hosts == ["router1"]
    # If repair_succeeds were False, results[2].skipped_hosts would include router1.
    ```

Both APIs accept more than one recovery root. An explicit `Continue` option
lets ordinary roots run after failures; recovery designation has no scheduling
effect in that mode.

## Idempotency Checks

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
            let mut connection = connection.lock().await;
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
            let mut connection = connection.lock().await;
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
    let results = genja.run_task(EnsureNtp, 1)?;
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
            running = await connection.execute_command(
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
            await connection.execute_command(f"configure terminal\n{desired}\nend")

            return TaskSuccessResult(
                changed=True,
                diff=f"+{desired}",
                summary="Configured NTP server",
            )


    async def main() -> None:
        genja = genja_lib.Genja.from_settings_file("settings.yaml")
        results = await genja.run_task_async(
            EnsureNtp,
            run_options=genja_lib.TaskRunOptions(max_depth=1),
        )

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

## Dry-Run Execution

Dry-run is an execution mode requested by the runtime. Task authors opt in by
declaring support and implementing the matching dry-run entrypoint.

=== ":fontawesome-brands-rust: Rust"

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
    )?;
    # Ok::<(), genja::GenjaError>(())
    ```

=== ":fontawesome-brands-python: Python"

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
    results = genja.run_task(
        ConfigureInterface,
        run_options=genja_lib.TaskRunOptions(max_depth=1, dry_run=True),
    )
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

If dry-run is requested for a task that does not declare support, Genja records a
clear host failure before calling `start(...)` or `start_async(...)`. Declaring
dry-run support without the matching dry-run method fails during macro expansion
or Python task decoration.

## Task Lifecycle Composition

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
6. If `CheckAndVerify` is enabled, run the post-check. When session verification
   is also enabled, this post-check runs through the replacement session.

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

## Result Formats

Full results have two useful output shapes:

- normalized output: default, stable field names for reports and scripts
- raw output: internal enum-shaped data for debugging and bridge/plugin code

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

=== ":fontawesome-brands-python: Python"

    ```python
    print(results.to_json(pretty=True))
    data = results.to_dict()

    print(results.to_json(raw=True, pretty=True))
    raw = results.to_dict(raw=True)
    ```

    Python result helpers expose `to_dict()` for the JSON-compatible form
    consumed by the runtime.

Normalized output stores each host result with fields such as `status`,
`summary`, `metadata`, and `messages`:

```json
{
  "task_name": "collect_facts",
  "hosts": {
    "router1": {
      "status": "passed",
      "summary": "collected facts from 10.0.0.1",
      "metadata": {
        "platform": "ios"
      }
    }
  },
  "sub_tasks": {}
}
```

Raw output preserves the underlying variant names, such as `Passed`,
`PassedWithWarnings`, `Failed`, and `Skipped`:

```json
{
  "task_name": "collect_facts",
  "hosts": {
    "router1": {
      "Passed": {
        "summary": "collected facts from 10.0.0.1",
        "metadata": {
          "platform": "ios"
        }
      }
    }
  },
  "sub_tasks": {}
}
```

## Processors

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
