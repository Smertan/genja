# Changelog

All notable changes to this workspace should be documented in this file.

## Unreleased

Changed packages:

- Rust crates: `genja`, `genja-cli`, `genja-core`, `genja-core-derive`, `genja-plugin-manager`
- Python package: `genja-py`, `genja-core-python`

### Added

- Rust `Genja::filter_by_result` and Python `Genja.filter_by_result` select hosts by `ResultOutcome` from one chosen root's results, with an explicit root-only or recursive `ResultScope`. Passed selection includes passes with warnings. Selections preserve inventory order and share inventory and connection state without changing host eligibility, confirming timeout cleanup, or marking recovery. Python requires enum values and a keyword-only `scope` argument. Refs: #195

- Rust and Python application examples provide reusable, application-owned `run_application` helpers for Ctrl-C and Unix SIGTERM, bounded shutdown reporting, original-error preservation, and further-interrupt exit policies. The standalone Python helper supports 3.10+ and restores its handlers; `run_application_async` uses an existing loop and context-manager cleanup, returning results and the shutdown report on success or raising `CleanupError` for incomplete normal exit. Genja construction and import install no signal handlers. Guides explain cancellation, runtime teardown, and forced-exit limits, with isolated subprocess regressions for real signals and unfinished work. Refs: #178

- Manager shutdown emits one INFO summary correlated by `shutdown_id`, with connection dispositions, pending task/setup counts, and elapsed observation seconds. Explicit Rust/Python shutdown, low-level pool observers, and Python context exit share the same message, including incomplete cleanup and cancelled waiters; repeated calls do not duplicate it. Refs: #178

- Python runtimes support `with` and `async with` to observe manager-wide shutdown on context exit using `core.shutdown_timeout`. Normal exit raises `CleanupError` with `shutdown_report` when cleanup is incomplete; active body exceptions remain primary and receive `genja_shutdown_report` and `genja_cleanup_error` diagnostics where permitted. Async exit protects shutdown observation from repeated cancellation without extending the manager deadline. Filtered views share shutdown, and stopped managers reject context entry. Refs: #178

- Rust and Python runtimes expose `shutdown()` and `shutdown_async()` to stop shared manager admission and return a bounded shutdown report, including unfinished work and failed closure. `core.shutdown_timeout` defaults to 30 seconds independently of `runner.cleanup_timeout`; override it with Rust `shutdown_with_timeout`/`shutdown_with_timeout_async` or Python `timeout=`. The first request fixes the shared deadline and immutable report, including through filtered views; cancelling a waiter does not cancel manager-owned cleanup. The connection guide demonstrates Python Ctrl-C handling with an application-owned event loop and bounded shutdown observation. Refs: #178

- Managed pools provide a manager-owned `request_shutdown(timeout)` operation that stops admission and idle maintenance, retires retained sessions, and observes actual task/setup work within one total interval. Repeated requests share the first deadline and immutable `ConnectionShutdownReport`; unfinished work and opening cleanup remain tracked after caller cancellation. Queued hosts, subtasks, later roots, retries, and fresh-session attempts stop at shared admission boundaries, including connection-free work. Refs: #178

- Managed pools expose `begin_run()`, `stop_admission()`, and `is_shutting_down()` for shared, irreversible admission control. New high-level invocations, including tasks without connections and empty lists, reject a stopped manager. Lease admission is atomic with the stop; late openings and replacements cannot publish new access, while existing leases retain their usage protection. Stopping admission alone does not drain work or close existing connections. Refs: #178

- Rust and Python `RunResults` expose `cleanup_summary()` and `cleanup_details()` for instance counts and detailed final observations, including error results. Each observed high-level invocation emits one correlated INFO cleanup summary, including empty runs; incomplete cleanup emits WARN details and normal sharing/retention uses DEBUG. Cleanup logs use fixed diagnostic labels while structured close evidence retains backend error messages. The Python bridge honors logging level changes after import and earlier records. Refs: #178

- High-level invocations finalize managed connections after successful work, failed host results, and execution errors. Cleanup releases only the invocation's ownership, protects other active runs, and observes independently owned closure for one total `runner.cleanup_timeout` interval. Default runs close eligible sessions before returning; explicit cross-run reuse retains eligible sessions subject to idle and capacity policies. Dropping an invocation requests cleanup without blocking. Refs: #178

- Managed maintenance enforces optional `core.max_idle_connections` independently of time-based expiry and runner worker count. The default `null`/`None` is unlimited; zero requests closure after final usage release. Eviction selects the oldest idle instances, protects active/opening work, and rechecks the shared idle count to avoid extra eviction during concurrent reacquisition. Retiring instances leave idle capacity immediately, while failed closure keeps their generations unavailable. Refs: #178

- Managed connection lifecycle tracking records idle intervals after the final task lease and admitted operation end, including canceled mutex waiters and work that outlives its task. Reacquisition and retirement clear idle eligibility. Configured idle expiry uses an owned maintenance service that runs during unrelated work and survives temporary invocation runtimes; generation and epoch checks protect reused sessions. Failed closure prevents replacement and preserves cleanup diagnostics. Refs: #178

