# Connections

Connection plugins create and manage per-host sessions for tasks that declare a
`connection_plugin_name`. They are selected by task metadata, and each host may
provide plugin-specific connection overrides through `connection_options`.

## Select A Connection Plugin

Tasks choose a connection plugin by name.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_task;

    struct BackupConfig;

    #[genja_task(name = "backup_config", connection_plugin_name = "ssh")]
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


    @task(name="backup_config", connection_plugin_name="ssh")
    class BackupConfig:
        def start(self, task, host, context):
            return TaskSuccessResult(summary=f"backed up {host.hostname}")
    ```

The named plugin must already be registered, and the host inventory must
resolve the connection parameters that plugin needs.

Tasks that change management access can also request post-change session
verification. Genja then replaces the declared task connection after a passed,
changed result and confirms that a new authenticated session can be established.
See [Session Verification](tasks.md#session-verification) for the task metadata,
execution conditions, and failure behavior.

## Opening Errors

Connection authors classify opening failures from backend error information.
Transient failures can be retried within the configured attempt limit after safe
cleanup. Permanent and unclassified failures stop setup. Do not infer eligibility
from diagnostic text or include credentials in messages. Classification alone
does not establish safe termination, cleanup, or stopped remote work.

| Classification | Retry behavior |
| --- | --- |
| Transient | Eligible within attempt/deadline limits after confirmed cleanup. |
| Permanent | Stop setup. |
| Unclassified | Stop setup. |

=== ":fontawesome-brands-rust: Rust"

    `Connection::open` and `PluginConnection::open` return
    `Result<(), ConnectionOpenError>`. The manager and task resolver preserve
    the classification. Use `ConnectionOpenError::from(message)` or convert a
    `String` with `.into()` when eligibility is unknown.

    ```rust
    use genja_core::inventory::{ConnectionFailureKind, ConnectionOpenError};

    let error = ConnectionOpenError::new(
        ConnectionFailureKind::Transient,
        "Connection service temporarily unavailable",
    );
    ```

    `ConnectionFailureKind` provides `Transient`, `Permanent`, and `Unclassified`.

    | Opening error | Handling |
    | --- | --- |
    | `ConnectionOpenError` | Preserve its explicit classification. |
    | String converted with `ConnectionOpenError::from(message)` or `.into()` | Classify as `Unclassified`. |
    | Custom error type | Explicitly convert it to `ConnectionOpenError`; returning it directly does not compile. |

=== ":fontawesome-brands-python: Python"

    Import `ConnectionFailureKind` and `ConnectionOpenError` from
    `genja.connection`. Synchronous `open()` returns `None` on success;
    async `open()` resolves to `None`. Both raise exceptions on failure.

    | Opening error | Handling |
    | --- | --- |
    | `ConnectionOpenError` with `TRANSIENT` or `PERMANENT` | Preserve its explicit classification. |
    | `ConnectionOpenError` with no `kind` argument, or with `UNCLASSIFIED` | Classify as unclassified. |
    | Other exception, such as `RuntimeError` or a custom exception | Classify as unclassified, regardless of a `kind` attribute. |
    | Invalid `ConnectionOpenError(kind="transient")` argument | Raise `TypeError`; if it escapes `open()`, classify it as unclassified. |

    This example maps backend exceptions inside a connection instance's method;
    adapt the mappings to the errors your backend establishes:

    ```python
    from genja.connection import ConnectionFailureKind, ConnectionOpenError

    def open(self, params):
        try:
            self.client.connect(params.hostname)
        except ConnectionRefusedError as exc:
            raise ConnectionOpenError(
                "Connection service temporarily unavailable",
                kind=ConnectionFailureKind.TRANSIENT,
            ) from exc
        except PermissionError as exc:
            raise ConnectionOpenError(
                "Connection access rejected",
                kind=ConnectionFailureKind.PERMANENT,
            ) from exc
    ```

    Classification is preserved when an exception is raised while awaiting
    an async opening method:

    ```python
    async def open(self, params):
        try:
            await self.client.connect(params.hostname)
        except ConnectionRefusedError as exc:
            raise ConnectionOpenError(
                "Connection service temporarily unavailable",
                kind=ConnectionFailureKind.TRANSIENT,
            ) from exc
    ```

    `ConnectionOpenError("message")` defaults to
    `ConnectionFailureKind.UNCLASSIFIED`. When constructing this exception,
    pass an enum member such as `kind=ConnectionFailureKind.TRANSIENT`.
    Passing a string such as `kind="transient"` raises `TypeError`.
    The exception's read-only `kind` property returns the enum member.

    If `open()` raises another exception type, such as `RuntimeError`, Genja
    records an unclassified opening failure. Adding a `kind` attribute to an
    unrelated exception does not classify it. Diagnostics preserve the plugin name,
    opening hook, traceback, and chained causes; only the raised opening
    exception determines classification.

Managed initial connection setup retries explicit transient failures within
`max_connection_attempts` and enforces `connection_timeout` when configured.
Each failed instance is closed before another attempt; timeout cleanup has a
bounded observation budget. Opening must return only when its local opening
work is complete, and `close()` must finish the relevant local cleanup. Genja
does not infer completion of detached backend work from an async signature.
Backend-specific cancellation and remote state are not guaranteed by this limit.

`runner.cleanup_timeout` configures cumulative cleanup observation per task-host,
defaulting to five seconds. Adjust cautiously: slow cleanup may need a longer
wait, while a shorter wait may suit reliably quick cleanup. Changing this wait
does not guarantee clean connection termination. Budget expiry without
confirmation retains ownership protections and blocks further host work.
See [Settings](settings.md) for configuration and validation.

Initial setup diagnostics appear under each host's `execution_metadata.connection`,
including successful opening and live cache reuse. Cache reuse counts as zero
opening attempts; recovered setup retains its last failure. Task execution
attempts and session-verification replacements have independent counts. Optional
timeout and cleanup sections distinguish observation from guaranteed termination.
See [Result Formats](tasks.md#result-formats) for the schema and omission rules.

## Closing Errors

A successful close confirms local cleanup under the connection plugin's contract.
It does not guarantee that remote work stopped. A failed close during initial
setup prevents another opening attempt; managed retirement keeps the affected
generation unavailable. The opening failure remains the primary error when its
cleanup also fails.
The returned key identifies the closed instance; it cannot select another cached
connection for removal.

=== ":fontawesome-brands-rust: Rust"

    `Connection::close` and `PluginConnection::close` return
    `Result<ConnectionKey, ConnectionCloseError>`. Return `Ok(key)` after successful
    local cleanup or an error with a diagnostic that excludes credentials.
    `ConnectionOpenError::cleanup_error()` exposes a close failure observed during
    setup or retirement without replacing the primary setup error.
    `cleanup_close()` exposes the full close snapshot, including pending work and
    managed generation identity. Fresh-session setup preserves this error through
    `GenjaError::ConnectionSetup`.

    `ManagedConnectionPool::request_close` returns a read-only
    `ConnectionCloseHandle`. Use `snapshot()` to inspect progress or observe
    `wait()` within the remaining cleanup budget. Cloned handles share completion;
    dropping a waiter does not stop the owned worker. Confirm local cleanup with
    `ConnectionCloseMetadata::local_termination_confirmed()`, which also checks
    whether another operation holds the key's lifecycle gate.

    Custom `TaskConnectionResolver` close methods return the same handle type.
    Create a `ConnectionCloseOperation`, return its `handle()`, and move the
    operation into an owned worker. Call `request()` when closure is requested,
    then `complete(result)` after the backend returns. Use `unconfirmed(...)`
    when completion cannot be established. Dropping an unfinished operation marks
    cleanup unconfirmed. Observers cannot publish completion themselves.

    Raw manager helpers also return a `Result`: `close_connection` and
    `close_all_connections` return `Result<(), ConnectionCloseError>`, while
    `close_connection_if_current` returns `Result<bool, ConnectionCloseError>`.
    `Ok(false)` means the expected instance is absent or has been replaced.
    Raw helpers remove selected entries even if closure fails, so their caller
    remains responsible for those unmanaged sessions. `close_all_connections`
    attempts every selected entry and aggregates failures.

=== ":fontawesome-brands-python: Python"

    A plugin's `close()` must return a `genja.connection.ConnectionKey` instance.
    It can also return an awaitable resolving to a `ConnectionKey` instance.
    Keep the key supplied to the plugin's `create(key)` method on the connection
    instance and return it after successful local cleanup. Raise an exception
    when the backend cannot close the connection.

    Let backend exceptions propagate, or wrap them with `raise ... from exc` to
    add context and preserve the cause. Any exception type is supported; this
    example uses Python's built-in `ConnectionError`. Return the key only after
    cleanup succeeds. Returning an exception object is an invalid close result.

    ```python
    from genja.connection import ConnectionKey

    # Method on a connection instance that stores self.key and self.session.
    def close(self) -> ConnectionKey:
        try:
            self.session.disconnect()
        except Exception as exc:
            raise ConnectionError("Failed to close connection") from exc
        return self.key
    ```

    For an async backend, use `async def close(self) -> ConnectionKey`, await its
    close operation, and return `self.key` after that operation succeeds.
    Synchronous and awaited exceptions become close errors with the plugin name,
    hook name, traceback, and chained causes. Dictionaries, `None`, and other
    return types fail cleanup even if they contain valid key fields.

## Inventory Connection Options

Hosts, groups, and defaults may define `connection_options`. Genja merges these
values while resolving the connection requested by the task.

```yaml
router1:
  hostname: 10.0.0.1
  platform: ios
  username: admin
  connection_options:
    ssh:
      port: 22
      extras:
        device_type: cisco_ios
    netconf:
      port: 830

