# Task Lists

An ordered task list runs root tasks in the order you add them. Use it when
one step should follow another across selected hosts, such as checking a
connection, repairing it if needed, and deploying a configuration. To define
one task first, start with the [Tasks guide](tasks.md#define-a-task).

## Roots and Subtasks

Each entry in a `Tasks` list is a **root**. A root may define its own nested
**subtasks**, forming a tree. The list orders roots; each root's
[Sub-Tasks](tasks.md#sub-tasks) run within that root's tree. A root-list policy
decides whether a later root is eligible on a host. The separate
[Subtask Continuation](tasks.md#subtask-continuation) setting decides whether
children run after their parent within one tree. A root is **ordinary** unless
it is explicitly designated for [recovery](#recovery-eligibility).

## Build and Run a List

Add roots in execution order. Each list invocation runs those roots for the
selected hosts. The examples below assume a Genja runtime and
task types or classes already defined by the caller. A complete example
appears in the [recovery walkthrough](#recovery-walkthrough).

=== ":fontawesome-brands-rust: Rust"

    Create `Tasks`, add each root, and set the required maximum subtask
    depth in `TaskListRunOptions`. This bounds recursion within each root's
    subtask tree. Use `0` for roots without subtasks; a child at depth `1`
    exceeds that limit and receives a failed host result.

    ```rust
    use std::sync::Arc;
    use genja::genja_core::task::Tasks;
    use genja::{TaskListRunOptions, TaskRunOptions};

    let mut tasks = Tasks::new();
    tasks.add_task(CheckConnection { healthy: Arc::clone(&healthy) });
    tasks.add_task(DeployConfig);

    let options = TaskListRunOptions::new(TaskRunOptions::new(0));
    let run = genja.run_tasks_with_options(tasks, options)?;
    let results = run.task_results();
    println!("cleanup: {:?}", run.cleanup());
    ```

    Use `run_tasks_with_options_async(tasks, options).await` from an async
    caller. The shorter `run_tasks(tasks, max_depth)` call remains supported
    and uses the same default list controls.

=== ":fontawesome-brands-python: Python"

    Create `genja.Tasks`, add each decorated task class, and supply
    `TaskListRunOptions` to the list invocation. Its nested
    `TaskRunOptions.max_depth` bounds recursion within each root's subtask
    tree. Use `0` for roots without subtasks; a child at depth `1` exceeds
    that limit and receives a failed host result.

    ```python
    import asyncio
    import genja

    tasks = genja.Tasks()
    tasks.add_task(CheckConnection)
    tasks.add_task(DeployConfig)

    options = genja.TaskListRunOptions(
        task_options=genja.TaskRunOptions(max_depth=0),
    )
    run = asyncio.run(runtime.run_tasks_async(tasks, run_options=options))
    results = run.task_results
    print(run.cleanup)
    ```

    Use `await runtime.run_tasks_async(tasks, run_options=options)` from an
    async caller. Passing `TaskRunOptions` directly remains supported and
    uses the same default list controls.

## Ordered Results

The returned `RunResults.task_results` collection contains one `TaskResults` entry per root in the same order
as the list, including roots skipped on blocked hosts. Each entry contains
results for every selected host. A failed or skipped result is recorded in
the returned data; it does not remove that root's position. One cleanup report
belongs to the entire list, including an empty list, and is observed after the last
executed root or an execution error. See [Inspect Results](tasks.md#inspect-results)
for result access when the invocation raises a run error.

=== ":fontawesome-brands-rust: Rust"

    `results[0]` belongs to the first root and `results[1]` to the second.
    Inspect a host in either root's result tree:

    ```rust
    let first_host = results[0].host_result("router1").unwrap();
    let second_host = results[1].host_result("router1").unwrap();
    println!("first failed: {}", first_host.is_failed());
    println!("second skipped: {}", second_host.is_skipped());
    ```

=== ":fontawesome-brands-python: Python"

    `results[0]` belongs to the first root and `results[1]` to the second.
    Inspect per-root host lists:

    ```python
    print(results[0].failed_hosts)
    print(results[1].skipped_hosts)
    ```

For one root's result tree, see [Inspect Results](tasks.md#inspect-results)
and [Result Formats](tasks.md#result-formats).

## Per-Host Defaults

After each root finishes, Genja checks its finalized result tree for each
host, including descendants and processor changes. A failure anywhere in
that tree blocks later **ordinary** roots on that host for this list
invocation. A deadline expiry also blocks later ordinary roots by default.
A skipped ordinary root does not itself create a failure block. Other hosts
continue normally. Blocked roots receive a structured skipped result, so
the ordered result list remains complete.

Both list controls default to skipping later ordinary roots on the affected
host:

| Control | Default | Effect |
| --- | --- | --- |
| `failure_control` | Skip remaining for host | A finalized failure in a root or descendant blocks later ordinary roots. |
| `timeout_control` | Skip remaining for host | A deadline expiry in a root or descendant blocks later ordinary roots. |

A timeout is also a failed result, so either control can block a host.
The controls are independent. They do not change parent-to-subtask
continuation. An ordinary failure block ends after this list invocation;
it does not mark the host unavailable on the Genja runtime.

=== ":fontawesome-brands-rust: Rust"

    The defaults are `TaskListFailureControl::SkipRemainingForHost` and
    `TaskListTimeoutControl::SkipRemainingForHost`. The
    `TaskListRunOptions` example above uses both defaults without setting
    either control explicitly.

=== ":fontawesome-brands-python: Python"

    The defaults are `genja.TaskListFailureControl.SKIP_REMAINING_FOR_HOST`
    and `genja.TaskListTimeoutControl.SKIP_REMAINING_FOR_HOST`. The
    `genja.TaskListRunOptions` example above uses both defaults without
    setting either control explicitly.

## Recovery Eligibility

A recovery root is explicitly designated when building the list. It runs on
healthy hosts as well as hosts blocked by an earlier failure, so its task
should handle hosts that need no repair. After a deadline expiry, it may run
only when timeout cleanup is confirmed. Unconfirmed timeout cleanup prevents
recovery work, regardless of list-control settings.

With the default list controls, later roots are eligible as follows:

| Host state after an earlier root | Later ordinary root | Recovery root |
| --- | --- | --- |
| Healthy | Runs | Runs |
| Blocked by a failure | Skipped | Runs |
| Blocked by a timeout with confirmed cleanup | Skipped | Runs |
| Timeout cleanup unconfirmed | Skipped | Skipped |

Recovery is ordinary task logic: Genja does not repair the host itself. A
recovery root uses the same passed, failed, or skipped outcomes as any other
root. A blocked host becomes eligible for later ordinary roots only when the
recovery root and every descendant pass (including `PassedWithWarnings`).
If any result in the recovery tree fails or is skipped, the host stays
blocked. A passing recovery clears both failure and timeout blocks.

=== ":fontawesome-brands-rust: Rust"

    Mark a recovery root with `Tasks::add_recovery_task(...)`. If you
    already have a `TaskDefinition`, use
    `TaskDefinition::with_recovery_root()` before adding it to the list.

=== ":fontawesome-brands-python: Python"

    Mark a recovery root with `Tasks.add_recovery_task(...)`, passing a
    decorated task class.

## Recovery Walkthrough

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
    use genja::{Genja, TaskListRunOptions, TaskRunOptions, genja_task};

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

        let options = TaskListRunOptions::new(TaskRunOptions::new(0));
        let results = genja.run_tasks_with_options(tasks, options)?.into_task_results();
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
    options = genja.TaskListRunOptions(
        task_options=genja.TaskRunOptions(max_depth=0),
    )
    results = (asyncio.run(runtime.run_tasks_async(tasks, run_options=options))).task_results
    assert results[0].failed_hosts == ["router1"]
    assert results[1].passed_hosts == ["router1"]
    assert results[2].passed_hosts == ["router1"]
    # If repair_succeeds were False, results[2].skipped_hosts would include router1.
    ```

## Multiple Recovery Roots

You may add more than one recovery root. If the first recovery tree fails or
skips on a blocked host, that host stays blocked, but a later recovery root
may still run. If the later tree passes in full, ordinary roots after it
become eligible again. Each recovery root has its own ordered result entry.
Unconfirmed timeout cleanup still prevents recovery work.

=== ":fontawesome-brands-rust: Rust"

    Add each recovery task with `add_recovery_task(...)` in the order you want
    to try it. Here `PrimaryRepair` and `FallbackRepair` are task types you
    define for your workflow:

    ```rust
    let mut tasks = Tasks::new();
    tasks.add_task(CheckConnection { healthy: Arc::clone(&healthy) });
    tasks.add_recovery_task(PrimaryRepair);
    tasks.add_recovery_task(FallbackRepair);
    tasks.add_task(DeployConfig);

    let options = TaskListRunOptions::new(TaskRunOptions::new(0));
    let results = genja.run_tasks_with_options(tasks, options)?.into_task_results();
    // results[1] and results[2] belong to the two recovery roots.
    ```

=== ":fontawesome-brands-python: Python"

    Add each decorated recovery class with `add_recovery_task(...)` in the
    order you want to try it. Here `PrimaryRepair` and `FallbackRepair` are
    task classes you define for your workflow:

    ```python
    import asyncio
    import genja

    tasks = genja.Tasks()
    tasks.add_task(CheckConnection)
    tasks.add_recovery_task(PrimaryRepair)
    tasks.add_recovery_task(FallbackRepair)
    tasks.add_task(DeployConfig)

    options = genja.TaskListRunOptions(
        task_options=genja.TaskRunOptions(max_depth=0),
    )
    results = (asyncio.run(runtime.run_tasks_async(tasks, run_options=options))).task_results
    # results[1] and results[2] belong to the two recovery roots.
    ```

## Allow Later Roots to Continue

To run later ordinary roots after failures or deadlines, set **both** list
controls to Continue. Setting only timeout control to Continue is insufficient
for a timeout, because a timeout also produces a failed result. Unconfirmed
timeout cleanup still prevents further work on that host. With neither control
blocking the host, a recovery marker has no scheduling effect.

=== ":fontawesome-brands-rust: Rust"

    Set both controls on `TaskListRunOptions` for this list invocation:

    ```rust
    use genja::{
        TaskListFailureControl, TaskListRunOptions, TaskListTimeoutControl,
        TaskRunOptions,
    };

    let options = TaskListRunOptions::new(TaskRunOptions::new(0))
        .with_failure_control(TaskListFailureControl::Continue)
        .with_timeout_control(TaskListTimeoutControl::Continue);
    let results = genja.run_tasks_with_options(tasks, options)?.into_task_results();
    ```

=== ":fontawesome-brands-python: Python"

    Set both controls on `genja.TaskListRunOptions` for this list invocation:

    ```python
    import asyncio
    import genja

    options = genja.TaskListRunOptions(
        failure_control=genja.TaskListFailureControl.CONTINUE,
        timeout_control=genja.TaskListTimeoutControl.CONTINUE,
    )
    results = (asyncio.run(runtime.run_tasks_async(tasks, run_options=options))).task_results
    ```

## Runner Compatibility

With either default blocking control, Genja calls the runner's `run_task(...)`
once per root so it can update host eligibility between roots. A custom
runner's `run_tasks(...)` override is used only when both controls are
explicitly Continue. See [Task List Execution](plugins/runners.md#task-list-execution)
for runner implementation guidance.