- Added validated `core.connection_idle_timeout`, `core.max_idle_connections`, and `core.reuse_connections_across_runs` settings in Rust, Python, JSON, and YAML. Defaults are disabled idle expiry (`null`/`None`), no count limit (`null`/`None`), and cross-run reuse disabled. Positive idle timeouts or configured count limits enable maintenance; no maintenance service starts when both are disabled. Cross-run reuse requires a positive idle timeout. Shared managers reject conflicting retention settings. Idle-managed sessions require the opening Tokio runtime for reuse; use a persistent runtime for repeated invocations, and keep backend-required Python loops alive through cleanup. Settings files preserve large unsigned integer limits without converting them to floats. Refs: #178

- Connection cleanup diagnostics include a shared instance snapshot for initial setup, timeouts, and failed fresh-session verification, preserving identity, retirement reason, returned errors, deferred active usage, and pending lifecycle ownership. Close errors remain separate from original execution failures; failed retirement stops fresh-session attempts and keeps the instance unavailable. Refs: #178

- Managed task connections track generation identity, per-task-host leases, admitted command operations, and invocation ownership. Separate runs can reuse a session while timeout retirement waits for other users; queued hosts acquire no lease. Refs: #178
- **Breaking:** Rust task connection accessors return revocable `ConnectionHandle` values; handle `lock().await` as a `Result` or use the context command helper. Python tasks receive `genja.task.TaskConnection` instead of a raw plugin instance: use `execute_command` for blocking tasks, await `execute_command_async` for async tasks, and use `key`/`is_alive()` for identity/liveness. Move plugin-specific task access behind the plugin's command API; retained handles expire when their task-host execution ends. Refs: #178
- **Breaking:** Built-in task execution uses `Inventory::managed_connections()`, isolated from the raw cache exposed by `Inventory::connections()`. Use managed pool leases for execution sessions; legacy raw helpers and raw custom resolvers remain explicitly unmanaged and share only factory configuration and aggregate counters with the managed pool. Refs: #178
- Python connection plugins can raise `ConnectionOpenError` with a `ConnectionFailureKind` (`TRANSIENT`, `PERMANENT`, or `UNCLASSIFIED`). The bridge preserves explicit classification from synchronous and awaited `open()` failures, including their traceback and chained causes; other exceptions remain unclassified. Import the types from `genja.connection` or `genja`. Refs: #177
- Added optional Python `RunnerConfig(connection_timeout=...)` and its read-only seconds getter, with positive finite fractional duration validation and preservation when switching runners. Refs: #177
- Host execution metadata now includes an optional structured `connection` summary for initial setup, preserving opening attempts, cache reuse, recovery, final failures, deadline events, and cleanup observations after success or failure. Task retry counters remain at the top level, and session-verification replacements stay separate. Raw/human Rust JSON and Python results share the schema; inapplicable optional fields are omitted. Refs: #177
- Added `runner.cleanup_timeout` in Rust, Python, and file settings for cumulative cleanup observation per task-host, defaulting to five seconds. Tune cautiously for backend latency: longer waits can accommodate slow cleanup, while shorter waits may leave completion unconfirmed and the host unavailable. This does not guarantee clean connection termination or stopped remote work. Refs: #177
- Managed initial connections now retry explicit transient failures within the total `max_connection_attempts` limit and enforce optional `connection_timeout` per opening attempt. Shared-access waits and cache reuse consume no per-attempt budget; async task deadlines still cover the whole setup. Failed instances are closed before retry, and unconfirmed cleanup blocks further host work. Cleanup shares one configurable observation budget per task-host, defaulting to five seconds. Session-verification replacement retains its independent settings. Refs: #177
- **Breaking:** Rust connection opening now returns `ConnectionOpenError` through `Connection::open`, `PluginConnection::open`, `ConnectionManager::open_connection`, and `TaskConnectionResolver::resolve_task_connection`. Update implementations and error handling to use `ConnectionOpenError::from(message)` for unclassified failures or `ConnectionOpenError::new(kind, message)` for explicit classification; rebuild dynamic plugins. A required connection that supplies no instance now fails setup. Refs: #177
- Added validated optional `runner.connection_timeout` in Rust and serialized settings. Switching runners preserves connection and cleanup limits, task timeouts, and task retry settings. Refs: #177
- Added a Task Lists guide for ordered results, host-specific failure and timeout controls, recovery roots, and `Continue` options in Rust and Python. Refs: #202
- **Breaking:** Rust and Python ordered task lists now skip later ordinary roots on a host after any root or descendant fails or reaches its deadline there. To retain the previous behavior, select `Continue` for both failure and timeout controls in list options. Designate recovery roots with `Tasks::add_recovery_task(...)` or, in Rust, `TaskDefinition::with_recovery_root()`; after confirmed timeout cleanup, a passing recovery tree restores the host for later ordinary roots. Custom Rust runners that need their `run_tasks` override must also select `Continue` for both controls. Refs: #194
- **Breaking:** Subtasks now run on a host only when their parent's final result is `Passed` or `PassedWithWarnings`. Failed or skipped parents produce structured skipped results for omitted descendants without running their execution or start hooks. To retain the previous continuation behavior, select `SubtaskContinuation::Always` in Rust or `genja.SubtaskContinuation.ALWAYS` in Python invocation options. Refs: #176
- **Breaking:** Rust and Python task descriptors now include task-authored `idempotency` and `session_verification` fields. Add these fields to Rust `TaskDescriptor` and `TaskDescriptorMetadata` struct literals; consumers with strict serialized schemas should accept the new fields. Older serialized descriptors default to disabled idempotency and no session verification when read. Refs: #175
- Detailed `genja task describe` table and Markdown output now shows task-authored idempotency and session verification configuration; human-readable task lists remain compact. Refs: #175
- Added `TaskListRunOptions` for ordered task lists, with a timeout control for choosing whether a deadline expiry blocks later ordinary roots on that host. Available in Rust and Python. Refs: #173
- Added task-declared timeout values for Rust and Python tasks, including subtasks with different limits from their parents; task values take precedence over invocation and runner defaults. Refs: #173
- Added optional per-task, per-host timeout configuration in positive seconds to Rust and Python runner settings and invocation options, including fractional values; invocation values take precedence over runner defaults. Refs: #173
- Enforced one monotonic timeout across each async task and host's connection setup, task attempts, retry waits, and verification. Expiry produces a non-retryable host timeout with the limit, elapsed time, execution phase, and number of attempts actually started; later tasks in an ordered list get independent deadlines when cleanup is confirmed. Refs: #173
- Added the public Rust task retry policy context and decision contract, with documented selection precedence and exponential delay parameters. Refs: #172
- Added public `NoRetry`, `FixedRetry`, and bounded `ExponentialRetry` Rust policies; the existing fixed-delay path now uses the policy decision contract without changing retry behavior. Refs: #172
- Added built-in task retry policy selection to Rust task metadata, `TaskRetryConfig`, runner settings, and `TaskSpec` overrides, plus Python task and runner configuration. Existing configurations continue to use fixed delay. Refs: #172
- Added direct custom Rust retry policies for a task tree or task list, including `Tasks::add_task_with_retry_policy(...)`, synchronous and asynchronous invocation methods, runtime-options variants for dry-run, and per-root policy attachment. Refs: #172
- Added bounded cleanup observation after async task deadlines, defaulting to five seconds and configurable through `runner.cleanup_timeout`. Timeout details distinguish future polling stopped, connection close requested and returned, local completion, cleanup elapsed time, and unknown external state; hosts with unconfirmed cleanup skip later work across invocations sharing a runtime, and timed-out subtasks skip later siblings on that host. Python async invocations without managed connection setup request coroutine cancellation and observe its completion; unsupported bridge paths reject deadlines before execution. Synchronous Rust invocations do not wait indefinitely for temporary Tokio runtime shutdown after a timeout. Refs: #174