core:
  connection_options:
    ssh:
      username: automation

defaults:
  connection_options:
    ssh:
      extras:
        timeout: 30
```

The resolved connection payload contains:

- `hostname`
- `port`
- `username`
- `password`
- `platform`
- `extras`

## Connection Plugins

=== ":fontawesome-brands-rust: Rust"

    Rust connection plugins implement `PluginConnection`. There is one interface;
    there is no separate synchronous connection-plugin trait.

    | Method | Execution | Implementation |
    | --- | --- | --- |
    | `create(...)` | Synchronous | Required |
    | `open(...)` | Async | Required |
    | `execute_command(...)` | Async | Default provided; override to support commands |
    | `close(...)` | Synchronous | Required |
    | `is_alive()` | Synchronous | Required |
    | `group()` | Synchronous | Default provided |

    The async methods may perform network I/O. An implementation can use a
    blocking backend, but an `async fn` signature alone does not make blocking
    backend calls nonblocking.

    Task invocation is a separate choice: `run_task(...)` and `run_tasks(...)`
    provide synchronous calling APIs and create a Tokio runtime internally. They
    use the same connection-plugin interface as the async invocation APIs.

    ```rust
    use genja::async_trait;
    use genja::genja_core::inventory::{ConnectionKey, ResolvedConnectionParams};
    use genja::genja_plugin_manager::plugin_types::{Plugin, PluginConnection, Plugins};
    use genja::genja_plugin_manager::PluginManager;

    // Factory: Creates connection instances
    #[derive(Debug)]
    struct SshPlugin;

    impl Plugin for SshPlugin {
        fn name(&self) -> String {
            "ssh".to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for SshPlugin {
        // Factory only needs create() - other methods can panic or return defaults
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            Box::new(SshConnection::new(key.clone()))
        }

        async fn open(&mut self, _params: &ResolvedConnectionParams) -> Result<(), genja_core::inventory::ConnectionOpenError> {
            panic!("open() should not be called on factory")
        }

        fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
            panic!("close() should not be called on factory")
        }

        fn is_alive(&self) -> bool {
            false // Factory itself is not a connection
        }
    }

    // Instance: Manages a specific host connection
    #[derive(Debug)]
    struct SshConnection {
        key: ConnectionKey,
        alive: bool,
    }

    impl SshConnection {
        fn new(key: ConnectionKey) -> Self {
            Self {
                key,
                alive: false,
            }
        }
    }

    impl Plugin for SshConnection {
        fn name(&self) -> String {
            "ssh".to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for SshConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            // Instance shouldn't create new instances
            panic!("create() should not be called on connection instance")
        }

        async fn open(&mut self, params: &ResolvedConnectionParams) -> Result<(), genja_core::inventory::ConnectionOpenError> {
            // Actual SSH connection logic would go here
            self.alive = true;
            Ok(())
        }

        async fn execute_command(&mut self, command: &str) -> Result<String, String> {
            if !self.alive {
                return Err("Connection not open".to_string());
            }
            Ok(format!("ran {command}"))
        }

        fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
            self.alive = false;
            Ok(self.key.clone())
        }

        fn is_alive(&self) -> bool {
            self.alive
        }
    }

    // Register only the factory
    let mut plugins = PluginManager::new();
    plugins.register_plugin(Plugins::Connection(Box::new(SshPlugin)));
    ```

    `create(...)` returns a per-host connection instance. The registered plugin acts
    as the factory; the returned `SshConnection` instance handles `open`, command
    execution, liveness checks, and `close`.

=== ":fontawesome-brands-python: Python"

    Python connection plugins extend `ConnectionPluginBase` and return a
    `ConnectionBase` instance from `create(...)`.

    ```python
    import genja as genja_lib
    from genja.connection import (
        ConnectionBase,
        ConnectionKey,
        ConnectionPluginBase,
        ResolvedConnectionParams,
    )


    class SshConnection(ConnectionBase):
        def __init__(self, key: ConnectionKey):
            self.key = key
            self.alive = False

        def open(self, params: ResolvedConnectionParams) -> None:
            self.alive = True

        def execute_command(self, command: str) -> str:
            return f"ran {command}"

        def close(self) -> ConnectionKey:
            self.alive = False
            return self.key

        def is_alive(self) -> bool:
            return self.alive


    class SshPlugin(ConnectionPluginBase):
        name = "ssh"

        def create(self, key: ConnectionKey) -> SshConnection:
            return SshConnection(key)


    plugins = genja_lib.PluginManager()
    plugins.register_plugin(SshPlugin())
    ```

    ### Async Variant

    Python connection factories and instance methods may be synchronous or
    asynchronous. Async implementations use the same base classes:

    ```python
    from genja.connection import (
        ConnectionBase,
        ConnectionKey,
        ConnectionPluginBase,
        ResolvedConnectionParams,
    )


    class AsyncSshConnection(ConnectionBase):
        def __init__(self, key: ConnectionKey):
            self.key = key
            self.alive = False

        async def open(self, params: ResolvedConnectionParams) -> None:
            self.alive = True

        async def execute_command(self, command: str) -> str:
            return f"ran {command}"

        async def close(self) -> ConnectionKey:
            self.alive = False
            return self.key

        async def is_alive(self) -> bool:
            return self.alive


    class AsyncSshPlugin(ConnectionPluginBase):
        name = "ssh"

        async def create(self, key: ConnectionKey) -> AsyncSshConnection:
            return AsyncSshConnection(key)
    ```

## Managed Connection Lifecycle

The managed pool caches live connections by host and connection plugin. A lease
gives one task execution on one host permission to use a connection and keeps it
active. The idle timeout measures unused time; it does not interrupt an active task.

1. **Acquire a connection.** Genja coordinates opening and replacement for each
   host/plugin pair. It reuses a healthy connection when the resolved parameters
   match. Otherwise, it retires the old instance and opens a new one after local
   closure is confirmed. Each replacement has a distinct generation identity.
2. **Protect active work.** The task holds its lease through checks, attempts,
   retry waits, and verification. Each operation also tracks its own usage,
   including time waiting for exclusive connection access. Work already admitted
   stays protected until it finishes, even if the task's access has expired.
3. **Record idle time.** When the final lease and admitted operation end, Genja
   records when the connection became idle. An invocation's ownership of a cached
   connection does not by itself keep that connection active. Reacquisition clears
   the idle timestamp; the next idle period receives a new idle epoch, identifying
   that separate period on the same generation.
4. **Select idle connections for cleanup.** When `core.connection_idle_timeout`
   elapses, or the idle count exceeds `core.max_idle_connections`, maintenance
   selects eligible idle instances. Capacity selection starts with the oldest
   idle periods and works with time-based expiry disabled. Maintenance
   rechecks the generation, idle period, and usage before marking the connection
   unavailable and requesting backend closure. Successful closure removes the
   instance, allowing a later acquisition to open a fresh generation. Failed or
   unconfirmed closure keeps it unavailable and prevents replacement.

Maintenance runs independently of task execution, so one host's idle connection
can expire while unrelated hosts are working. Connections with active leases or
operations are protected from idle expiry and capacity eviction, including long
tasks that send no commands. Opening and retiring connections do not consume idle
capacity. Retirement removes the instance from idle capacity before backend close
finishes; a failed close still prevents reuse of that generation.

### Current Limitations

- Idle expiry is disabled by default: `core.connection_idle_timeout: null`.
- Idle capacity is unlimited by default: `core.max_idle_connections: null`.
  Zero requests retirement after final usage release. This limit is per shared
  manager and does not depend on runner worker count or cap active connections.
- Close observations distinguish pending, closed, failed, and unconfirmed cleanup.
  Successful local closure does not prove that remote work stopped. Background
  closure does not modify task results already returned; a later acquisition
  reports failed or unconfirmed idle cleanup.
- High-level invocations close eligible managed connections at the end of the run.
  `core.reuse_connections_across_runs: true` retains eligible unused sessions and
  requires a positive idle timeout. Another active run's ownership also protects
  a shared session from end-of-run cleanup.

See [Connection Retention Configuration](settings.md#connection-retention-configuration)
for settings, shared-policy checks, and Rust/Python runtime-lifetime restrictions.
See [Closing Errors](#closing-errors) for close observations and
[Result Formats](tasks.md#result-formats) for diagnostics captured in task results.

## End Of Run Cleanup

A single-task call or an entire ordered task list owns one run. Finalization
releases its ownership after execution, including failed host outcomes and
execution errors. It requests all eligible closes, then observes them for one
total `runner.cleanup_timeout` interval. Existing task-timeout cleanup receives
no fresh observation budget. Backend closure continues independently when that
interval ends; pending work does not become safe merely because time elapsed.

The returned `RunResults` contains the ordered task trees and one `cleanup`
report. Each report entry identifies a host, plugin, optional generation, final
disposition, and available close evidence. Dispositions are `closed`, `failed`,
`unconfirmed`, `deferred`, `shared`, or `retained`. The last two describe intentional
sharing or retention. Reports are snapshots; later completion does not rewrite
them. Successful local closure does not prove that remote work stopped.

Use `cleanup_summary()` for instance counts and elapsed observation seconds, or
`cleanup_details()` for each instance's evidence. The runtime emits one INFO
summary for the observed invocation, correlated by the report's run ID; see
[Run Cleanup Logs](logging-troubleshooting.md#run-cleanup-logs).

An execution error or unsuccessful required cleanup exposes the same results
through a run error. Individual host outcomes retain their execution meaning.
See [Inspect Results](tasks.md#inspect-results) for access in each API.

Dropping a running invocation requests cleanup without waiting. Connections with
admitted work stay unavailable to new work while closure waits for that usage to
end. Process termination cannot guarantee cleanup. Use explicit manager-wide
shutdown to observe pending work; applications own process signal handling.

### Low-Level Admission Control

Admission state belongs to the shared managed pool. Stopping admission through
one runtime view also affects other views of that manager. New invocations are
rejected even if their tasks require no connection or their task list is empty.
Independent managers have independent admission state.
The stop also prevents queued task-host executions and later attempts from
starting at their shared admission boundaries.

=== ":fontawesome-brands-rust: Rust"

    `ManagedConnectionPool::stop_admission()` requests a one-way admission stop.
    It returns `true` for the first request and `false` for repeated requests.
    `is_shutting_down()` reports whether that stop was requested.

    ```rust
    let pool = genja.inventory()?.managed_connections();
    let first_request = pool.stop_admission();
    assert!(pool.is_shutting_down());
    assert!(!pool.stop_admission());
    ```

    This low-level step does not drain work, stop idle maintenance, or close
    existing sessions. Already admitted task-host leases remain usable. A new
    managed lease is refused, including when an opening or replacement finishes
    after the stop. Late fresh sessions follow owned retirement rather than
    becoming available to the caller.

    Low-level callers can use `pool.begin_run()` to register a scope before
    execution, including work without a connection. High-level invocation methods
    perform this registration and return `GenjaError::ConnectionSetup` when
    manager admission is closed. Finalizing a run does not reopen admission.

=== ":fontawesome-brands-python: Python"

    High-level invocations use the same Rust manager admission checks. The Python
    runtime does not expose a separate low-level admission-control method.

### Bounded Manager Shutdown

A manager-wide shutdown request stops admission and idle maintenance, retires
retained connections, and observes cleanup within one total interval. Active
leases remain usable while their work drains. Closing waits for the final lease
and admitted operation; active work is not forcibly terminated. Other runtime
views of the same manager share the shutdown state.

The runtime methods use `core.shutdown_timeout`, which defaults to 30 seconds.
A per-call override takes precedence. The first request, including a low-level
pool request, fixes one deadline for the shared manager; repeated calls do not
extend it or repeat closure. This setting is independent of `runner.cleanup_timeout`.
See [Shutdown Configuration](settings.md#shutdown-configuration).

Shutdown returns its report even when work remains pending or closure fails.
Invalid arguments or failure to initialize shutdown produce an API error.
The manager emits one INFO shutdown summary with the report's identifier,
connection counts, pending-work counts, and elapsed observation time. Repeated
observers do not duplicate it. See [Shutdown Logs](logging-troubleshooting.md#shutdown-logs).
Reports are immutable observations: completion after the boundary does not
rewrite an earlier report. Cancelling an observer leaves already-started
manager-owned cleanup running. Shutdown is irreversible; create an independent
runtime for new work after shutdown.

The shutdown interval covers waiting for pending tasks, connection setup, and
connection closure together. It is one total observation budget, not a separate
wait per task, host, or cleanup stage. Shutdown returns earlier when all tracked
work and required cleanup finish. If the interval expires while a task is still
running, that task appears in `pending_tasks` and the report is unsuccessful.

For example, if shutdown starts 30 seconds into a two-minute task and observes
for five seconds, the still-running task remains pending when the report returns.
The observation deadline does not forcibly terminate the task.

Queued hosts, subtasks, and later roots receive skipped results with reason
`manager_shutdown`. Retry waits wake without starting another attempt, preserving
the last failure. Fresh-session verification stops before another replacement
attempt. Task work is tracked even when it has no connection, including blocking
bodies or Python coroutine work that outlives a cancelled caller.

Applications own interrupt detection and escalation. The example
`run_application` helpers below are code to copy or adapt, not built-in Genja
wrappers. They attempt shutdown after completion, execution errors, or a first
interrupt. A stop does not forcibly terminate admitted task bodies or prove that
remote commands stopped. SIGKILL, process abort, fatal crashes, power loss, and
immediate process exit cannot guarantee cleanup. Destructors are a best-effort
fallback; device-side session timeouts are a separate operational safeguard.

=== ":fontawesome-brands-rust: Rust"

    `genja.shutdown()?` and `genja.shutdown_async().await?` use the configured
    timeout. Use `shutdown_with_timeout(duration)` or
    `shutdown_with_timeout_async(duration).await` for an override. The return type
    is `ConnectionShutdownReport`; check `is_successful()` for confirmed local
    cleanup and empty pending-work lists. Use async methods inside Tokio.

    **Application-owned `run_application` helper**

    A helper can wait for completion or Ctrl-C, then observe shutdown outside
    either branch. It stores execution errors until after the cleanup attempt.
    This Ctrl-C-only version shows the core flow:

    ```rust
    use genja::{ConnectionShutdownReport, Genja, RunResults};
    use genja::genja_core::task::Task;
    use std::error::Error;

    async fn run_application<T: Task + 'static>(
        genja: &Genja,
        task: T,
        max_depth: usize,
    ) -> Result<(Option<RunResults>, ConnectionShutdownReport), Box<dyn Error>> {
        let task_runtime = genja.clone();
        let mut invocation = tokio::spawn(async move {
            task_runtime.run_task_async(task, max_depth).await
        });
        let (completed, signal_result) = tokio::select! {
            result = &mut invocation => (Some(result), Ok(())),
            signal = tokio::signal::ctrl_c() => {
                if signal.is_ok() {
                    println!("Ctrl-C received. Shutting down...");
                }
                (None, signal)
            },
        };

        // Both branches reach shutdown, including execution errors.
        let observed = genja.shutdown_async().await;
        if let Ok(report) = &observed {
            println!("shutdown report: {}", serde_json::to_string(report)?);
        }
        let run = match completed {
            Some(result) => Some(result??),
            None => None,
        };
        signal_result?;
        Ok((run, observed?))
    }
    ```

    Call it from your application with its runtime and task:

    ```rust
    let (run, shutdown) = run_application(&genja, YourTask, 0).await?;
    if let Some(run) = run {
        println!("passed hosts: {}", run.task_results()[0].passed_hosts().len());
    }
    println!("local shutdown complete: {}", shutdown.is_successful());
    ```

    `run_application` belongs to the application; it is not a Genja method.
    The [runnable Rust example](../genja/examples/shutdown_observation.rs) includes
    a local task, startup configuration, signal registration before invocation,
    Unix SIGTERM support, and a further-interrupt policy. Run it with:

    ```bash
    cargo run -p genja --example shutdown_observation
    ```

    The application enables Tokio's `signal` feature. Its first interrupt starts
    bounded shutdown; admitted work continues naturally. A further interrupt
    during observation chooses immediate process exit and makes no cleanup claim.
    The standalone example uses a non-waiting Tokio teardown after observation
    so unfinished blocking workers cannot turn the chosen bound into an unbounded
    runtime join. Runtime teardown can still abandon unfinished async work.

    The runnable example uses a five-second shutdown interval and a two-minute
    local task. Interrupting early therefore demonstrates an incomplete report
    without a long wait. Configure a longer interval to observe that task finish.
    The five-second value is an example setting, not Genja's built-in default.

    On Unix, the runnable example listens for SIGINT and SIGTERM. Tokio retains
    its process-wide signal machinery after a listener is dropped; application
    code must own any further-interrupt policy. On Windows it listens for console
    Ctrl-C; Windows service-stop events require the application's service framework.
    Genja itself installs no handlers.

    Aborting an invocation waiter is a separate application decision. Actual
    blocking work and admitted commands can outlive it, so explicitly await
    shutdown afterward and inspect pending work rather than assuming abort closed
    its connection. Do not abort the application helper and expect it to await
    cleanup automatically; keep a separate runtime owner to request shutdown.

    Low-level callers can use
    `genja.inventory()?.managed_connections().request_shutdown(timeout)?` to get
    an independently owned observer. This pool API requires an explicit duration
    and does not read settings. Its `snapshot()` returns `None` until observation
    finishes, then the same report
    as `wait()`. A second `request_shutdown(...)` joins the first operation;
    it does not extend its deadline or repeat backend closes. Dropping a waiter
    leaves owned cleanup running. Request creation can return `ConnectionOpenError`
    if the cleanup executor cannot be prepared; unsuccessful cleanup is represented
    by `report.is_successful() == false` and its detailed evidence.

=== ":fontawesome-brands-python: Python"

    `runtime.shutdown()` blocks while observing cleanup and releases the GIL.
    `await runtime.shutdown_async()` observes it without blocking the asyncio
    loop. Both accept a positive seconds override, such as `timeout=180`;
    `None` uses the configured timeout. The synchronous method raises `ValueError`
    inside a running asyncio loop; use the async method there.

    Both methods return a dictionary with `shutdown_id`, `entries`,
    `pending_tasks`, `pending_openings`, and `elapsed_seconds`. Local shutdown
    succeeds when both pending lists are empty and every entry has disposition
    `closed`. An empty manager has no entries and can complete successfully.

    **Standalone application: `run_application()` (Python 3.10+)**

    The [runnable Python example](../genja/examples/python/shutdown_observation.py)
    defines both helpers as application code. Copy that file into your
    application as `shutdown_observation.py`, or adapt its helper to your existing
    entry point. Importing it does not install handlers. It keeps this control
    flow inside the helper:

    ```python
    # Excerpt inside the application helper; the full file owns loop/handler setup.
    primary = None
    try:
        run = loop.run_until_complete(invocation)
    except KeyboardInterrupt as interrupted:
        primary = interrupted
        print("Interrupt received. Shutting down...")
        raise
    except BaseException as failed:
        primary = failed
        raise
    finally:
        report = _observe_shutdown(loop, runtime, invocation, primary)
    ```

    `_observe_shutdown`, included in the same example file, awaits
    `runtime.shutdown_async()` on that same loop, prints its structured report,
    and attaches diagnostics to the original exception. It does not replace a
    `RunError`, `KeyboardInterrupt`, or `CancelledError` with a cleanup failure.
    The helper restores its previous signal handlers and closes its loop using
    an `ExitStack`, including when a further interrupt abandons cleanup.

    The calling application uses the helper rather than repeating that flow:

    ```python
    from genja import CoreConfig, Genja, Settings
    from genja.task import Host
    from shutdown_observation import SlowTask, run_application

    runtime = Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        settings=Settings(core=CoreConfig(shutdown_timeout=5)),
    )
    try:
        run, report = run_application(runtime, SlowTask)
    except KeyboardInterrupt as error:
        print("Shutdown:", getattr(error, "genja_shutdown_report", None))
    else:
        print(run.task_results[0].host_summary())
        print("Shutdown:", report)
    ```

    Call from the main thread of a standalone application. The helper rejects a
    running asyncio loop. On Unix it handles Ctrl-C and translates SIGTERM to
    the same shutdown flow; on Windows this is a console Ctrl-C example, not a
    service-stop handler. Windows termination through process APIs need not
    deliver a Python signal. Native code can also delay Python signal dispatch.
    The helper schedules `KeyboardInterrupt` at a loop callback boundary, rather
    than raising it in the middle of task or plugin execution.

    The first interrupt leaves the invocation active while the helper resumes
    its loop to observe shutdown. The five-second interval starts at that request,
    not at task startup. The example's two-minute task therefore stays pending
    when interrupted early, demonstrating an incomplete report without a long
    wait. Increase the setting to allow longer work to finish; Genja's built-in
    default is still 30 seconds. At the observation boundary, the helper cancels any
    remaining invocation waiter and closes its loop; it does not join blocking
    workers indefinitely. If the report contains pending work, that exit can
    abandon it. A further interrupt during observation can abandon cleanup early.
    The original interrupt remains primary after observation, with
    `genja_shutdown_report` and `genja_cleanup_error` where attachment is permitted.

    **Existing async application: `run_application_async()`**

    This variant uses the caller's event loop and context-manager cleanup:

    ```python
    async def run_application_async(runtime, task_class):
        async with runtime:
            run = await runtime.run_task_async(task_class)
        report = await runtime.shutdown_async()
        return run, report
    ```

    Context exit observes shutdown before the helper returns. The final
    `shutdown_async()` call reads that operation's frozen report: it does not
    repeat backend closure, reset the deadline, or emit another INFO summary.
    The helper never creates or closes an event loop and installs no handlers.
    The application or framework owns interruption and process-exit policy.

    For multiple invocations on one runtime, place `run_1` and `run_2` inside a
    single outer `async with runtime` and handle errors around that scope.
    Both application helpers shut down the shared manager after one invocation,
    so calling a helper separately for each run rejects the second invocation.
    If the first call raises, later calls are skipped unless that error is
    handled inside the context.

    Both helpers return `(run, shutdown_report)` on success. The async helper
    follows context-manager error rules: incomplete cleanup on normal exit
    raises `CleanupError` with `shutdown_report`. The standalone helper returns
    incomplete reports for the application to inspect. An original `RunError`
    or cancellation stays primary, with context cleanup diagnostics attached.

    Using the same example module, an existing async application can define:

    ```python
    from genja import CleanupError, CoreConfig, Genja, RunError, Settings
    from genja.task import Host
    from shutdown_observation import SlowTask, run_application_async

    async def application_workflow():
        runtime = Genja.from_hosts(
            {"router1": Host(hostname="192.0.2.1")},
            settings=Settings(core=CoreConfig(shutdown_timeout=5)),
        )
        try:
            run, report = await run_application_async(runtime, SlowTask)
        except CleanupError as error:
            print("Context cleanup incomplete:", error.shutdown_report)
        except RunError as error:
            print("Run cleanup:", error.run_results.cleanup_summary())
            print("Shutdown:", getattr(error, "genja_shutdown_report", None))
        else:
            print(run.task_results[0].host_summary())
            print("Shutdown:", report)
    ```

    The surrounding application awaits `application_workflow()` on its existing
    loop. Context exit protects cleanup observation from task cancellation,
    including repeated cancellation requests. The async helper does not capture
    Ctrl-C or SIGTERM itself; the framework can cancel its owning task as part
    of its own shutdown flow. Use the configured `core.shutdown_timeout` for
    the observation interval; these examples use five seconds.
    Python 3.10 can reconstruct `CancelledError` at a task boundary; see
    [Runtime Context Managers](#runtime-context-managers) for diagnostic access.
    Genja's observation bound does not bound the surrounding framework's event
    loop teardown: for example, `asyncio.run()` can wait longer while cancelling
    coroutines that ignore cancellation. Process escalation belongs to the application.

    At interpreter exit, an internal `atexit` callback stops late backend-close
    and cancellation callbacks and Python log forwarding before Python objects
    are torn down. A close refused at that boundary does not confirm cleanup.
    This callback does not drain tasks or replace explicit shutdown, and it does
    not change reports already returned. Keep backend-required loops alive until
    explicit cleanup finishes whenever possible.

    Run the standalone example from `genja-core-python` after installing the
    current bindings:

    ```bash
    pdm run python ../genja/examples/python/shutdown_observation.py
    ```

The shutdown report has a separate shape from invocation results:

<table id="shutdown-report-fields">
  <thead>
    <tr><th scope="col">Field</th><th scope="col">Meaning</th></tr>
  </thead>
  <tbody>
    <tr>
      <td><code>shutdown_id</code></td>
      <td>Process-local identity shared by repeated requests.</td>
    </tr>
    <tr>
      <td><code>entries</code></td>
      <td>Final connection observations, using the same entry fields as invocation cleanup.</td>
    </tr>
    <tr>
      <td><code>pending_tasks</code></td>
      <td>Admitted task-host work that has not completed; each item contains <code>hostname</code> and <code>task_name</code>.</td>
    </tr>
    <tr>
      <td><code>pending_openings</code></td>
      <td>Setup operations still owning opening, acceptance, or cleanup work; each item contains <code>hostname</code> and <code>plugin_name</code>.</td>
    </tr>
    <tr>
      <td><code>elapsed_seconds</code></td>
      <td>Total shutdown observation time.</td>
    </tr>
  </tbody>
</table>

For a task still running after a five-second shutdown interval, a report can contain:

```json
{
  "shutdown_id": 42,
  "entries": [],
  "pending_tasks": [{"hostname": "router1", "task_name": "slow_task"}],
  "pending_openings": [],
  "elapsed_seconds": 5.001
}
```

The identifier and elapsed time are illustrative. `pending_tasks` covers admitted
task-host execution, including setup, checks, attempts, verification, and actual
worker or coroutine work that outlives its caller. `pending_openings` covers
connection access waits, opening/authentication, acceptance, and interrupted
opening cleanup. The same execution can appear in both lists while setup is
unfinished. Queued tasks that were never admitted are skipped and do not appear
in either list.

The report is successful only when required local cleanup is confirmed and both
pending-work lists are empty. Its entries can include failed initial openings
without a managed generation. Existing task-timeout and opening cleanup budgets
receive no fresh close-observation interval. After the deadline, deferred or
unconfirmed work remains owned, and closure follows actual usage release. Late
completion does not rewrite the report returned to earlier observers.
Empty pending lists establish that tracked admitted work has finished; they do
not establish that every scheduled task ran or passed. Connection closure is
reported separately in `entries`, and an invocation may still be finalizing its
results after task work has drained.

### Runtime Context Managers

A runtime scope can own the whole workflow, including several task invocations.
Ending that scope shuts down the shared manager. It stops further admission and
observes retained connections and admitted work within the configured shutdown
interval. Individual invocations still perform their ordinary run finalization.

=== ":fontawesome-brands-rust: Rust"

    Rust applications explicitly call `shutdown()` or await `shutdown_async()`,
    as shown above. Dropping a runtime does not observe completed cleanup.

=== ":fontawesome-brands-python: Python"

    `with runtime` and `async with runtime` return that same runtime instance.
    Exit calls shutdown using `core.shutdown_timeout`, including when the body
    raises an exception. Configure that setting before entering the context;
    call explicit shutdown inside the scope if its first request needs a
    per-call override.

    **Synchronous workflow**

    Use your application's task class in place of `ShowVersion`:

    ```python
    from genja import CleanupError, CoreConfig, Genja, Settings
    from genja.task import Host
    from my_tasks import ShowVersion

    hosts = {"router1": Host(hostname="192.0.2.1")}
    settings = Settings(core=CoreConfig(shutdown_timeout=180))

    try:
        with Genja.from_hosts(hosts, settings=settings) as runtime:
            run = runtime.run_task(ShowVersion)
            print(run.task_results[0].host_summary())
    except CleanupError as error:
        print("Context cleanup incomplete:", error.shutdown_report)
    ```

    **Asynchronous workflow**

    Using the task, hosts, and settings above, construct a new runtime for this
    independent workflow:

    ```python
    import asyncio

    async def main():
        try:
            async with Genja.from_hosts(hosts, settings=settings) as runtime:
                run = await runtime.run_task_async(ShowVersion)
                print(run.task_results[0].host_summary())
        except CleanupError as error:
            print("Context cleanup incomplete:", error.shutdown_report)

    asyncio.run(main())
    ```

    Inside a running asyncio loop, use `async with`; synchronous entry raises
    `ValueError` before entering the body. A stopped manager rejects either
    form of entry. Contexts do not reopen admission after exit.

    Put the context around the outer workflow. Exiting any context, including
    one on a filtered view or an inner nested scope, shuts down its shared
    manager. Contexts do not count nested scopes to prolong the manager's lifetime.
    Explicit shutdown followed by context exit observes the same frozen report
    without repeating backend closure or granting another interval.

    **Cleanup errors and body exceptions**

    An incomplete shutdown on normal exit raises `genja.CleanupError`, also
    available from `genja.lifecycle`. This is separate from `RunError`, which
    preserves an invocation's results. Direct `shutdown()` and `shutdown_async()`
    return incomplete reports without raising this context-cleanup error.
    Context exit uses the same INFO shutdown summary as explicit shutdown; it
    does not emit an additional completion message. The summary is available
    before exit raises a cleanup error or re-propagates a body exception.

    | Diagnostic | Meaning |
    | --- | --- |
    | `CleanupError.shutdown_report` | Frozen shutdown report; `None` if observation could not be initialized. |
    | `CleanupError.cleanup_error` | Underlying shutdown API exception, if any; backend close failures stay in the report. |
    | `body_error.genja_shutdown_report` | Shutdown report attached to the original body exception, including successful cleanup. |
    | `body_error.genja_cleanup_error` | Attached `CleanupError` for incomplete cleanup, or `None` on success. |

    If the body raises, its original exception object, cause, and execution
    results remain primary. Exit does not replace it with `CleanupError` or
    suppress it. For example:

    ```python
    try:
        with Genja.from_hosts(hosts, settings=settings) as runtime:
            raise ValueError("workflow failed")
    except ValueError as error:
        print("Original error:", error)
        print("Shutdown:", getattr(error, "genja_shutdown_report", None))
        print("Cleanup error:", getattr(error, "genja_cleanup_error", None))
    ```

    Exception attributes work on Python 3.10 as well. On Python 3.11+, incomplete
    cleanup also adds an exception note. If a custom exception rejects diagnostic
    attributes or notes, exit preserves it and logs that attachment failed.

    Async exit also attempts cleanup when the body raises `CancelledError`.
    Further cancellation requests during exit do not cancel its shutdown observer
    or restart the deadline. The original body exception stays primary; if
    cancellation first arrives during an otherwise normal exit, that cancellation
    is re-raised after bounded observation with cleanup diagnostics attached.
    Contexts do not install process-wide signal handlers. Closing the event loop
    or forcing process termination can still abandon unfinished work.

    Python 3.10 can create a new `CancelledError` when a caller retrieves a
    cancelled task's result, including through `asyncio.wait_for()`. Genja
    preserves and annotates the exception leaving the context; an outer task
    observer may receive a replacement whose `__context__` chain contains that
    original. Inspect diagnostics inside the context's coroutine, or follow the
    exception chain when observing cancellation from another task:

    ```python
    def shutdown_report_from_exception(error):
        while error is not None:
            if hasattr(error, "genja_shutdown_report"):
                return error.genja_shutdown_report
            error = error.__context__
        return None
    ```

## Runtime Context

When a task declares a connection plugin, the runtime passes a
`TaskRuntimeContext` value into its entrypoint. That context is created for the
current task execution on the current host.

A task-host execution holds a usage lease through its checks, retries, and
verification. The lease gives that execution permission to use the connection
and keeps it active. Queued hosts hold no lease.

Tasks can share a connection, but only one operation can access it at a time.
Other operations wait their turn. Both waiting and running operations keep the
connection active, preventing idle expiry until all usage ends.
Handles retained after execution lose authorization; operations already
admitted remain tracked until they finish.

Releasing a task-host lease leaves an eligible session cached for subsequent
work. Invocation finalization can retire it unless cross-run retention keeps it;
idle expiry or capacity eviction can also select it once all usage ends.

=== ":fontawesome-brands-rust: Rust"

    `TaskRuntimeContext::connection()` returns a managed handle. Handles return
    a fallible guard from `lock().await`; use
    `context.execute_command(...).await` for individual commands.

    Managed connection access uses a Tokio mutex. Calling `handle.lock().await`
    waits for exclusive access and returns a guard. Dropping the guard releases
    access for the next operation. The usage lease protects the execution's
    lifetime separately from this exclusive access.

    `Inventory::managed_connections()` provides the execution pool. Legacy
    `Inventory::connections()` helpers operate on a separate unmanaged cache
    with the same factory and aggregate counters. Raw custom resolvers remain
    responsible for references they retain outside Genja; their compatibility
    lease tracks only the task access Genja owns.

    Pool `request_close(handle)` retires a specific generation and returns a
    read-only `ConnectionCloseHandle`. Use `snapshot()` or await `wait()` to
    observe local closure. Call from a running Tokio runtime; closure waits for
    other leases and admitted operations.

    ```rust
    use genja::genja_core::inventory::Host;
    use genja::genja_core::task::{
        HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess,
    };

    async fn start(
        &self,
        _host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let output = context.execute_command("show version").await?;
        Ok(HostTaskResult::passed(TaskSuccess::new().with_result(output)))
    }
    ```

=== ":fontawesome-brands-python: Python"

    `TaskRuntimeContext.connection()` returns a managed
    `genja.task.TaskConnection` or `None`. It exposes `key`, `is_alive()`, blocking
    `execute_command(...)`, and awaitable `execute_command_async(...)`. Tasks do
    not receive the underlying plugin object or plugin-specific attributes.

    Genja manages exclusive access automatically when a task calls
    `execute_command()` or awaits `execute_command_async()`. Operations take
    turns, similar to using an `asyncio.Lock`; task and plugin authors do not
    acquire Genja's connection lock themselves.

    ```python
    from genja.task import Host, TaskInfo, TaskRuntimeContext, TaskSuccessResult


    def start(
        self,
        task: TaskInfo,
        host: Host,
        context: TaskRuntimeContext,
    ) -> TaskSuccessResult:
        connection = context.connection()
        output = None
        if connection is not None:
            output = connection.execute_command("show version")
        return TaskSuccessResult(
            summary=f"connected to {host.hostname}",
            metadata={"show_version": output},
        )
    ```
