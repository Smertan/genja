# Logging And Troubleshooting

This guide covers logging setup and the most common runtime failure modes:
settings loading, inventory files, plugin resolution, runner execution, and
empty host selections.

## Logging Model

Genja emits runtime logs through the Rust `log` facade. Rust applications must
install their own global logger. Python applications receive Rust-side Genja
records through Python's standard `logging` system, but Genja does not install
handlers, choose a format, or enable console output for the application.

The `logging` settings section is parsed and exposed for applications to use:

```yaml
logging:
  enabled: true
  level: info
  log_file: ./genja.log
  to_console: false
  file_size: 10485760
  max_file_count: 10
```

Genja does not automatically create `log_file`, install console logging, choose
log colors, or apply log rotation. Read these values and initialize the logger
that fits your application.

## Initialize Logging

For normal application startup, load settings first, then initialize logging
from `settings.logging()`.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::Settings;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_file("settings.yaml")?;

        if settings.logging().enabled() {
            env_logger::Builder::from_env(
                env_logger::Env::default()
                    .default_filter_or(settings.logging().level()),
            )
            .init();
        }

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import logging

    import genja as genja_lib

    settings = genja_lib.Settings.from_file("settings.yaml")

    if settings.logging.enabled:
        logging.basicConfig(
            level=getattr(logging, settings.logging.level.upper()),
            format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        )
    ```

    Rust-side Genja records are forwarded into Python `logging` when the
    extension module is imported. Configure handlers and levels before running
    tasks. Tests can capture those records with pytest's `caplog` fixture.

Logs emitted while settings are loading can happen before settings-backed
logging is available. When troubleshooting settings loading itself, initialize a
temporary logger before calling `Settings::from_file(...)`.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::genja_core::Settings;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or("debug"),
        )
        .init();

        let settings = Settings::from_file("settings.yaml")?;
        println!("configured log level: {}", settings.logging().level());

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import logging

    import genja as genja_lib

    logging.basicConfig(
        level=logging.DEBUG,
        format="%(levelname)s %(name)s: %(message)s",
    )
    settings = genja_lib.Settings.from_file("settings.yaml")

    print(f"configured log level: {settings.logging.level}")
    ```

## Run Cleanup Logs

After a high-level invocation observes finalization, Genja emits one INFO summary
for the whole run. An ordered task list produces one cleanup summary after its
task summaries, including when execution or cleanup fails. Empty lists and runs
without connections also emit a summary with zero counts.

```text
finished run cleanup: run_id=42 total=100 closed=98 failed=1 unconfirmed=0 deferred=1 shared=0 retained=0 elapsed_seconds=0.450000
```

`run_id` matches the structured cleanup report and distinguishes concurrent runs.
Counts describe connection instances, not hosts or tasks. `shared` means another
active run owns the connection; `retained` means explicit cross-run policy keeps
it available. Neither is a failure. Elapsed seconds describe cleanup observation,
not total task execution time, and logs round the value to six decimal places.

Failed, unconfirmed, and deferred cleanup produce WARN records with run, host,
plugin, generation, disposition, and available reason/state. Their diagnostic
labels are `backend_close_failed`, `local_cleanup_unconfirmed`, or
`active_usage_pending`. Routine shared and retained details use DEBUG. Backend
error text is available in the structured close evidence; cleanup logs use fixed
labels rather than copying that text or resolved connection parameters.

=== ":fontawesome-brands-rust: Rust"

    Invocation cleanup records use the `genja::cleanup` target. The existing
    logger must enable INFO to display summaries.

    ```rust
    let summary = run.cleanup_summary();
    println!("run={} failed={}", summary.run_id, summary.failed);
    for entry in run.cleanup_details() {
        if let Some(close) = &entry.close {
            println!("host={} state={:?}", entry.hostname, close.state);
        }
    }
    ```

    For `GenjaError::Run(error)`, inspect `error.results()` with the same methods.

=== ":fontawesome-brands-python: Python"

    Invocation cleanup records are forwarded to the `genja.cleanup` logger.
    Enable INFO through the application's Python logging configuration.
    Changes to effective Python logger levels apply to subsequent Rust records,
    including after the first invocation.

    ```python
    summary = run.cleanup_summary()
    print(summary["run_id"], summary["failed"])
    for entry in run.cleanup_details():
        close = entry.get("close")
        if close is not None:
            print(entry["hostname"], close["state"])
    ```

    For `genja.RunError`, inspect `error.run_results` with the same methods.

Low-level close operations can also emit their own WARN records. They describe
one shared close operation; the invocation warning describes that run's snapshot.
Late backend completion does not rewrite the returned summary. Dropping a pending
invocation requests closure without observing a run report or emitting this
completion summary.

## Shutdown Logs

When manager-wide shutdown finishes its bounded observation, Genja emits one
INFO summary before making the report available to callers:

```text
finished shutdown: shutdown_id=42 total=100 closed=98 failed=1 unconfirmed=0 deferred=1 pending_tasks=1 pending_openings=0 elapsed_seconds=30.001000
```

`shutdown_id` matches the structured shutdown report. Connection counts describe
instances; `pending_tasks` and `pending_openings` count the unfinished work in
the report's corresponding lists. An empty manager also emits a summary with
zero counts. Elapsed observation seconds are rounded to six decimal places in
the log; the report retains its original precision.