### Changed

- Connection retirement records its first reason atomically with barring new usage, preserving idle-expiry/capacity diagnostics when maintenance races run finalization or timeout cleanup. The Python Rust-test wrapper invalidates cached interpreter configuration when switching Python versions at the same virtualenv path. Refs: #178

- Python interpreter exit fences late backend closure, cancellation callbacks, and Python log forwarding before object teardown. Cleanup that cannot safely call its Python backend remains unsuccessful, and earlier shutdown snapshots retain their pending/deferred observations. Explicit shutdown and context exit remain the supported cleanup paths. Refs: #178

- Package quick starts retain `RunResults` for cleanup inspection and explain default connection finalization, optional retention, and explicit shutdown. The Python async example uses the managed `execute_command_async()` accessor. Refs: #178

- Clarified connection-lifetime guides and Python settings docstrings to describe implemented cross-run retention, read-only close handles, and the distinction between task-host lease release and invocation cleanup. Refs: #178

- The connection guide keeps shutdown-report field names on one line to make the reference table easier to scan. Refs: #178

- **Breaking:** All high-level Rust and Python single-task and task-list calls return `RunResults`. Access a single root through Rust `run.task_results()[0]` or Python `run.task_results[0]`; iterate `task_results` for lists, including empty lists. Inspect the invocation's `cleanup` separately. Keep the Rust wrapper while inspecting cleanup; `into_task_results()` consumes it and discards that report. Execution or unsuccessful cleanup raises Python `RunError` with `run_results`, `execution_error`, and chained cause, or returns Rust `GenjaError::Run` containing `RunError::results()` and `execution_error()`. Preserve this report when handling errors; host outcomes are not rewritten. JSON exports wrap roots and cleanup as `{"task_results": [...], "cleanup": {...}}`. Custom Rust runners can preserve partial roots with `GenjaError::with_partial_task_results`. Refs: #178

