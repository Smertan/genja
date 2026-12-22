# Settings

Settings describe how a Genja runtime should be built: inventory source,
runner, SSH config validation, logging preferences, and core runtime behavior.
The same JSON or YAML settings files are used from Rust and Python.

Example files:

- `examples/config.example.yaml`
- `examples/config.example.json`

## Load Settings

### From A Settings File

Supported settings file extensions are `.json`, `.yaml`, and `.yml`.
Settings files are strict: unknown top-level sections and unknown fields inside
typed settings sections fail loading instead of being ignored. Correct
misspelled keys or remove unused keys when settings loading reports an
unknown field. Plugin-specific free-form values remain supported in explicit
option maps such as `runner.options` and `inventory.transform_function_options`.

For example, this YAML contains a misspelled runner key:

```yaml
runner:
  worker_counts: 10
```

The same mistake in JSON also fails:

```json
{
  "runner": {
    "worker_counts": 10
  }
}
```

Both Rust and Python show the same settings diagnostic for the section, unknown
field, expected fields, and a close-match suggestion:

```text
unknown settings field
  section: `runner`
  field: `worker_counts`
  expected fields: `plugin`, `options`, `worker_count`, `max_task_depth`, `max_connection_attempts`, `connection_timeout`, `cleanup_timeout`, `task_timeout`, `task_retry`
  suggestion: did you mean `worker_count`?
```

The complete Rust error starts with `failed to deserialize settings from
<path>:`. Python raises a `ValueError` that also starts with `failed to load
settings from <path>:` before the Rust error text.

Change the key to `worker_count`, remove unused keys, or move plugin-specific
values into a supported free-form object such as `runner.options`.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::Settings;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_file("settings.yaml")?;

        println!("Runner plugin: {}", settings.runner().plugin());
        println!("Log level: {}", settings.logging().level());

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja as genja_lib

    settings = genja_lib.Settings.from_file("settings.yaml")

    print(f"Runner plugin: {settings.runner.plugin}")
    print(f"Log level: {settings.logging.level}")
    ```

### From Programmatic Settings

Code can also construct settings directly. Omitted fields keep the same defaults
used by file-loaded settings. Construction itself does not perform filesystem
validation, but runtime creation validates supplied settings before building the
runtime.

Use the language's `from_settings` constructor when the runtime should load
inventory from `settings.inventory`:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::genja_core::Settings;
    use genja::genja_core::settings::{InventoryConfig, OptionsConfig, RunnerConfig};

    let settings = Settings::builder()
        .inventory(
            InventoryConfig::builder()
                .options(
                    OptionsConfig::builder()
                        .hosts_file("./inventory/hosts.yaml")
                        .build(),
                )
                .build(),
        )
        .runner(RunnerConfig::builder().plugin("serial").build())
        .build();

    let runtime = Genja::from_settings(settings)?;
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja

    settings = genja.Settings(
        inventory=genja.InventoryConfig(
            options=genja.OptionsConfig(
                hosts_file="./inventory/hosts.yaml",
            ),
        ),
        runner=genja.RunnerConfig(plugin="serial"),
    )

    runtime = genja.Genja.from_settings(settings)
    ```

Use async runtime construction when the selected inventory plugin is async.
Async construction is strict: the selected plugin must be async-capable; use
the sync constructors for sync-only inventory plugins such as
`FileInventoryPlugin`.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::genja_core::Settings;
    use genja::genja_core::settings::InventoryConfig;

    async fn build_runtime() -> Result<Genja, Box<dyn std::error::Error>> {
        // Assumes `api_inventory` is available through runtime plugin discovery.
        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("api_inventory").build())
            .build();

        let runtime = Genja::from_settings_async(settings).await?;
        Ok(runtime)
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja

    class ApiInventoryPlugin(genja.InventoryPluginBase):
        name = "api_inventory"

        async def load(self, settings, plugins):
            return {
                "router1": {
                    "hostname": "10.0.0.1",
                    "platform": "ios",
                },
            }

    plugins = genja.PluginManager()
    plugins.register_plugin(ApiInventoryPlugin())

    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="api_inventory"),
    )

    runtime = await genja.Genja.from_settings_async(settings, plugin_manager=plugins)

    # Or load settings from a file with the same strict async inventory contract.
    runtime = await genja.Genja.from_settings_file_async(
        "settings.yaml",
        plugin_manager=plugins,
    )
    ```

### With Explicit Inventory

When an inventory is supplied explicitly, runtime construction uses it instead
of loading from `settings.inventory`:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::genja_core::inventory::{Hosts, Inventory};

    let inventory = Inventory::builder().hosts(Hosts::new()).build();
    let runtime = Genja::from_inventory(inventory);
    ```

    `from_inventory(...)` starts with default settings. Configure the runtime
    separately if you need other settings.