The manager-owned observer emits the message once. Repeated calls, filtered
views, cancelled waiters, and repeated context exit do not duplicate it or start
another observation interval. This is separate from each invocation's
`finished run cleanup` message. INFO records describe the final observation,
including incomplete cleanup; they do not establish success by themselves.
Observer initialization failure produces no final report or completion summary.

Existing low-level WARN records describe backend close failure or an explicit
unconfirmed close outcome. Inspect the shutdown report for pending work and
all connection dispositions at its observation boundary. The summary includes
neither resolved connection parameters nor backend error messages.

=== ":fontawesome-brands-rust: Rust"

    Shutdown summaries use the `genja::cleanup` target. Enable INFO in the
    application's logger. Both `Genja::shutdown()` and `shutdown_async()` use
    the same observer as low-level `request_shutdown(timeout)`.

=== ":fontawesome-brands-python: Python"

    Shutdown summaries are forwarded to `genja.cleanup`. Explicit `shutdown()`
    and `shutdown_async()` calls, `with runtime`, and `async with runtime` all
    use that same summary, including before context exit raises `CleanupError`
    or re-propagates a body exception or cancellation.

    ```python
    import logging

    logging.basicConfig(level=logging.INFO)
    ```

    If the application already configures logging handlers, enable INFO for
    `genja.cleanup` and its handler instead of replacing that configuration.

## Settings Load Failures

`Settings::from_file(...)` accepts only `.json`, `.yaml`, and `.yml` files.
Other extensions return an unsupported format error.

Common settings failures:

- unsupported extension: use `.json`, `.yaml`, or `.yml`
- unreadable file: check the path and permissions
- deserialize failure: check field names, unknown fields, field types, and YAML/JSON syntax
- SSH config failure: `ssh.config_file` exists but cannot be opened or parsed

Settings files are strict. Unknown top-level sections and unknown fields inside
typed settings sections cause loading to fail. Move plugin-specific arbitrary
values into explicit option maps such as `runner.options` or
`inventory.transform_function_options`.

If `ssh.config_file` is set, Genja validates that file during settings load. Set
the field to `null` or omit it when you do not want SSH config validation.

## Inventory File Issues

The built-in `FileInventoryPlugin` reads paths from `inventory.options`.

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
    groups_file: ./groups.yaml
    defaults_file: ./defaults.yaml
```

Common inventory failures:

- file does not exist or cannot be read
- unsupported inventory extension
- invalid JSON or YAML syntax
- unknown host or group fields
- transform plugin configured but not registered
- transform plugin name points to a plugin with the wrong type

Inventory files must use `.json`, `.yaml`, or `.yml`. Hosts and groups are maps
keyed by name. Defaults is one object.

If inventory loads but a task runs on no hosts, inspect the selected hosts:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    for host_id in genja.host_ids() {
        println!("{host_id}");
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    for host_id in genja.host_ids():
        print(host_id)
    ```

## Plugin Load And Resolution Failures

Settings and task metadata select plugins by name. The plugin must be registered
with the correct plugin type before the runtime needs it.

Common plugin failures:

- `plugin 'name' not found`: the plugin was not registered or loaded
- `plugin 'name' is not an inventory plugin`: the name exists with the wrong type
- `plugin 'name' is not a runner plugin`: `runner.plugin` points to the wrong type
- `transform plugin 'name' not found`: inventory transform plugin is missing
- dynamic load failure: the shared library is missing, invalid, or lacks `create_plugins`
- Python `pyproject.toml` mismatch: manifest key does not match plugin `name`

Inspect registered plugins before building or running:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    for (name, group) in plugins.get_all_plugin_names_and_groups() {
        println!("{name}: {group}");
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    for name, group in plugins.plugin_names_and_groups():
        print(f"{name}: {group}")
    ```

## Runner Errors

Use `run_task_async(...)` or `run_tasks_async(...)` when already inside an async
runtime. Rust sync wrappers return an error if called from an active Tokio
runtime.

Task entrypoint failures are recorded as failed host results. They do not
normally make `run_task(...)` return an outer error.

Outer runner errors usually mean one of these happened:

- configured runner plugin was missing or the wrong type
- processor name resolution failed
- processor hook returned an error
- custom runner returned an error
- threaded worker task failed before producing host results

Check both the outer `Result` and the returned task results. A successful outer
`Ok(TaskResults)` can still contain failed hosts.

## Why Did Nothing Run?

Check these in order:

1. `host_ids()` is empty because inventory loaded no hosts.
2. A filter returned a runtime with no selected hosts.
3. `max_depth` is `0`, so sub-tasks did not run.
4. The task was skipped by task logic.
5. The task selected a connection plugin that failed to resolve or open.
6. You called a sync Rust API inside Tokio and got an outer error before task
   execution started.
7. Timeout cleanup left the host unavailable; see
   [Concurrent invocations on the same host](runners.md#concurrent-invocations-on-the-same-host).

Empty host selections are reportable, not fatal. Runners can return a task
result object with no host results.

## Result Checks

After a run, inspect host summaries before assuming the workflow succeeded:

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
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    print(results.host_summary())
    print(results.to_json(pretty=True))
    ```

Use [Settings](settings.md) for the field reference, [Inventory](inventory.md)
for inventory structure, [Plugins](plugins/index.md) for registration and loading, and
[Runners](runners.md) for execution behavior.