- Python async task bodies and async idempotency checks use the caller's event loop through both built-in runners even without a configured task timeout. This prevents threaded managed-command awaits from blocking on Rust workers occupied by fallback event loops. Refs: #178

- **Breaking:** `ConnectionCloseReason` includes `IdleExpiry`, `IdleCapacity`, `RunFinalization`, and `Shutdown` (serialized as `idle_expiry`, `idle_capacity`, `run_finalization`, and `shutdown`). Update exhaustive Rust matches and strict serialized reason schemas to accept them, and rebuild dynamic plugins. Refs: #178

- **Breaking:** Default Rust and Python `TaskResults` JSON uses snake_case outcome keys: `passed`, `passed_with_warnings`, `failed`, and `skipped`, including subtasks. Update normalized result access from `outcome.Failed` to `outcome.failed` and the corresponding keys for other outcomes. Raw exporters (`to_raw_json_string`/`raw=True`) retain Rust variant names; Python result readers accept both normalized and raw forms. Refs: #178

- **Breaking:** Managed pool and `TaskConnectionResolver` close requests return a read-only `ConnectionCloseHandle` instead of a boolean receiver. Observe `snapshot()` or bound `wait()` with the remaining cleanup budget; custom resolver workers publish results through `ConnectionCloseOperation`. Use `close_success` or `local_termination_confirmed()` to establish local cleanup: `connection_close_observed` in timeout details records any returned close, including failure. Handle the new `GenjaError::ConnectionSetup` variant to retain typed fresh-session cleanup diagnostics. Refs: #178

- **Breaking:** Rust `Connection::close` and `PluginConnection::close` return `Result<ConnectionKey, ConnectionCloseError>`. Return `Ok(key)` on success, propagate backend close errors, handle the `Result` from raw manager close helpers, and rebuild dynamic connection plugins. Python `close()` must return a `genja.connection.ConnectionKey` instance, synchronously or through an awaitable; return the instance's stored key instead of `None` or construct `ConnectionKey(**payload)` instead of returning a dictionary. Raise exceptions on failure. Exceptions and invalid returns fail cleanup instead of implying success. Failed opening cleanup preserves the opening error and blocks retries; failed managed retirement keeps its generation unavailable. Refs: #178

- **Breaking:** `ConnectionOpenOptions` now includes a `metadata` summary slot. Use `..Default::default()` when constructing options or supply a fresh slot per task-host. Strict result-schema consumers should accept optional `execution_metadata.connection`. Refs: #177
- **Breaking:** `ConnectionCleanupBudget::LIMIT` is now `DEFAULT_LIMIT`; use `budget.limit()` to read the configured observation limit instead of assuming five seconds. Refs: #177
- **Breaking:** `TaskConnectionResolver::resolve_task_connection` now requires `ConnectionOpenOptions`; update implementations to accept these options and delegate managed opening to `ConnectionManager::open_connection_with_options()`. The legacy resolver fallback and policy capability switch have been removed. Refs: #177
- Initial connection failures now report zero task attempts; connection attempts remain independent of task retries and their delays. Refs: #177
- **Breaking:** Runner configuration now rejects `max_connection_attempts = 0`, including the Python constructor. Use `1` for a single initial attempt; the default remains `3`. Refs: #177
- Reorganized the Tasks guide to put subtask authoring and continuation near the basic workflow, group task metadata by purpose, and place retry, verification, dry-run, and result-format details in the advanced sections. Refs: #202
- Moved the single-task walkthrough and basic result inspection next to the task-definition examples in the Tasks guide. Refs: #202
- Organized execution-policy design records under `docs/design/` as local-preview draft pages, with a contributor reference to the proposed ordered-root failure policy. Refs: #194
- Genja now rejects task-declared and invocation `task_timeout` values on blocking Rust and Python tasks before connection setup. Runner timeout defaults are ignored for blocking tasks, allowing mixed task lists; configure timeouts in the connection plugin for blocking work. Refs: #174
- Moved runner plugin authoring guidance into the Plugins section, with links from the Tasks and Runners guides. Refs: #172
- **Breaking:** Rust task retry configuration is now `TaskRetryConfig` and `TaskRetryConfigBuilder`, and runner defaults use `runner.task_retry` with `RunnerConfig::task_retry()` and `RunnerConfigBuilder::task_retry(...)`. Rename uses of `RetryConfig`, `RetryConfigBuilder`, `runner.retry`, and the runner `retry()` methods; task macro `retry(...)` and `TaskSpec.overrides.retry` remain unchanged. Refs: #171
- **Breaking:** Python task retry metadata now uses `TaskRetryConfig`, and runner defaults use `RunnerTaskRetryConfig` with `RunnerConfig(task_retry=...)` and `RunnerConfig.task_retry`. Rename imports of `RetryConfig` and `RunnerRetryConfig` and replace the runner `retry` argument and property; the task decorator's `retry=` argument remains unchanged. Refs: #171