=== ":fontawesome-brands-python: Python"

    ```python
    import genja

    hosts = {"router1": {"hostname": "10.0.0.1", "platform": "ios"}}

    settings = genja.Settings(
        runner=genja.RunnerConfig(
            plugin="serial",
            task_retry=genja.RunnerTaskRetryConfig(
                allow=True,
                max_attempts=3,
                delay_ms=250,
            ),
        ),
    )

    runtime = genja.Genja.from_hosts(hosts, settings=settings)
    ```

    `from_hosts(...)` and `from_inventory(...)` accept explicit settings.

### Validation Only

To validate programmatic settings explicitly before runtime construction:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    settings.validate()?;
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    settings.validate()
    ```

## Complete Example

```yaml
core:
  # Parsed and exposed, but task failures are currently recorded in results
  # regardless of this value.
  raise_on_error: false
  # Total observation interval for explicit manager-wide shutdown, in seconds.
  shutdown_timeout: 30
  # Managed idle expiry after final usage release; disabled by default.
  connection_idle_timeout: null
  max_idle_connections: null
  reuse_connections_across_runs: false

inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./inventory/hosts.yaml
    groups_file: ./inventory/groups.yaml
    defaults_file: ./inventory/defaults.yaml
  transform_function: normalize_inventory
  transform_function_options:
    hostname_suffix: ".lab"

ssh:
  config_file: /home/user/.ssh/config

runner:
  plugin: threaded
  options: {}
  worker_count: 10
  max_task_depth: 10
  max_connection_attempts: 3
  task_timeout: null # optional seconds per task and host
  task_retry:
    allow: false
    max_attempts: 1
    delay_ms: 0

logging:
  enabled: true
  level: info
  log_file: ./genja.log
  to_console: false
  file_size: 10485760
  max_file_count: 10
```

## Precedence

Configuration is loaded in this order:

1. Config file values.
2. Environment variables used by default functions.
3. Hard-coded defaults.

Environment variables are fallback defaults for missing values. They do not
override explicit values in a settings file.

Boolean settings accept real booleans and loose string values such as
`true`, `false`, `1`, `0`, `yes`, `no`, `on`, and `off`.

## Top-Level Sections

These top-level sections are supported:

| Section | Type | Default when omitted |
| --- | --- | --- |
| `core` | object | Core defaults listed below |
| `inventory` | object | Inventory defaults listed below |
| `ssh` | object | SSH defaults listed below |
| `runner` | object | Runner defaults listed below |
| `logging` | object | Logging defaults listed below |

Top-level sections are optional. Nested fields have the defaults listed below,
including when only part of a section is configured. Unknown top-level sections
are rejected.

## Core

```yaml
core:
  raise_on_error: false
  shutdown_timeout: 30
  connection_idle_timeout: null
  max_idle_connections: null
  reuse_connections_across_runs: false