## 0.5.0 - 2026-10-21

Released packages:

- Rust crates: `genja`, `genja-cli`, `genja-core`, `genja-core-derive`, `genja-plugin-manager`
- Python package: `genja-py`, `genja-core-python`

### Added

- Added an optional `genja-py[cli]` dependency on the matching `genja-cli` release line; the base Python package remains library-only. Refs: #156
- Added Python wheel packaging for the existing `genja` CLI binary with TUI support, installing the command into the Python environment's scripts directory. Refs: #156
- Added Intel macOS wheels for the Python library and optional CLI, with wheel-only installation checks across supported Python versions. Refs: #156
- Added a Python-only and mixed Rust/Python CLI example using one `pyproject.toml`, with installation guidance for the separate `genja-cli` executable and `genja-py` package. Refs: #155
- Added 🦀 Rust and 🐍 Python labels to the TUI task list and Details view, preserving separate implementations with the same ID and version in one searchable browser. Refs: #155
- Added language labels to CLI task lists, descriptions, and catalogues, plus optional `rust:` and `python:` qualifiers for tasks sharing an ID and version. Refs: #155
- Added automatic Python/Rust discovery source selection to `genja-cli` task commands and TUI entrypoints, with `--pyproject` and `--python` overrides for the project file and interpreter. Refs: #155
- Added combined Rust/Python task discovery that skips Python without task configuration, preserves matching IDs and versions across languages, and rejects duplicate identities within a language. Refs: #154
- Added a Python descriptor source in `genja-cli` that runs the configured interpreter and project discovery helper, parses descriptor JSON, and assigns Python language metadata. Refs: #154
- Added `TaskImplementation` records and source-assigned `TaskLanguage` metadata to CLI discovery, while keeping existing descriptor sources compatible and marking compiled tasks as Rust. Refs: #154
- Added explicit Python task module discovery through `[tool.genja.tasks].modules` and `python -m genja._discovery_cli --pyproject ...`, exporting registered task descriptors as JSON while keeping import output and errors off stdout. Refs: #153
- Added syntax colouring for JSON metadata in the TUI Schema view using the optional `tui-syntax-highlight` adapter. Keys and values are distinguished while indentation, scrolling, and the terminal background remain intact; plain JSON is shown if highlighting fails. Refs: #130
- Added keyboard access to TUI descriptor inspection: Enter opens Details, Tab switches Details/Schema, and navigation keys scroll content. Escape returns to the filtered task list with selection retained. Full-screen and embedded browsers share area-aware event handling, and footer hints show inspection controls. Refs: #130
- Added formatted TUI schema inspection with a clear missing-metadata state, plus bounded line/page scrolling for Details and Schema through viewport-aware library actions. Wrapped content and resize use shared Ratatui measurements, and a line-range indicator shows progress when space permits. Refs: #130
- Added an embeddable TUI descriptor Details renderer with identity, description, execution metadata, constructibility, schema availability, and clear missing-value labels. Text wraps to the host area, and retry fields show recorded overrides rather than resolved runner policy. Refs: #130
- Added reusable TUI Details/Schema view state and direct inspection actions for the selected descriptor, preserving filtered selection and separate scroll positions between views. Selection changes and descriptor reloads reset inspection offsets; missing selection returns to Tasks. Refs: #130
- Added a visible TUI search field with focus styling and scrolling for long input, filtered task-table rendering, matching/total counts, and a distinct no-match message with clearing guidance. Controls adapt to search mode and terminal width; short areas prioritize search and tasks. Refs: #129
- Added TUI search input handling with `/` to focus, live character filtering, Unicode-safe Backspace, Ctrl+u to clear, and Enter/Escape to leave search. Escape clears retained queries before quitting in task mode; `q`, `j`, and `k` enter text during search. Refs: #129
- Added programmatic TUI descriptor filtering by ID, name, version, description, and execution mode, with case-insensitive matching, stable selection where possible, and navigation through matching tasks. Refs: #129
- Added distinct TUI empty-result and descriptor-loading error screens with task-linking guidance, example next steps, and visible quit controls. Refs: #128
- Added selection-following scrolling and responsive TUI task table columns, preserving selection on resize and compact quit guidance on narrow screens. Refs: #128
- Added a TUI task table displaying descriptor IDs, versions, names, execution modes, and constructible status, with a visible selection marker and highlight. Refs: #128
- Added a `task_browser` Rust example with two linked sample tasks for exploring CLI descriptor listing, inspection, and the optional terminal user interface. Refs: #128
- Added `j`/`k` and Home/End task selection controls to the optional terminal user interface, with bounded navigation for empty and loaded task lists. Refs: #128
- Added `genja tui` behind the optional `tui` feature to browse discovered task descriptors in a full-screen terminal interface. Refs: #127
- Added `genja_cli::tui::run_main()` for project-local TUI binaries, with `genja::cli::tui::run_main()` available through the `genja-tui` feature. Refs: #126
- Added a full-screen TUI runner that loads task descriptors before taking terminal control, redraws on selection and resize, and restores the terminal after exit or errors. Refs: #126
- Added an embeddable TUI browser shell with host-owned Ratatui rendering, Crossterm event translation, selection actions, and quit requests. Refs: #126
- Added terminal-independent TUI browser state and synchronous loading through the shared task descriptor discovery abstraction, with validated selection and retained discovery errors. Refs: #126

- Added optional terminal user interface support in `genja-cli` behind the `tui` feature, with Ratatui/Crossterm dependencies and a forwarding `genja-tui` feature on `genja`. Refs: #126

- Added an optional `genja-cli` feature to `genja`, exposing CLI helpers through `genja::cli` for project-specific binaries, with documentation for feature-based and direct CLI dependencies. Refs: #144
- Added the `genja-cli` workspace crate with the first-party `genja` binary, top-level help, and version command. Refs: #120
- Added a reusable CLI discovery abstraction for listing and describing task descriptors. Refs: #121
- Added a compiled Rust task descriptor source for CLI discovery plumbing. Refs: #122
- Added `genja task list` with table, JSON, YAML, and Markdown output for compiled Rust task descriptors available to the CLI binary. Refs: #123
- Added `genja task describe <identity>` with table, JSON, YAML, and Markdown output for one compiled Rust task descriptor. Refs: #124
- Added `genja task docs` for generating a Markdown task catalogue from registered task descriptors. Refs: #140
- Added `genja_cli::run_main()` and documented the project-local binary pattern for compiled Rust task discovery. Refs: #138

### Changed

- Release branch documentation checks now accept the issue-numbered `release/ISSUE-vX.Y.Z` naming convention and SemVer pre-release suffixes. Refs: #163
- Changed the wheel-installed CLI to use the Python interpreter beside its executable for configured task discovery, while preserving explicit `--python` overrides and the Cargo-built default. Refs: #156
- CLI `task list` and `task describe` JSON/YAML output wraps each canonical descriptor as `{ descriptor, language }` so same-ID Rust and Python implementations remain distinguishable; `language` is `rust`, `python`, or `null` when unknown. Refs: #155
- **Breaking:** Added `AmbiguousImplementation` and `DuplicateImplementation` variants to `genja-cli`'s public `DiscoveryError` enum. Update exhaustive matches to handle these cases or add a fallback arm. Refs: #154
- Changed TUI inspection labels and JSON syntax accents to use terminal ANSI palette colours, while ordinary values and backgrounds inherit terminal defaults. Task selection now reverses terminal foreground/background, improving compatibility with light and dark terminal themes. Refs: #130
- Expanded the Terminal UI guide with search controls, matching and selection rules, and a walkthrough using the existing sample tasks; linked the walkthrough from the CLI and examples guides. Refs: #129
- Full-screen TUI discovery failures now return before terminal setup; embedded browsers can still display a stored discovery error. Refs: #155
- Clarified the constructible descriptor field in the task registration, CLI, and TUI guides, including how example task structs determine its value. Refs: #128
- Moved the terminal user interface guide to its own page with a top-level documentation navigation entry. Refs: #126
- Expanded the CLI guide with command examples, reproducible output samples, task identities, output formats and file exports, catalogue usage, discovery architecture and scope, and empty-result and error behaviour. Refs: #125
- Included `genja-cli` in the unified Rust release train, with aligned version checks and publishing before its dependent `genja` crate. Refs: #144
- **Breaking:** Changed Python task failure and message level enums to use Rust-backed bindings and reject raw string values in task result models. Use `TaskFailureKind.EXTERNAL` and `TaskMessageLevel.INFO` instead of raw strings such as `"external"` or `"info"`. Refs: #101
- **Breaking:** Changed Python `TaskMessage` to use a Rust-backed binding while preserving constructor fields, imports, and `to_dict()` output. Use `to_dict()` instead of Pydantic APIs such as `model_dump()`, and pass `TaskMessageLevel` values instead of raw strings for `level`. Refs: #102

## 0.4.0 - 2026-08-31

Released packages:

- Rust crates: `genja`, `genja-core`, `genja-core-derive`, `genja-plugin-manager`
- Python package: `genja-py`, `genja-core-python`

### Added