```

| Field | Type | Default | Env fallback |
| --- | --- | --- | --- |
| `raise_on_error` | bool | `false` | `GENJA_CORE_RAISE_ON_ERROR` |
| `shutdown_timeout` | positive seconds | `30` | — |
| `connection_idle_timeout` | positive seconds or null | `null` | — |
| `max_idle_connections` | nonnegative integer or null | `null` | — |
| `reuse_connections_across_runs` | bool | `false` | — |

`raise_on_error` is currently parsed and exposed through settings, including its
environment fallback, but task execution does not branch on this value. Task
entrypoint errors are recorded as failed host results, so inspect host results
even when a task-running call succeeds. Outer runtime errors such as invalid
plugins, processor hook errors, runner errors, and config loading errors still
surface regardless of this field.

### Shutdown Configuration

`core.shutdown_timeout` bounds explicit manager-wide shutdown: draining admitted
task work, connection setup, and observing connection closure share one total
interval. It defaults to 30 seconds and accepts positive finite seconds, including
fractions. Zero, negative values, and `null` in a settings file are invalid.
This setting is separate from `runner.cleanup_timeout`, which controls ordinary
run finalization and task-host cleanup observation.

A per-call override takes precedence over the configured value. The first shutdown
request fixes the manager's deadline; subsequent requests cannot extend it or
refresh the frozen report. See [Bounded Manager Shutdown](connection.md#bounded-manager-shutdown)
for pending-work definitions and report examples.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::settings::CoreConfig;
    use std::time::Duration;

    let core = CoreConfig::builder()
        .shutdown_timeout(Duration::from_secs(180))
        .build();
    ```

    `Genja::shutdown()` and `shutdown_async()` use these core settings.
    `shutdown_with_timeout(duration)` and `shutdown_with_timeout_async(duration)`
    provide explicit overrides. Synchronous methods return an error inside an
    active Tokio runtime; use the asynchronous methods there.