- Added core Rust task discovery descriptor types for serializing generated and explicit task registration metadata. Refs: #91
- Added core Rust task registration identity validation with semver-backed task versions. Refs: #91
- Added core Rust task catalog and factory registry abstractions with an in-memory implementation for deterministic descriptor lookup and local task construction. Refs: #91
- Added generated Rust task discovery for `#[genja_task(...)]` tasks through the compiled task registry. Refs: #91
- Added explicit Rust `#[genja_task(..., registration(...))]` task registration with serde-backed JSON construction. Refs: #91
- Added Rust task registration `default` and `custom(...)` factory strategies for no-input tasks and advanced input preparation. Refs: #91
- Added opt-in Rust task registration input schemas with `registration(input_schema = "schemars")`. Refs: #91
- Added Rust task registration identity helper APIs for looking up and constructing compiled tasks from `<task-id>@<task-version>` strings. Refs: #91
- Added runnable Rust examples for task registration schema output and custom factory construction. Refs: #91
- Added opt-in Python task registration with imported-module discovery, descriptor lookup, typed factory construction strategies, and descriptor-compatible input schemas. Refs: #91
- Added a runnable Python task registration example for imported-module discovery, descriptor listing, and identity-based construction. Refs: #91
- Added core Rust `TaskSpec` APIs for single-task declarative construction specs with explicit and auto-detected JSON/YAML parsing and compiled task construction helpers. Refs: #109
- Added Rust task spec runtime policy overrides for retry and session verification during compiled task construction. Refs: #110
- Added core Rust dry-run task capability, context, trait, and execution metadata APIs. Refs: #80
- Added Rust `#[genja_task(...)]` dry-run metadata with `supports_dry_run = true`. Refs: #80
- Added Rust task idempotency mode metadata with `IdempotencyMode` and `TaskInfo::idempotency_mode()`, defaulting to disabled. Refs: #88
- Added Rust `#[genja_task(...)]` idempotency metadata with `idempotency = IdempotencyMode::...`. Refs: #88
- Added Rust idempotency check result and default task check hooks for blocking and async tasks. Refs: #88
- Added Rust `#[genja_task(...)]` validation and delegation for idempotency check hooks. Refs: #88
- Added Rust runtime pre-check execution for idempotent tasks, preserving dry-run dispatch without automatic idempotency checks. Refs: #88
- Added Rust `CheckAndVerify` post-application convergence verification with validation failures for remaining changes. Refs: #88
- Added Rust idempotency retry convergence results as `PassedWithWarnings` when a later pre-check finds convergence after a retryable failure. Refs: #88
- Added Python task idempotency support with `IdempotencyMode`, `IdempotencyCheckResult`, `@task(..., idempotency=...)`, and blocking or async check hooks. Refs: #88
- Added Rust runtime task execution options with dry-run support through `Genja::run_task_with_options(...)`, `Genja::run_task_with_options_async(...)`, `Genja::run_tasks_with_options(...)`, and `Genja::run_tasks_with_options_async(...)`. Refs: #80
- Added Python dry-run task support with `@genja.task(..., supports_dry_run=True)`, `dry_run` / `dry_run_async` task methods, `TaskRunOptions` via `run_options=...`, and `TaskRuntimeContext.dry_run`. Refs: #80
- Added Python `Genja.filter_hosts(...)` for predicate-based host filtering with Python callables. Refs: #85
- Added Rust `Genja::from_settings_async(...)` plus Python `Genja.from_settings_async(...)` and `Genja.from_settings_file_async(...)` for strict async inventory loading. Refs: #86
- Added Rust `#[genja_task(...)]` session verification metadata with `session_verification(max_attempts = ..., delay_ms = ...)`. Refs: #89
- Added core Rust session verification configuration and host execution metadata APIs for post-change new-session verification. Refs: #89
- Added async-safe Rust connection replacement support in `ConnectionManager` for post-change session verification. Refs: #89
- Added a Rust task connection resolver replacement hook and wired the built-in runtime resolver to recreate inventory-backed connections for post-change session verification. Refs: #89
- Added Rust runtime execution for post-change session verification after passed, changed task results, including bounded replacement attempts and host-scoped connection failures. Refs: #89
- Added Rust `CheckAndVerify` integration so post-change idempotency verification runs through the replacement session when session verification is enabled. Refs: #89
- Added Rust serial and threaded runner coverage for post-change session verification, including host-scoped failure continuation. Refs: #89
- Added Python `SessionVerificationConfig` and `@task(..., session_verification=...)` support for post-change new-session verification. Refs: #89

### Changed

- **Breaking:** Added `PassedWithWarnings` as a new host task outcome for successful results that carry important warnings. Update exhaustive Rust matches on `HostTaskOutcome` and serialized result parsers to handle `PassedWithWarnings` alongside `Passed`, `Failed`, and `Skipped`. Refs: #99
- **Breaking:** Rust runner plugins now receive `TaskRunOptions` instead of a bare `max_depth` in `PluginRunner::run_task(...)` and `PluginRunner::run_tasks(...)`. Update runner plugin implementations to accept `run_options: TaskRunOptions` and read recursion depth with `run_options.max_depth()`. Refs: #80
- **Breaking:** Python runner plugins now receive `run_options: TaskRunOptions` instead of a bare `max_depth` in `run_task(...)` and `run_tasks(...)`. Update runner plugin implementations to accept `run_options` and pass it to `TaskDefinition.run_on_host(...)` / `run_on_hosts(...)`, or read recursion depth with `run_options.max_depth`. Refs: #80
- **Breaking:** Python task results now support `TaskStatus.PASSED_WITH_WARNINGS` and serialize warning-bearing successes as `PassedWithWarnings`. Update result parsers that assume only `Passed`, `Failed`, and `Skipped` outcome keys. Refs: #99
- Improved Python type stubs and editor-facing API documentation for Genja runtime, settings, plugin manager, connection, plugin, and processor APIs. Refs: #94
- **Breaking:** Rust `Genja::from_settings_file_async(...)` now requires the selected inventory plugin to implement `AsyncPluginInventory` and no longer falls back to synchronous inventory plugins. Python `Genja.from_settings(...)` now rejects async Python inventory plugins; use `await Genja.from_settings_async(...)` instead. Use sync constructors for sync inventory plugins such as `FileInventoryPlugin`, and async constructors for async inventory plugins. Refs: #86

### Fixed

- Improved Python dry-run task decorator validation errors so missing dry-run methods identify the task execution mode and required method signature. Refs: #80
- Improved Python plugin hook failures so errors identify the plugin and hook and include the original Python traceback when available. Refs: #105
- Improved Python `TaskRunOptions(max_depth=...)` constructor errors for boolean values and accidentally nested `TaskRunOptions` objects. Refs: #105
- Settings files now allow partial `inventory` sections, with omitted inventory fields falling back to their defaults. Refs: #86

## 0.3.0 - 2026-07-14

Released packages:

- Rust crates: `genja`, `genja-core`, `genja-plugin-manager`
- Python package: `genja-py`

### Added

- Added Rust `Genja::from_settings(...)` and Python `Genja.from_settings(...)` constructors that validate programmatic settings and load inventory from `settings.inventory`. Refs: #81
- Exposed the current 1-based task attempt through Rust and Python task runtime contexts. Refs: #73
- Forwarded Rust-side runtime logs from the Python extension into Python's standard `logging` system, allowing applications and pytest `caplog` to capture Genja logs. Refs: #74
- Added Python constructors for `Settings` and nested settings config classes so applications can build runtime settings without a settings file. Refs: #68
- Added explicit settings validation with Rust `Settings::validate()` and Python `Settings.validate()` / `SSHConfig.validate()`. Refs: #68

### Changed

- **Breaking:** Settings files now reject unknown top-level sections and unknown fields inside typed settings sections instead of silently ignoring them. Remove unused keys, correct misspelled keys, or move plugin-specific values into explicit option maps such as `runner.options` or `inventory.transform_function_options`. Refs: #76
- Python runtime construction now validates supplied programmatic settings before building a runtime. Refs: #68

### Fixed

- Fixed the Python source distribution so the declared `LICENSE` file is included at the package root. Refs: #72

## 0.2.0 - 2026-07-06

Released packages:

- Rust crates: `genja`, `genja-core`, `genja-core-derive`, `genja-plugin-manager`
- Python package: `genja-py`

### Changed

- Relicensed the workspace and published packages under MPL-2.0.
- **Breaking:** Redesigned `HostTaskResult` from an enum into a structured object with `outcome` and `execution_metadata`. Rust consumers should migrate direct enum variant matching to compatibility accessors or the new structured fields. Refs: #63
- **Breaking:** Removed duplicated host timing fields from `outcome.Passed` and `outcome.Failed` in human JSON serialization. Consumers should read host timing from `execution_metadata.started_at`, `execution_metadata.finished_at`, and `execution_metadata.duration` instead. Refs: #63
- **Breaking:** Removed execution timing fields and accessors from `TaskSuccess` and `TaskFailure`. Rust consumers should read per-host timing from `HostTaskResult.execution_metadata()` and aggregate task timing from `TaskResults`. Refs: #63
- Python `HostTaskResult.to_dict()` now returns the new structured shape. Refs: #63
- `HostTaskResult.status` remains available as a convenience accessor. Refs: #63
- Added grouped retry metadata with `RetryConfig` and the public fields `retry.allow`, `retry.max_attempts`, and `retry.delay_ms` for task-level retry overrides. Refs: #67
- Added nested runner retry settings under `runner.retry.allow`, `runner.retry.max_attempts`, and `runner.retry.delay_ms`. Refs: #67
- Added Rust task macro retry metadata with `#[genja_task(retry(allow = ..., max_attempts = ..., delay_ms = ...))]`. Refs: #67
- Added Python task retry metadata with `retry=RetryConfig(allow=..., max_attempts=..., delay_ms=...)`. Refs: #67
- Task retry execution now applies `retry.delay_ms` as a fixed in-process delay before retry attempts only. Refs: #67
- Added runner-level retry defaults in shared settings, plus task-level overrides in Rust and Python task metadata. Refs: #63
- Built-in task execution now applies retry policy from runner settings and task metadata. Retries only occur for failures explicitly marked `retryable`, and host execution metadata now records attempts, whether a retry occurred, and whether retries were exhausted. Refs: #63
- The workspace Rust toolchain is now pinned to `1.88.0` to align local diagnostics and trybuild snapshots with CI. Refs: #63