=== ":fontawesome-brands-python: Python"

    ```python
    from genja import CoreConfig, Genja, Settings

    runtime = Genja.from_hosts({}, settings=Settings(core=CoreConfig(shutdown_timeout=180)))
    report = runtime.shutdown(timeout=60)
    ```

    `runtime.shutdown()` and `await runtime.shutdown_async()` use the configured
    timeout. `timeout=60` overrides it for the first request. `timeout=None` uses
    the configured value; it does not request an unlimited wait.
    `CoreConfig(shutdown_timeout=None)` uses the 30-second built-in default.

    Synchronous and asynchronous runtime contexts also use this setting on exit.
    See [Runtime Context Managers](connection.md#runtime-context-managers) for
    cleanup errors, exception diagnostics, and cancellation behavior.

### Connection Retention Configuration

`core.connection_idle_timeout` sets how long a managed connection can remain idle
before expiry. The interval starts when the final task lease and admitted
operation end, including work that outlives its task and operations waiting for
connection access. Tasks can share a connection,
but only one operation can access it at a time; others wait their turn. Both waiting
and running operations keep the connection active and prevent idle expiry.
Long tasks retain their connection even while they send no commands. Acquisition
clears the idle timestamp. Expiry runs during unrelated host work and uses the
shared retirement path; failed or unconfirmed
closure prevents reuse. Null disables time-based expiry. Maintenance starts when
either an idle timeout or an idle count limit is configured; with both null,
no maintenance service starts.

At the end of each high-level invocation, Genja releases that run's ownership and
closes eligible connections by default. A task-list invocation shares connections
across all its roots before this cleanup. Null disables idle expiry between tasks;
it does not disable end-of-run cleanup. Connections owned by another active run
stay available to that run.

See [Managed Connection Lifecycle](connection.md#managed-connection-lifecycle)
for the sequence from acquisition and lease protection through idle expiry and closure.

`connection_idle_timeout` accepts positive finite seconds, including fractions,
or null to request disabled idle expiry. Zero is invalid and differs from null.
Values that round to zero at nanosecond precision or exceed the runtime clock's
range are rejected. Booleans and numeric strings are rejected.

`max_idle_connections` accepts a nonnegative integer or null. Null requests no
count limit; zero requests no idle retention. Fractional values, including `1.0`,
booleans, numeric strings, and counts exceeding the platform's unsigned pointer
size are rejected. This limit applies per shared connection manager, independently
of runner worker count and `connection_idle_timeout`. It also works when time-based
expiry is disabled. Active leases, operations, and opening connections do not
count toward it.

When the idle count exceeds `core.max_idle_connections`, maintenance selects the
oldest idle connections and rechecks their generation, idle period, and usage
before requesting closure. Retiring connections stop counting immediately;
backend closure can finish later. With zero, final usage release makes a connection
eligible for closure without an idle waiting interval. This is asynchronous and
does not interrupt active work or limit total simultaneous connections.

For example, a limit of 100 with 120 idle connections selects the 20 oldest idle
instances for retirement. Reacquisition removes a connection from idle capacity,
and its next idle period starts at the end of that new usage. Expired instances
are selected before capacity eviction. A busy oldest connection defers capacity
selection until its lifecycle work releases access; younger idle connections
are retained while that selection waits.

`reuse_connections_across_runs` accepts a boolean and defaults to false. Enabling
it requires a positive `connection_idle_timeout`. When enabled, finalization retains
eligible unused sessions for later invocations on the same supported runtime;
idle expiry and capacity limits still apply. Omitted fields use the defaults
shown above. Switching runners and filtering hosts preserve these settings.

Configured constructors bind one retention policy to the shared manager; other
construction paths bind it before execution. Different settings on a shared
inventory, or changing retention settings after binding, fail rather than
altering another runtime's policy. Omitted settings also participate in this check.
This policy covers the three retention fields independently of runner selection.

=== ":fontawesome-brands-rust: Rust"

    Managed connection access uses a Tokio mutex. Calling `handle.lock().await`
    waits for exclusive access and returns a guard. Dropping the guard releases
    access for the next operation. A task lease protects execution lifetime
    separately from that exclusive access.

    ```rust
    use genja::genja_core::settings::CoreConfig;
    use std::time::Duration;

    let defaults = CoreConfig::default();
    assert_eq!(defaults.connection_idle_timeout(), None);
    assert_eq!(defaults.max_idle_connections(), None);

    let core = CoreConfig::builder()
        .connection_idle_timeout(Duration::from_secs(120))
        .max_idle_connections(None)
        .reuse_connections_across_runs(true)
        .build();
    ```

    The timeout getter returns `Option<Duration>` and the count getter returns
    `Option<usize>`. Builder setters accept a value, `Some(value)`, or `None`.
    Invalid timeout values panic at the setter; requesting cross-run reuse
    without a positive timeout panics at `build()`.

    With idle expiry or an idle count limit enabled, reuse requires the same Tokio runtime that opened
    the connection. Keep one persistent runtime for repeated async invocations.
    Synchronous invocations create temporary runtimes; a later invocation cannot
    reuse their still-cached idle-managed sessions and returns an error until they
    have been successfully retired. The maintenance service survives the temporary
    runtime, but completion of runtime-dependent backend work is not guaranteed
    after that runtime shuts down.

=== ":fontawesome-brands-python: Python"

    Genja manages exclusive access automatically when a task calls
    `execute_command()` or awaits `execute_command_async()`. Operations take
    turns, similar to using an `asyncio.Lock`; task and plugin authors do not
    acquire Genja's connection lock themselves. Waiting for access keeps the
    connection active, so the idle interval starts only after all usage ends.

    ```python
    from genja.settings import CoreConfig

    defaults = CoreConfig()
    assert defaults.connection_idle_timeout is None
    assert defaults.max_idle_connections is None

    core = CoreConfig(
        connection_idle_timeout=120.0,
        max_idle_connections=None,
        reuse_connections_across_runs=True,
    )
    print(core.connection_idle_timeout)  # 120.0 seconds
    ```

    The read-only properties return `float | None`, `int | None`, and `bool`.
    Use `None` for disabled expiry or an unlimited count. Invalid timeout/count
    values and cross-field combinations raise `ValueError`; an invalid boolean
    argument raises `TypeError`.

    Keep any event loop required by the connection plugin running until cleanup
    completes. Idle maintenance does not keep a Python event loop alive or transfer
    loop-bound objects to another loop. An async close that cannot complete reports
    failed or unconfirmed cleanup. Cross-run reuse requires a persistent supported
    runtime and does not transfer connections between unrelated event loops.

## Inventory

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
    groups_file: ./groups.yaml
    defaults_file: ./defaults.yaml
  transform_function: normalize_inventory
  transform_function_options:
    hostname_suffix: ".lab"
```

| Field | Type | Default | Env fallback |
| --- | --- | --- | --- |
| `plugin` | string | `FileInventoryPlugin` | `GENJA_INVENTORY_PLUGIN` |
| `options` | object | `{}` | none |
| `transform_function` | string or null | `null` | none |
| `transform_function_options` | object or null | `null` | none |

### Inventory Options

The built-in `FileInventoryPlugin` reads these options:

| Field | Type | Default |
| --- | --- | --- |
| `hosts_file` | string or null | `null` |
| `groups_file` | string or null | `null` |
| `defaults_file` | string or null | `null` |

Inventory files must be JSON (`.json`) or YAML (`.yaml`, `.yml`).
Unknown fields inside `inventory.options` are rejected. Put arbitrary
transform-specific values under `inventory.transform_function_options`.

Hosts and groups files are maps keyed by name:

```yaml
router1:
  hostname: 10.0.0.1
  port: 22
  username: admin
  groups:
    - core
  data:
    role: edge
```

Defaults files contain one object:

```yaml
username: admin
platform: linux
data:
  retries: 3
```

Hosts and groups support:

- `hostname` (string or null)
- `port` (number or null)
- `username` (string or null)
- `password` (string or null)
- `platform` (string or null)
- `groups` (list of strings or null)
- `data` (object or null)
- `connection_options` (map of string to object or null)

Defaults support the same fields except `groups`.

See [Inventory](inventory.md) for file examples, group inheritance, filtering,
and connection option precedence.

## SSH

```yaml
ssh:
  config_file: /home/user/.ssh/config
```

| Field | Type | Default | Env fallback |
| --- | --- | --- | --- |
| `config_file` | string or null | `null` | none |

When `config_file` is set, loading settings from a file checks that the SSH
config exists, can be opened, and parses as strict OpenSSH-style config. If the
field is omitted or `null`, SSH config validation is skipped.

=== ":fontawesome-brands-rust: Rust"

    Call `settings.validate()` to check programmatic settings before building
    the runtime.

=== ":fontawesome-brands-python: Python"

    Call `settings.validate()` for programmatic settings or
    `settings.ssh.validate()` for the SSH section only. Python runtime creation
    also validates supplied settings.

## Runner

```yaml
runner:
  plugin: threaded
  options: {}
  worker_count: 10
  max_task_depth: 10
  max_connection_attempts: 3
  task_timeout: null # optional seconds per task and host
  task_retry:
    allow: false
    max_attempts: 1
    delay_ms: 0
```

| Field | Type | Default | Env fallback |
| --- | --- | --- | --- |
| `plugin` | string | `threaded` | `GENJA_RUNNER_PLUGIN` |
| `options` | object | `{}` | none |
| `worker_count` | number or null | `null` | none |
| `max_task_depth` | number | `10` | none |
| `max_connection_attempts` | positive integer | `3` | none |
| `connection_timeout` | positive finite seconds or null | `null` | none |
| `cleanup_timeout` | positive finite seconds or null | `5` when omitted or null | none |
| `task_timeout` | positive seconds or null | `null` | none |
| `task_retry.allow` | boolean | `false` | none |
| `task_retry.max_attempts` | number | `1` | none |
| `task_retry.delay_ms` | number | `0` | none |
| `task_retry.policy` | `no_retry`, `fixed`, or `exponential` | `fixed` when omitted | none |
| `task_retry.factor` | number at least `2` | `2` for exponential | none |
| `task_retry.max_delay_ms` | number from `1` to `86400000` | `86400000` for exponential | none |

Common `plugin` values are `threaded` and `serial`.

`runner.options` is a free-form object for runner plugin-specific settings.
Unknown fields inside typed runner settings are rejected. The old
`runner.retry` key is rejected; rename it to `runner.task_retry`.

`worker_count` is used by runners that support fixed concurrency. The built-in
`threaded` runner uses it as the maximum number of in-flight host executions.
The built-in `serial` runner ignores it.

`max_task_depth` is the default nested sub-task depth used when the runtime API
does not receive an explicit depth. Rust task execution APIs currently require
an explicit depth argument. Python task execution APIs can omit `max_depth` to
use this setting.

`max_connection_attempts` must be at least one and represents a total initial
opening-attempt limit, including the first. Managed initial connections retry
explicit transient failures after confirmed cleanup, using fresh instances.
Permanent and unclassified failures stop immediately. Live cache reuse consumes
no opening attempts. Connection retries do not consume task attempts, use task
retry delays, or rerun failed task application.

`connection_timeout` is accepted in settings files and the Rust `RunnerConfig`
builder/getter and bounds each managed opening attempt. It starts after acquiring
shared connection access, before factory creation and authentication; lock waits
and live cache reuse do not consume this timeout. Omission adds no per-attempt
deadline. Values must be positive, finite seconds representable by the runtime
clock; fractional values are accepted. Python supports
`RunnerConfig(connection_timeout=0.5)` and the read-only `connection_timeout`
property, which returns seconds or `None`. Omission or `None` adds no per-attempt
deadline. Switching runners preserves this setting.

The overall async task deadline still includes shared-access waits and wins when
it expires first or ties. Connection timeouts also apply to blocking task bodies.
After interruption, Genja observes opening completion and closure within one
cumulative cleanup budget per task-host, shared with later task
cleanup. Unconfirmed completion stops retries and keeps the host unavailable.
Session-verification replacement retains its
own attempt settings and waits; `connection_timeout` does not apply to it.

`cleanup_timeout` controls total cleanup observation for one task on one host.
It defaults to five seconds and accepts positive finite seconds, including
fractions, in Rust, Python, and file settings. Zero and unlimited waits are not
supported. Each task/subtask gets a fresh budget; connection retry cleanup and
later cleanup within that task share it.

Change this setting cautiously to match backend latency. Increase it when
opening or closure needs longer to finish; decrease it when a shorter observation
wait is appropriate. Shorter waits may report completion as unconfirmed more
often, leaving the host unavailable. A longer wait still **does not guarantee
clean connection termination**, stopped remote work, or rollback. Genja returns
as soon as observed cleanup finishes and retains ownership protections otherwise.

```yaml
runner:
  cleanup_timeout: 10  # Observation budget, not a termination guarantee.
```

In Rust, use `RunnerConfig::builder().cleanup_timeout(Duration::from_secs(10))`.
In Python, use `RunnerConfig(cleanup_timeout=10.0)`; its `cleanup_timeout` property
reports the effective value. Switching runners preserves this setting. Timeout
results report the configured budget as `cleanup_grace_seconds` and actual
cumulative observation time as `cleanup_elapsed_seconds`.

`task_timeout` sets the runner default for one task on one host. A task's
declared timeout takes precedence, followed by the invocation value and then
the runner value. When all three are omitted, no timeout is configured. A child
task can declare its own value; it does not inherit a timeout declared only by
its parent. Deadline enforcement uses one monotonic budget for connection
setup, checks, attempts, retry waits, and verification for each task on each
host. A retry does not reset that budget. Expiry produces a non-retryable host
timeout with structured `configured_limit_seconds`, `elapsed_seconds`, `phase`,
and `attempt` details.
An expiry before the first task attempt reports zero attempts. Blocking work
is observed to finish locally before another task step is started; the timeout
result does not claim that remote work was terminated.
In an ordered task list, a timeout skips later ordinary roots on that host by
default. A recovery root can run after cleanup is confirmed and restore the
host if it passes. See [list failure and timeout controls](runners.md#list-failure-and-timeout-controls)
for the explicit continuation option.

Timeout values may include fractions of a second, such as `task_timeout: 0.5`.

### Task timeout entry points

Select a language to see its entry points. The precedence is the same for
each task on each host.

=== ":fontawesome-brands-rust: Rust"

    ```mermaid
    flowchart TD
        TASK["#[genja_task(task_timeout = ...)]"] --> HAS_TASK{"Task timeout set?"}
        HAS_TASK -- Yes --> USE_TASK["Use task timeout"]
        HAS_TASK -- No --> OPTIONS["TaskRunOptions::new(...).with_task_timeout(...)"]
        OPTIONS --> HAS_OPTIONS{"Invocation timeout set?"}
        HAS_OPTIONS -- Yes --> USE_OPTIONS["Use invocation timeout"]
        HAS_OPTIONS -- No --> RUNNER["RunnerConfig::builder().task_timeout(...)<br/>or settings.yaml runner.task_timeout"]
        RUNNER --> HAS_RUNNER{"Runner timeout set?"}
        HAS_RUNNER -- Yes --> USE_RUNNER["Use runner timeout"]
        HAS_RUNNER -- No --> NO_DEADLINE["No deadline"]
        USE_TASK --> DEADLINE["New deadline for this task and host"]
        USE_OPTIONS --> DEADLINE
        USE_RUNNER --> DEADLINE
        DEADLINE --> LIFECYCLE["Connection → checks → attempts → retry waits → verification"]
    ```

    Pass `TaskRunOptions` to `run_task_with_options(...)` or
    `run_tasks_with_options(...)`. The simpler methods that accept `max_depth`
    create options without a timeout, leaving the runner value available as a
    fallback. Runner and invocation APIs take a `Duration`; for example,
    `Duration::from_secs_f64(0.5)` sets half a second. The task attribute takes
    a number of seconds, such as `#[genja_task(task_timeout = 0.5)]`.

=== ":fontawesome-brands-python: Python"

    ```mermaid
    flowchart TD
        TASK["@task(task_timeout=...)"] --> HAS_TASK{"Task timeout set?"}
        HAS_TASK -- Yes --> USE_TASK["Use task timeout"]
        HAS_TASK -- No --> OPTIONS["TaskRunOptions(task_timeout=...)"]
        OPTIONS --> HAS_OPTIONS{"Invocation timeout set?"}
        HAS_OPTIONS -- Yes --> USE_OPTIONS["Use invocation timeout"]
        HAS_OPTIONS -- No --> RUNNER["RunnerConfig(task_timeout=...)<br/>or settings.yaml runner.task_timeout"]
        RUNNER --> HAS_RUNNER{"Runner timeout set?"}
        HAS_RUNNER -- Yes --> USE_RUNNER["Use runner timeout"]
        HAS_RUNNER -- No --> NO_DEADLINE["No deadline"]
        USE_TASK --> DEADLINE["New deadline for this task and host"]
        USE_OPTIONS --> DEADLINE
        USE_RUNNER --> DEADLINE
        DEADLINE --> LIFECYCLE["Connection → checks → attempts → retry waits → verification"]
    ```

    Pass `TaskRunOptions` as `run_options=` to `run_task(...)`,
    `run_task_async(...)`, or their task-list equivalents. Timeout arguments
    take seconds, including fractions such as `@task(task_timeout=0.5)` or
    `RunnerConfig(task_timeout=0.5)`.

`task_retry.allow` controls whether retries are allowed by default for task
execution. `task_retry.max_attempts` controls the default total attempt count for a
task, including the first attempt. `task_retry.delay_ms` is the base delay in
milliseconds. With no policy selected, the fixed-delay behavior is unchanged.
`no_retry` stops after one attempt; `exponential` multiplies the base delay by
`factor` after each retry, capped at `max_delay_ms` for each wait. A task can
select its own policy and override the common fields independently. Selecting
a policy never enables retries or overrides a non-retryable failure.

For the full root and subtask selection order, see
[Runner retry precedence](runners.md#task-retry-precedence).

For example, these runner defaults allow six attempts with waits of 1, 3, 9,
27, and 60 seconds when each earlier attempt fails retryably:

```yaml
runner:
  task_retry:
    allow: true
    max_attempts: 6
    delay_ms: 1000
    policy: exponential
    factor: 3
    max_delay_ms: 60000
```

The equivalent programmatic runner defaults are:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::settings::RunnerConfig;
    use genja::genja_core::task::{TaskRetryConfig, TaskRetryPolicyKind};

    let runner = RunnerConfig::builder()
        .task_retry(
            TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(6)
                .delay_ms(1000)
                .policy(TaskRetryPolicyKind::Exponential)
                .factor(3)
                .max_delay_ms(60000)
                .build(),
        )
        .build();
    ```

    `TaskRetryConfig` is also used for task metadata; placing it in
    `RunnerConfig::builder().task_retry(...)` sets runner defaults.

=== ":fontawesome-brands-python: Python"

    ```python
    import genja

    runner = genja.RunnerConfig(
        task_retry=genja.RunnerTaskRetryConfig(
            allow=True,
            max_attempts=6,
            delay_ms=1000,
            policy=genja.TaskRetryPolicyKind.EXPONENTIAL,
            factor=3,
            max_delay_ms=60000,
        )
    )
    ```

    `RunnerTaskRetryConfig` sets runner defaults in Python.

<!-- genja-version-check: allow-next 0.5.x reason="Historical source version for the retry API migration." -->

### Migrating task retry names from v0.5.x

<!-- genja-version-check: allow-next 0.6.0 reason="Intentional comparison with the planned retry API release." -->

The task retry names change in v0.6.0. Replace the old names directly; there
are no compatibility aliases.

In YAML and JSON settings, rename `runner.retry` to `runner.task_retry`.

=== ":fontawesome-brands-rust: Rust"

    <!-- genja-version-check: allow-next 0.5.x reason="Historical names compared with the v0.6.0 API described above." -->

    | v0.5.x | Replacement |
    | --- | --- |
    | `RetryConfig` | `TaskRetryConfig` |
    | `RetryConfigBuilder` | `TaskRetryConfigBuilder` |
    | `RunnerConfig::retry()` | `RunnerConfig::task_retry()` |
    | `RunnerConfigBuilder::retry(...)` | `RunnerConfigBuilder::task_retry(...)` |

    The task macro `retry(...)` and `TaskSpec.overrides.retry` keep their
    task-scoped names.

=== ":fontawesome-brands-python: Python"

    <!-- genja-version-check: allow-next 0.5.x reason="Historical names compared with the v0.6.0 API described above." -->

    | v0.5.x | Replacement |
    | --- | --- |
    | Task `RetryConfig` | `TaskRetryConfig` |
    | `RunnerRetryConfig` | `RunnerTaskRetryConfig` |
    | `RunnerConfig(retry=...)` | `RunnerConfig(task_retry=...)` |
    | `RunnerConfig.retry` | `RunnerConfig.task_retry` |

    The task decorator `retry=TaskRetryConfig(...)` keeps its task-scoped name.

Task descriptor and execution-result field names also stay the same.

See [Runners](runners.md) for execution behavior and ordering details.

## Logging

```yaml
logging:
  enabled: true
  level: info
  log_file: ./genja.log
  to_console: false
  file_size: 10485760
  max_file_count: 10
```

| Field | Type | Default | Env fallback |
| --- | --- | --- | --- |
| `enabled` | bool | `true` | none |
| `level` | string | `info` | `GENJA_LOGGING_LEVEL` |
| `log_file` | string | current directory `genja.log` | `GENJA_LOGGING_LOG_FILE` |
| `to_console` | bool | `false` | `GENJA_LOGGING_TO_CONSOLE` |
| `file_size` | number | `10485760` | none |
| `max_file_count` | number | `10` | none |

Genja parses the `logging` section but does not install output handlers,
formats, colors, or log rotation automatically.

=== ":fontawesome-brands-rust: Rust"

    The application owns global logger setup. Initialize it before running
    tasks if you need to capture Genja records.

=== ":fontawesome-brands-python: Python"

    Rust-side Genja records flow through Python's standard `logging` system.
    Configure Python handlers and levels before running tasks. Configure
    logging before loading settings if you also need warnings from settings
    loading.

A typical application startup flow is:

1. Load settings from a file or construct them programmatically.
2. Read the `logging` section.
3. Initialize the application's logger.
4. Build and run `Genja`.

Because logging settings are available only after settings load, records
emitted during loading may precede logger initialization. Genja keeps normal
default fallbacks silent for this reason. Invalid config file values fail
settings loading. Invalid environment variable values may fall back to defaults
and emit a warning only if logging has already been initialized.

## Environment Variables

| Variable | Used by | Default when unset |
| --- | --- | --- |
| `GENJA_CORE_RAISE_ON_ERROR` | `core.raise_on_error` | `false` |
| `GENJA_INVENTORY_PLUGIN` | `inventory.plugin` | `FileInventoryPlugin` |
| `GENJA_RUNNER_PLUGIN` | `runner.plugin` | `threaded` |
| `GENJA_LOGGING_LEVEL` | `logging.level` | `info` |
| `GENJA_LOGGING_LOG_FILE` | `logging.log_file` | current directory `genja.log` |
| `GENJA_LOGGING_TO_CONSOLE` | `logging.to_console` | `false` |

## Troubleshooting

See [Logging And Troubleshooting](logging-troubleshooting.md) for logger setup,
settings load failures, inventory file issues, plugin load failures, runner
errors, and empty host selections.

## References

The source of truth for defaults and deserialization behavior is:

- `genja-core/src/settings.rs`
- `genja-core/src/settings/`
