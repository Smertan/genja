# Connection lifetime contract (#178)

Status: phase-two leases, phase-3.1 fallible close APIs, and phase-3.2 shared close
outcomes are implemented and validated, including maintainer-run Python tests.
Phase 3.3 lifecycle regressions, normalized outcome naming, and documentation
review are validated, including maintainer-run Python tests. Generation-aware entries, run
identity, leases, operation guards, and close diagnostics are wired into both
APIs. Phase 4.1 retention settings are implemented and validated in both APIs and file formats;
phase 4.2 idle timestamps and epochs are implemented and validated after final
lease/operation release, including maintainer-run Python tests;
phase 4.3 owned idle maintenance and immutable manager policy binding are
implemented and validated, including maintainer-run Python tests.
Phase 4.4 optional oldest-idle capacity eviction is implemented and validated,
including maintainer-run Python tests.
Phase 4.5 adds public-API workflow regressions for large inventories, ordered roots,
filtered revisits, and concurrent runs. Its caller-loop bridge correction and
regressions are validated, including maintainer-run Python tests.
Phase 5.1 automatic run finalization and uniform invocation results are implemented
and validated, including maintainer-run Python tests. Phase 5.2 cleanup accessors
and correlated logging are implemented and validated, including maintainer-run
Python tests. Phase 5.3.1 shared shutdown admission and phase 5.3.2 manager-owned
bounded draining are implemented and validated, including maintainer-run Python
tests. Phase 5.3.3 high-level shutdown APIs and the separate shutdown timeout are
implemented and validated, including maintainer-run Python tests.
Phase 5.4 Python context exit and shared shutdown INFO summaries are implemented
and validated, including maintainer-run Python tests.
Phase 5.5 application-owned interruption examples and subprocess regressions
are implemented and validated, including maintainer-run Python tests.

Phase 5.6 integrated lifecycle acceptance coverage and documentation review are
implemented and validated, including maintainer-run Python tests.

Phase 6 final guide, migration, and binding review is complete, including local
release-readiness validation. All implementation phases are complete.

This record extends the execution-policy baseline's implemented
[#174 deadline cleanup](execution-policy-baseline.md#async-deadline-revision-for-174)
and [#177 managed opening](execution-policy-baseline.md#initial-connection-attempt-contract-for-177).
The lifetime policy is internal. Public settings and managed connection access
are sufficient; no public connection-lifetime policy trait is introduced.

## Scope and ownership

One high-level single-task or ordered task-list invocation creates one run scope.
All selected hosts, root tasks, retries, checks, verification, and nested subtasks
belong to that scope. Filtered runtime views share the connection manager and
shutdown state, but concurrent invocations have distinct run identifiers.

Run ownership permits reuse between tasks; it does not prevent idle eviction.
An active usage lease protects one connection instance used by one task-host
execution. A queued host holds no lease. A task without a connection holds none.
Acquire a lease atomically with accepting an eligible opened or cached instance.
Hold it throughout checks, attempts, retry waits, and verification, including
periods when no commands are sent. Release it when that task-host execution ends.
An opening operation has separate protected ownership before a lease exists.

Nested execution carries the run identifier and acquires usage for the connection
it actually uses. Parent and child lifetimes must not create a lease wait on
themselves. Neither run ownership nor a lease holds the connection's command mutex
for the entire task tree. Fresh-session verification explicitly transfers the
requesting execution's usage to the replacement generation.

Connections may be shared by concurrent runs when eligible. Finishing one run
removes only its ownership. Default finalization never closes an instance still
owned by another active run or used by an active operation. When the remaining
owners finish, their finalization is responsible for closure. Within a live run,
zero usage leases makes a connection eligible for idle eviction despite ownership.

## Settings and reuse

Settings belong to `CoreConfig`, with matching Rust builders, Python
`CoreConfig` constructor/getters, and serialized configuration. Phase 4.1
implements storage, validation, and settings preservation. Phase 4.3 applies idle
expiry through manager-owned maintenance. Phase 4.4 applies oldest-idle capacity
eviction independently of that timeout. Phase 5.1 applies run finalization:

| Key | Default | Meaning |
| --- | --- | --- |
| `core.connection_idle_timeout` | `null` (disabled) | Optional idle expiry after final usage release. |
| `core.max_idle_connections` | `null` (no count limit) | Optional maximum retained idle instances per shared manager. |
| `core.reuse_connections_across_runs` | `false` | Retain eligible sessions after normal run completion, subject to idle expiry and any configured count limit. |

Idle expiry is disabled by default so eligible connections can be reused across
roots despite slow authentication, low worker counts, or intervening tasks on
different host subsets. No idle count limit applies by default either, avoiding
capacity-driven reconnects for large campus inventories. These defaults do not
disable cleanup: with cross-run reuse disabled, normal finalization automatically
attempts to close remaining eligible connections on success, failed results, and
execution errors. Active concurrent users remain protected, and closure failures
remain visible. Connection health and parameter matching still govern reuse.

Operators can opt into a positive idle timeout (for example, 120 seconds) or a
count limit for session or memory constraints. A configured timeout can expire
between roots; a configured count limit can evict idle instances sooner. The count
limit is independent of runner worker count and excludes active/opening connections.

Rust uses `Option<Duration>` for idle timeout and defaults to `None`. Python uses
`float | None` and defaults to `None`; serialized settings default to null. Omission
or explicit null/None disables idle expiry and starts no idle timer. A supplied
duration must be positive; Python and serialized settings accept positive finite
seconds, including fractions. Reject zero, negative, nonfinite, underflow, and
clock-unrepresentable durations. Zero is not equivalent to null/None.
Capacity accepts an optional nonnegative integer: omission or null means
no count limit, zero disables idle retention, and a positive value enables capacity
eviction. Rust uses `Option<usize>` and Python uses `int | None` for capacity.
The reuse setting is boolean. Cross-run reuse remains opt-in and requires a
positive idle timeout to bound retention beyond a run; reject enabling it with a
disabled timeout. Configured runtime constructors bind the shared manager's policy;
legacy infallible construction paths bind before execution. Direct pool acquisition
binds defaults unless explicitly configured first. Once bound, settings are immutable;
filtered views share them and switching runners preserves them. Conflicting settings
for an injected shared manager are rejected rather than silently changing another
runtime's policy. Idle-managed session reuse requires the opening Tokio runtime;
maintenance survives its teardown but runtime-dependent backend completion does not
become guaranteed. Python applications must keep backend-required loops alive.

The idle timeout is distinct from `runner.connection_timeout` (opening an
instance), `task_timeout` (task-host execution), and `runner.cleanup_timeout`
(bounded observation of cleanup). The current #177 contract makes cleanup
observation configurable, with a five-second default; #178 does not restore a
fixed five-second maximum or reset an interrupted task's cumulative budget.

## Idle transitions and ordered scheduling

Idle metadata starts only after the final active usage lease and admitted
operation are released. Phase 4.2 records this timestamp even with expiry disabled;
recording metadata does not start a timer or trigger closure. Repeated revocation
and changes to run ownership do not restart the idle interval. Opening,
actively leased, and closing instances never enter the idle pool. Reacquisition
invalidates the pending expiry. Expiry and acquisition must serialize and recheck
instance generation, usage, and idle epoch before selecting an action. When a
count limit is configured, capacity eviction selects the oldest eligible idle
instance. Active leases never count
against idle capacity and are never evicted to satisfy it.

Capacity counts reusable idle intervals only. An instance stops counting when
retirement is selected, before backend closure completes; failed/unconfirmed
retirement remains fenced and excluded from idle capacity. This limit does not
bound active connections, closing backends, or total open sessions. Shared count
checks and idle removal serialize with acquisition to avoid extra eviction after
concurrent reuse. Expiry selection runs before capacity selection. A busy oldest
key defers capacity selection instead of evicting younger idle instances; expiry
on unrelated keys continues. Zero requests retirement after final usage release,
without an idle waiting interval. With both timeout and count limit disabled,
no maintenance service starts; a configured count alone starts the owned service.

Keep built-in root ordering: all eligible hosts finish one root before the next
root starts. With an explicitly configured 120-second idle timeout, 50 hosts,
10 workers, and two minutes per host, an early host's
connection remains protected for its two-minute task. It becomes idle afterward
and can expire 120 seconds later while other batches execute. That host reconnects
for the next root. Ten subsecond command roots reuse eligible sessions if gaps
and capacity allow it. Slow opening on other hosts can lengthen those gaps;
opening itself is never subject to idle expiry.
With the default disabled timeout and no count limit, unused healthy connections
remain eligible for later roots until run finalization rather than expiring
during other worker batches.

When enabled, expiry runs while unrelated hosts execute; checking expiry only on the next
acquisition is insufficient. A manager-owned maintenance service must survive
individual invocations when cross-run reuse is enabled. Temporary synchronous
Tokio runtimes cannot own its only timer. The service needs an explicit stop path
and must not keep an otherwise unreferenced manager alive indefinitely.
Runtime-affine backends may be retained across runs only with a runtime that
outlives those runs. Unsupported cross-runtime retention must fail clearly;
never retain a session whose required event loop has already been shut down.

## Managed access and instance replacement

Replace managed task contexts' exposed raw connection `Arc` with a managed
handle. Its clones share the execution's authorization. When execution ends,
invalidate that authorization; later access through an escaped handle fails with
an expired-access error. An operation already admitted through the handle keeps
its own tracked usage until it ends. Detached operations therefore cannot become
invisible to cleanup. The synchronous closure accessor remains available; async
access uses a guard that retains operation usage. Neither exposes a clonable raw
connection `Arc`. Apply the same rules to blocking and Python connection access.

Audit public manager `get`, `insert`, `get_or_create`, open, and close helpers:
they must use tracked handles/entries or explicit unmanaged ownership isolated
from the managed cache. Do not leave a compatibility path that bypasses tracking.
This is a source-breaking change; document accessor and custom resolver migration.

The phase-two implementation uses `Inventory::managed_connections()` for built-in
execution and leaves `Inventory::connections()` as an isolated unmanaged cache.
Both share factory configuration and aggregate counters. Legacy custom resolvers
can use compatibility lease methods, but retain responsibility for raw references
outside Genja; they cannot access sessions in the built-in managed cache. A
`ConnectionRun` is created per runtime resolver and cloned across roots/subtasks.
Task-host execution owns a `ConnectionLease`; contexts receive revocable handles.
Python receives a managed `TaskConnection` with command, identity, and liveness
methods rather than the plugin object. Standalone raw-context constructors are
explicit unmanaged adapters, separate from high-level execution lease ownership.

Reuse requires the same host/plugin key, matching resolved connection parameters,
a healthy instance, and a reusable lifecycle state. Compare parameters without
logging credentials. On mismatch or unhealthy state, retire the old generation
and reopen through #177. Verification retains its separate replacement attempts.
Replacement invalidates the requesting execution's old access, waits for its
admitted operations, and does not close an instance leased by unrelated work.
Waits respect the requesting task's deadline; other keys continue independently.

Timeout invalidation immediately bars new acquisitions. Release the timed-out
future's usage before requesting close, but retain protection for other admitted
operations or concurrent executions. If these prevent closure within the existing
cleanup budget, report unconfirmed cleanup and retain the host safety guard.
No deadline permits closing underneath another active operation.

## Cleanup, reporting, and shutdown

The first retirement reason is recorded with the usage transition that bars new
admissions. Maintenance can mark a generation retiring before publishing its close
record; concurrent finalization or timeout requests preserve that selected reason
even if they publish the shared close record first. A controlled publication-gap
regression exercises both observers against expiry and capacity selection.
The follow-up passes workspace Rust tests, clippy, formatting, the base-crate
build, binding/type checks, Python lint, and the guide build. The maintainer
confirmed both `pdm run test` and `pdm run test-rust` pass on Python 3.10 and
3.14. The Rust-test wrapper supplies a version/base-interpreter signature to
invalidate PyO3 configuration when an existing virtualenv changes interpreters.
Remote CI validation remains pending.

Use one close operation and shared completion record per instance, regardless of
whether timeout, eviction, replacement, finalization, or shutdown requests it.
Closing and failed/unconfirmed cleanup remain unavailable for reuse. Do not retry
close automatically or reopen the key until safety is established. Late completion
must never mutate a newer generation. A successful local close is not evidence
that remote activity stopped.

Phase 3.1 implements `ConnectionCloseError`; `Connection::close` and the dynamic
plugin close interface return `Result<ConnectionKey, ConnectionCloseError>`.
All in-repository adapters use this contract; dynamic plugins require rebuilding.
Python close requires a `genja.connection.ConnectionKey` instance on success,
returned synchronously or through an awaitable. The bridge checks the instance
type before converting it to Rust. Synchronous/awaited exceptions, dictionaries,
`None`, and other invalid returns become close errors, preserving traceback and
causes. Both APIs therefore require explicit connection identity on success;
there is no implicit successful close through a missing return value.
Factory placeholders have no active session to close. Manager identity determines
which instance closes; a plugin-returned key cannot select another cache entry.

Opening cleanup retains a typed close error in `ConnectionOpenError::cleanup_error`
without replacing the original opening diagnostic. A close error prevents another
opening attempt and keeps the key fenced. Managed retirement records the error,
reports unsuccessful closure, and bars reuse or replacement of that generation.
Raw manager close helpers return errors but retain their explicit unmanaged
ownership contract.

Phase 3.2 uses one shared close record for opening cleanup and each retiring
managed generation. `ConnectionCloseHandle` is a read-only observer; a custom
resolver's owned worker holds `ConnectionCloseOperation` completion authority.
Dropping an unfinished operation publishes unconfirmed cleanup without attempting
another backend call. Multiple requests retain the first retirement reason and
observe the same terminal record. A dropped or timed-out observer never cancels
the worker. Failed or panicking close keeps the instance unavailable.

Snapshots distinguish requested/returned/successful closure, pending work,
deferred active usage, and pending per-key lifecycle ownership, with a safe error
diagnostic. An old generation can be closed while replacement still owns the key;
its close alone cannot confirm completion of that replacement. Metadata contains
inventory host/plugin identity and an optional managed generation, never resolved
credentials. Close elapsed time freezes at completion; task cleanup budgets keep
their separate cumulative observation counters.

Initial opening records this snapshot at `execution_metadata.connection.cleanup.close`.
Existing setup, timeout, and failed fresh-session result details expose available
snapshots at `connection_close`; fresh-session setup preserves typed errors through
`GenjaError::ConnectionSetup`. A failed retirement ends verification immediately
without spending further replacement attempts. The original opening or task
failure stays primary. `connection_close_observed` consistently means the backend
returned, including an error; success is a separate fact. Failed/unconfirmed
operations emit one WARN per shared record, rather than per waiter. These are
execution diagnostics. Phase 5.1 also includes them in invocation cleanup reports.

Normal high-level invocations always finalize after success, failed results, or
execution errors. Finalization drops run ownership, requests eligible closes,
and observes them before returning. Observe ordinary run cleanup for at most one
`runner.cleanup_timeout` interval, starting at finalization; initiate independent
closes concurrently with bounded concurrency rather than multiplying the wait by
host count. Join existing timeout cleanup within its remaining task-host budget;
normal finalization grants it no new budget. Capacity/idle close failures are
recorded by the manager and included in the affected runs' cleanup reports.

Define a public cleanup report containing instance host/plugin identity, reason,
close-requested, close-returned, close-success, deferred-active-use, elapsed
observation, and optional error. Never include resolved credentials. Cleanup
reporting does not add fields to individual host outcomes or change their status.
Failed or unconfirmed cleanup produces a
typed run-cleanup error carrying the report, any collected task results, and the
original execution error when present. Preserve original failed host results;
do not rewrite them as cleanup failures. Python exposes the same report and
partial results, preserving the original execution exception as the cause.
Explicit shutdown returns the report, including active work it could not drain.

### Cleanup summaries, accessors, and logs

All high-level single-task and task-list calls return `RunResults`. Rust exposes
`task_results()` and `cleanup()`; Python exposes read-only `task_results` and
`cleanup` properties. The root collection has one entry for a single task and
may be empty for a list. JSON uses the same outer `task_results`/`cleanup` shape.
Execution or unsuccessful required cleanup produces `GenjaError::Run` in Rust
and `RunError` in Python, preserving collected roots and the original error.
Preflight errors retain their existing error path. Custom Rust runners can attach
partial roots through `GenjaError::with_partial_task_results`.
`RunResults::cleanup_summary()` returns a typed `RunCleanupSummary`; Python
`cleanup_summary()` returns a dictionary. Both contain `run_id`, `total`, `closed`,
`failed`, `unconfirmed`, `deferred`, `shared`, `retained`, and `elapsed_seconds`.
Rust `cleanup_details()` borrows the existing entry slice; Python returns
independent entry dictionaries. Both derive solely from the final snapshot.
These accessors do not change the serialized invocation/report shape.
Do not duplicate the same cleanup report on every root or store it in a shared
mutable "last report" slot that concurrent runs could overwrite.

Keep task execution summaries and host outcomes separate from cleanup summaries.
Cleanup counts connection instances, not hosts. Summaries include closed, failed,
unconfirmed, deferred due to active usage, intentionally retained for cross-run
reuse, and elapsed observation time. Each instance has one final disposition in
the invocation snapshot; a returned close error is failed, a close still running
is unconfirmed, and a close waiting for active usage is deferred. Details identify
the instance's host/plugin, reason, and evidence. Late completion does not rewrite
an already returned report. Preserve original execution errors and partial results
alongside the same cleanup report when finalization fails.

Emit one INFO summary through the existing logging system after run finalization,
after the task summaries, including a run identifier for concurrent-run correlation.
Emit a summary even when there were no connections to close. Illustrative message:

```text
finished run cleanup: run_id=42 total=100 closed=98 failed=1 unconfirmed=0 deferred=1 shared=0 retained=0 elapsed_seconds=0.450000
```

Log failed, unconfirmed, or deferred required cleanup at WARN with host/plugin
identity, run identity, and fixed diagnostic labels. Backend error text stays in
the structured close evidence rather than being copied into cleanup logs.
Normal sharing with another active run and explicit
cross-run retention are separate from failures; their counts belong in the summary
and their routine details may use DEBUG. Logging must not expose credentials.
The summary is emitted once for the whole task-list invocation, not per root or
host outcome, and agrees with the structured report at that observation boundary.
Current-behavior guides and API docs must show both log output and programmatic
access once the API is implemented.

Phase 5.2 emits correlated logs at the high-level observation boundary after
initial-opening evidence has been attached, for both success and run errors.
Drop-triggered cleanup does not observe a complete high-level report and emits
no invocation completion summary. Instance-owned close warnings remain separate
from correlated invocation warnings; they also use fixed labels. Summary elapsed
seconds are rounded to six decimal places in logs only.
The Python bridge caches logger objects without effective levels, so logging
configuration changes apply to later records without resetting an internal cache.

Provide `shutdown`/`shutdown_async` in both Rust and Python, plus synchronous
and asynchronous Python context managers. Shutdown is manager-wide, idempotent, rejects
new runs/acquisitions, stops idle maintenance, and closes retained idle instances.
It waits for existing usage only within one shutdown observation interval; remaining
work stays protected and schedules closure on final usage release. Repeated calls
observe shared close records rather than issuing another close. A filtered view's
shutdown affects its shared manager and must be documented accordingly.

The public shutdown methods belong to `Genja`, separately from invocation results.
`core.shutdown_timeout` is a positive finite duration with a 30-second built-in
default, serialized as numeric seconds. It is independent of
`runner.cleanup_timeout`. Rust exposes `shutdown_with_timeout` and
`shutdown_with_timeout_async`; Python accepts keyword-only `timeout=` on both
methods. Per-call overrides take precedence over configured settings, but only
the first request supplies the shared manager deadline. Later calls cannot
extend it, refresh the frozen report, or repeat backend closure.

Rust returns `Result<ConnectionShutdownReport, GenjaError>`; Python returns an
independent dictionary with the same report fields. Unsuccessful observation
returns the report, including pending work and failed-close evidence; invalid
arguments and observer initialization failures use the ordinary API error path.
Python `timeout=None` selects the configured interval, not an unlimited wait.
`CoreConfig(shutdown_timeout=None)` selects the built-in default; settings-file
`null` and zero are invalid. Both synchronous APIs reject their active async
runtime/loop context so they cannot block its work; use async shutdown there.
Python releases the GIL while synchronous observation waits. Its async wrapper
is a Python coroutine, entering the native bridge only when awaited. Cancelling
an observer does not cancel already-started manager-owned shutdown.

Phase 5.3.2 implements the low-level `ManagedConnectionPool::request_shutdown`
operation. One manager-owned observer stops admission and maintenance, retires
current generations, tracks already-admitted opening workers through actual
cleanup, and observes local work within one absolute deadline. Repeated requests
share the first operation and snapshot. `ConnectionShutdownReport` has
`shutdown_id`, connection `entries`, `pending_tasks`, `pending_openings`, and
`elapsed_seconds`; it is separate from invocation `RunResults` and does not add
fields to host outcomes. Existing close reasons and cleanup budgets are preserved.
Its identifier describes the shutdown operation, rather than an individual run.

Task-host admission guards span the core execution path even without connections.
Actual blocking workers and Python coroutine completion tokens retain guards
after waiter cancellation; ordinary context clones retain only weak access.
Queued task trees receive `manager_shutdown` skips. Retry and verification waits
observe the admission stop, and required verification cannot report a fresh
session after shutdown prevents it. This coordinator drains admitted work
naturally; forced task cancellation and application-owned interruption handling
remain separate from low-level draining.

Python context exit always attempts cleanup. With an active body exception,
preserve that exception and attach cleanup diagnostics; do not suppress it or
replace it. Without a body exception, failed cleanup raises a cleanup error.
The single manager-owned shutdown observer emits one INFO summary through
`genja::cleanup` before publishing its final report. It includes `shutdown_id`,
`total`, `closed`, `failed`, `unconfirmed`, `deferred`, `pending_tasks`,
`pending_openings`, and `elapsed_seconds` rounded to six places in the log.
It logs empty and incomplete reports, independently of caller cancellation.
Repeated explicit shutdown, context exit, filtered views, and low-level observers
share that message without repeating it. Initialization failure has no final
report or completion summary. Parameters and backend error text are excluded;
existing close warnings retain their separate per-operation meaning.
Phase 5.4 implements `Genja.__enter__`/`__exit__` and
`__aenter__`/`__aexit__`. Entry returns the same Python object, rejects stopped
managers, and rejects synchronous entry inside an asyncio loop. Entry reserves no
task work or connection lease. Contexts are manager owners, not reference-counted
nested scopes: an inner scope or filtered view shuts down the same manager.
Exit uses `core.shutdown_timeout` and the existing first-request deadline; an
earlier explicit shutdown override remains authoritative.

`genja.CleanupError`, implemented in the typed pure-Python `genja.lifecycle`
module, exposes `shutdown_report` and `cleanup_error`. Direct shutdown keeps its
report-returning contract. Normal incomplete context exit raises this error;
observer initialization failures preserve their API exception as its cause.
With an active body exception, exit attaches `genja_shutdown_report` and
`genja_cleanup_error`, returning false so the original object, cause, and partial
run results remain primary. Diagnostic attributes work on Python 3.10; Python
3.11+ also receives an exception note for incomplete cleanup. Rejected attribute
or note attachment emits a fixed warning without replacing the original error.
Exception identity is preserved at context exit. Python 3.10's task result
retrieval can reconstruct `CancelledError`, linking the annotated original through
`__context__`; guides and regressions distinguish that asyncio task boundary
from Genja context exit rather than assuming cancellation messages or attributes
are copied onto the replacement.

Async exit owns one shielded Python observer task. Further owner cancellation
does not cancel this observer or restart the manager deadline. It completes
bounded observation before re-propagating the original body exception. If
cancellation first arrives during normal exit, its first exception is preserved
and re-raised with diagnostics after observation. Application-owned signals,
event-loop teardown, and forced process termination remain separate concerns.
Dropping an invocation releases ownership and schedules eligible cleanup; only an
explicitly awaited finalization can report observed completion. `Drop` must not
block, start a nested runtime, or promise cleanup after interpreter/runtime exit.

## Graceful interruption and process termination

The Python bridge registers an `atexit` fence before interpreter object teardown.
Late backend-close and cancellation callbacks and Python log forwarding check
the process-wide fence before attachment and again after obtaining the GIL.
Unavailable interpreter attachment also refuses cleanup. A refused close returns
a Rust close error, without calling Python or confirming local closure; existing
frozen reports remain unchanged. This is an exit-safety boundary, not a drain or
cleanup guarantee. Core-dump evidence on CPython 3.14 located the unfenced close
worker in `PyObject_VectorcallMethod` while the main thread deleted the interpreter.
Subprocess regressions cover pending/cancelled bodies and deterministic late
cleanup after the fence. The maintainer confirmed repeated `pdm run test` runs
pass on Python 3.14.10. Binding build/type checks, Python lint, stub/docstring
checks, Rust formatting/clippy, and the guide build pass. The maintainer also
confirmed `pdm run test-rust` passes on Python 3.14.10 after the test wrapper
adds the selected interpreter's library directory to Linux's runtime search
path. The Python 3.14 CI matrix remains pending.

Explicit shutdown is the primary cleanup path for an interrupted application;
`Drop` is a best-effort fallback. Provide Rust and Python examples for normal
completion, failed runs, Ctrl-C, service termination, and async cancellation.
The library must not install process-wide signal handlers on construction or
import. Rust applications can await Ctrl-C (and SIGTERM on supported platforms)
through their chosen signal framework, then invoke `shutdown_async`. Python
applications use `try`/`finally`, context managers, and `shutdown`/`shutdown_async`; document
`KeyboardInterrupt`, `asyncio.CancelledError`, and application-owned SIGTERM
handling. Platform and event-loop limitations must be explicit.

On a shutdown request, atomically reject new invocations and stop admission of
queued hosts, later roots, subtasks, retries, and connection attempts in existing
invocations. Carry shutdown state to all runtime views and runners. Work that has
already started is accounted for separately from queued work. Default shutdown
drains admitted task work naturally; it does not automatically cancel every task
body. Applications can explicitly abort/cancel invocation waiters, observing
actual task/command completion separately from waiter cancellation. Preserve
#174/#177 completion evidence and host safety rules. A shutdown request never
proves that local or remote work stopped.
Blocking bodies and uncooperative Python work cannot be forcibly terminated;
retain their usage until completion is observed and report unfinished work.

The existing shutdown observation interval is a total bound, including time spent
draining or cancelling active work and observing close operations. Do not grant
each host or shutdown stage another interval. Reuse existing close operations and
remaining timeout budgets. Keep connections protected while active work remains;
request closure on final usage release, and report deferred/unconfirmed cleanup
when the caller's budget expires. Explicitly owned cleanup work must survive
cancellation of a run waiter long enough for shutdown to observe it. Temporary
runtime teardown must not turn bounded shutdown into an unbounded wait.

Python exceptional exit must attempt cleanup even after coroutine cancellation;
use cancellation-safe ownership and bounded observation rather than relying on an
already-cancelled run future. Preserve `KeyboardInterrupt`/`CancelledError` and
attach cleanup diagnostics. Repeated shutdown requests are idempotent. Document
that a second forced interrupt can abandon cleanup; process signal escalation
belongs to the application, not an implicit library handler.

No cleanup is guaranteed after SIGKILL, process abort, fatal crashes, power loss,
or immediate process exit. Rust unwinding may run destructors on the unwound
stack but cannot guarantee completed asynchronous cleanup. OS resource release
does not prove remote device work stopped or session state was cleaned up.
An idle timer also stops when the process dies, so it is not crash recovery.
Document device-side session timeouts as a separate operational safeguard.

Phase 5.5 keeps interruption policy in runnable examples rather than introducing
a built-in Genja application wrapper. Rust `run_application` registers signals
before invocation startup, retains the spawned invocation while observing shutdown,
and propagates execution errors after attempting cleanup. It handles Unix SIGINT
and SIGTERM and Windows console Ctrl-C. An additional interrupt during observation
chooses immediate process exit. The standalone runtime uses non-waiting teardown
after observation so blocking-worker joins do not silently extend the interval.
Tokio's Unix signal machinery is not restored to default by dropping a listener;
the application owns that limitation and escalation policy.

The Python 3.10+ standalone helper owns its loop on the main thread. It installs
application handlers only when called, translates Unix SIGTERM to the
`KeyboardInterrupt` flow at an event-loop callback boundary, and uses
`try`/`except`/`finally` to observe shutdown
on the same loop. It preserves an execution exception or cancellation and attaches
shutdown diagnostics, retaining that original if observer initialization fails.
Its `ExitStack` restores handlers and closes its loop even after a further
interrupt. At a completed observation boundary it cancels any remaining invocation
waiter without an unbounded gather of uncooperative work. The helper deliberately
chooses process exit after its interval; incomplete reports remain incomplete.
Existing async applications use their own loop and the phase-5.4 context exit or
explicit shutdown instead. Framework teardown, including `asyncio.run()` waiting
for cancellation-ignoring coroutines, can exceed Genja's observation interval.
Windows console signals and service/process termination have distinct semantics;
Unix subprocess signal regressions do not claim Windows service-stop coverage.
The Python example also provides `run_application_async` for caller-owned loops.
It uses `async with runtime`, returning `(RunResults, shutdown_report)` only
after successful context exit; a public shutdown call retrieves the already
frozen report without another close, interval, or INFO summary. Normal incomplete
exit raises `CleanupError`; body errors and cancellation retain the existing
context diagnostics. It neither installs signal handlers nor creates/closes a
loop. The standalone helper keeps its explicit report-returning behavior.
The runnable demos set `core.shutdown_timeout` to five seconds while their local
task takes two minutes, making incomplete-report observation quick to exercise.
This example override does not change the built-in 30-second shutdown default.

## Implementation phases and validation

1. Establish this contract and core invariants (complete).
2. Add generation-aware entries, run identity, and managed task/operation leases
   (implemented and validated, including maintainer-run Python tests).
3. Unify fallible closure, invalidation, timeout cleanup, and fresh replacement.
   - 3.1: fallible core/plugin close APIs, Python error preservation, adapter and
     implementation migration (implemented and validated).
   - 3.2: shared lifecycle close outcomes and structured diagnostics integration
     (implemented and validated, including maintainer-run Python tests).
   - 3.3: broader lifecycle regression coverage and documentation review
     (implemented and validated, including maintainer-run Python tests).
4. Add settings, idle expiry, optional independent capacity, and maintenance ownership.
   - 4.1: Rust/Python settings, strict JSON/YAML validation, defaults, and settings
     preservation (implemented and validated, including maintainer-run Python tests).
   - 4.2: idle timestamps and atomic eligibility transitions after final usage release
     (implemented and validated, including maintainer-run Python tests).
   - 4.3: owned maintenance service, expiry scheduling, and lifecycle-safe retirement.
     Implemented and validated, including maintainer-run Python tests.
     Idle-managed reuse requires the opening
     Tokio runtime; runtime-dependent completion after its teardown is not guaranteed.
   - 4.4: optional capacity with oldest-idle eviction, independent of worker count.
     Implemented and validated, including maintainer-run Python tests.
   - 4.5: integration regressions for concurrent usage, expiry/capacity races,
     large inventories, and disabled defaults.
     Implemented and validated, including maintainer-run Python tests.
     Public-API Rust tests live under
     `genja/tests/`; Python workflow tests live under `python/tests/`.
5. Integrate normal finalization, graceful interruption, explicit shutdown, and
   Python context exit.
   - 5.1: default run finalization, uniform `RunResults`, partial execution results,
     bounded close workers, and drop-triggered cleanup. Implemented and validated,
     including maintainer-run Python tests.
   - 5.2: structured cleanup summaries/details and correlated summary logging.
     Implemented and validated, including maintainer-run Python tests.
   - 5.3: explicit shutdown and active-work draining.
     - 5.3.1: shared admission stop and atomic run/lease registration. Implemented
       and validated. Low-level admission control does not close sessions
       or stop already admitted task execution.
     - 5.3.2: bounded drain and close observation, maintenance stop, in-flight
       opening accounting, and execution-coordinator admission boundaries.
       Implemented and validated, including maintainer-run Python tests.
     - 5.3.3: public Rust/Python shutdown integration, regressions, and guides.
       Implemented and validated, including maintainer-run Python tests.
   - 5.4: Python synchronous/asynchronous context management and shared shutdown
     INFO summaries. Implemented and validated, including maintainer-run Python tests.
   - 5.5: graceful interruption and process-termination documentation, runnable
     application helpers, and subprocess regressions. Implemented and validated,
     including maintainer-run Python suites.
   - 5.6: end-to-end lifecycle regressions and documentation review. Integrated
     workflows and the API/documentation audit are implemented and validated,
     including maintainer-run Python suites.
6. Complete guides, migration notes, bindings/stubs, and release validation.
   Complete, including local release-readiness checks and the maintainer-confirmed
   phase 5.6 suites against the same implementation.

Use controlled barriers and a controllable monotonic clock for lifecycle races.
Cover short roots, nested subtasks, retained handles, long silent tasks, slow
authentication, host revisits, and 50 hosts with 10 workers. Assert unchanged root
ordering and idle capacity when worker count changes. Cover idle expiry during
unrelated work, acquisition racing expiry, parameter changes, and independent keys.
With default settings, verify that a task list over more than 64 hosts retains and
reuses all eligible connections, including after gaps exceeding 120 seconds and
intervening roots on other host subsets, then attempts cleanup at run completion.
Verify omitted/null/None idle timeouts start no timer, zero is rejected, and an
explicit positive timeout enables expiry. Validate that enabling cross-run reuse
requires a positive timeout. Separately cover omitted/null, zero, and positive count
limits, including oldest-idle eviction only when a count limit is configured.
Exercise concurrent runs and filtered views, verification during shared usage,
timeouts during opening/access/replacement, dropped callers, late completion,
failed/blocked/panicking close, and repeated shutdown/context exit after exceptions.
Assert one close per instance and preservation of original failures/partial results.
Test shutdown admission races, cancellation during opening/command execution,
Python cancellation acknowledgement and suppression, blocking work beyond the
shutdown budget, repeated shutdown requests, and original-exception preservation.
Use subprocess tests for application-owned Ctrl-C/SIGTERM handling so test-runner
signal state is unaffected. Assert the total observation bound, no new queued work,
and truthful reporting of incomplete cleanup. Forced-termination tests must not
assert that destructors or plugin close callbacks ran.
Capture logs to verify one cleanup summary per invocation, including task lists
and empty cleanup, and agreement with structured counts/details. Cover multiple
plugins on one host, concurrent-run correlation, retained versus deferred entries,
failure/timeout diagnostics, credential redaction, unchanged host outcomes, and
access to reports on successful as well as failed runs.

Run repository Rust tests excluding `genja-core-python`, the no-default-features
check, formatting, and clippy. Run Python lint, typecheck, and check-stubs when
bindings change. A maintainer runs `pdm run test` and `pdm run test-rust` outside
the harness. Update current-behavior guides and breaking migration changelog
entries as behavior lands; do not publish proposed settings as working features.

### Phase-two validation evidence

- `genja-core/tests/connection_leases.rs`: shared generations with independent
  authorization, mutex waiters and cancellation, external-work guards, parameter
  invalidation, replacement with concurrent users, raw-cache isolation, close
  panic quarantine, and caller-drop cleanup during fresh opening.
- `genja/src/lib.rs`: ordered roots and nested subtasks reuse generations with one
  run owner in serial/threaded execution; retained handles expire and a canceled
  invocation retains admitted usage while its blocking body continues.
- `genja-core-python/python/tests/test_managed_connections.py`: expired Python
  task handles and exclusive command operations across concurrent invocations.
  Maintainer execution passed under the repository's test policy.
- Python type fixtures cover blocking and async managed command access. Existing
  workspace tests cover retry, deadline, fresh verification, and runner ordering.

### Phase-3.1 validation evidence

- `genja-core/tests/connection_attempt_policy.rs`: a close error preserves the
  original opening error, prevents retry, and fences the key for later callers.
- `genja-core/tests/connection_leases.rs`: failed retirement retains its diagnostic,
  refuses reuse/replacement, and issues one close. Raw close helpers return errors;
  bulk cleanup attempts every selected entry despite failures.
- `genja-plugin-manager/src/connection_factory.rs`: the plugin adapter preserves
  typed close failure and does not mark a failed close as successful disconnection.
- `genja-core-python/src/plugin_manager.rs`: bridge tests cover synchronous and
  awaited key-instance success, rejection of dictionaries, `None`, and invalid returns,
  exceptions with traceback and
  chained causes, missing instances, and factory placeholders. Maintainer-run
  `pdm run test` and `pdm run test-rust` passed after phase 3.2.
- Workspace Rust tests, base-crate build without optional features, formatting,
  clippy, Python lint/type/API-documentation checks, and the documentation build
  validate the stage. Shared close records and execution diagnostics land in phase 3.2.

### Phase-3.2 validation evidence

- `connection_close.rs`: observer cancellation, immutable terminal completion,
  failed versus unconfirmed cleanup, and no-instance observations.
- `connection_leases.rs`: shared terminal snapshots, active-use deferral, failed
  and panicking close, identity without credentials, and old-generation closure
  while an abandoned replacement still owns the lifecycle gate.
- `connection_attempt_policy.rs`: primary opening failure and typed close error
  agree with serialized cleanup snapshots; failed cleanup prevents retry.
- Task deadline tests preserve timeout failures while distinguishing returned
  close errors, and stop fresh-session attempts after unsafe retirement.
- Python tests cover sync/async close failures and invalid returns in structured
  results while preserving original opening diagnostics and traceback/causes.
  Maintainer-run `pdm run test` and `pdm run test-rust` passed.

### Phase-3.3 validation evidence

- Controlled backend-close barriers cover late success, failure, and panic,
  canceled observers, repeated requests, and acquisition deadlines. One close
  owns each retired instance while unrelated host keys remain usable. A returned
  backend key cannot remove another host's entry, and stale-generation requests
  cannot close a newer instance.
- Unhealthy-session and parameter-change tests retain the first retirement reason
  while later timeout observers join it. Active leases defer closure and failed
  or unconfirmed completion prevents replacement.
- Sixteen concurrent observers receive the same terminal result without lost
  notification. Repeated completion and owner drop preserve the terminal record;
  log capture verifies one failure warning across observers and completion attempts.
- Python tests compare close snapshots in raw and formatted output, retain passed
  outcomes after opening recovery, and check blocked sync/async close with late
  success or error. Backend completion alone does not clear a host safety guard
  or rewrite observations already returned to the caller.
- Normalized `TaskResults` JSON uses snake_case outcome variants (`passed`,
  `passed_with_warnings`, `failed`, `skipped`) in both APIs, including subtasks.
  This makes normalized field access explicit and consistent without changing
  native Rust enum names. Raw JSON retains the native variants. Python result
  readers accept both forms for processor/task-result round trips. Cleanup
  diagnostics retain their fields and values across these output modes.
- Rust format tests cover all four outcomes, nesting, pretty/compact output,
  and original failure/close diagnostics. Python tests and bridge fixtures cover
  default lowercase output, raw native variants, and both accepted input forms.
- Maintainer-run `pdm run test` and `pdm run test-rust` passed against the final
  lifecycle regressions and normalized outcome changes. Workspace Rust tests,
  the no-default-features build, clippy, formatting, Python lint/type/stub checks,
  and the documentation build also pass.

### Phase-4.1 validation evidence

- Rust settings tests cover omitted/null defaults, fractional seconds, independent
  optional counts (including zero and `usize::MAX`), builder resets, serialized
  round trips, strict scalar types, nonfinite YAML values, and cross-run validation.
  File-loader regressions preserve empty YAML defaults and reject multiple documents.
- Python tests cover constructor validation, read-only getters, both file formats,
  runner switching, filtered views, and the platform's maximum unsigned count.
  A type fixture covers settings-module and top-level exports. Maintainer-run
  `pdm run test` and `pdm run test-rust` passed.
- Workspace Rust tests, the no-default-features build, formatting, clippy, Python
  lint/type/stub checks, and the documentation build passed. Settings storage and
  validation do not enable expiry, capacity eviction, or automatic run cleanup.

### Phase-4.2 validation evidence

- Private lease lifecycle tests use a paused monotonic clock to cover slow opening,
  long silent tasks, concurrent run leases, idle reacquisition, independent keys,
  repeated revocation, and run-owner removal without timestamp resets.
- Admitted external work and command mutex waiters delay idle state until actual
  release, including waiter cancellation. Retirement clears idle state and final
  usage release cannot restore it, whether backend close succeeds or fails.
- A barrier-controlled acquisition/final-operation-release race checks that active
  usage never retains an idle timestamp. Each subsequent idle interval advances
  its epoch. No maintenance timer, capacity eviction, or run finalization is enabled.
- Workspace Rust tests, the no-default-features build, formatting, clippy, and the
  documentation build passed. Maintainer-run `pdm run test` and `pdm run test-rust`
  passed against the phase-4.2 implementation. No Python API or stub changes are needed.

### Phase-4.3 validation evidence

- Maintenance tests cover disabled defaults without a service, immutable shared
  policy binding, exact idle deadlines, stale epochs and generations, active leases
  and admitted operations, busy per-key gates, and acquisition racing retirement.
- Real service tests verify expiry during unrelated active work, reopening with a
  new generation, progress after a temporary invocation runtime is destroyed, weak
  pool ownership, stop wakeups, and notifications arriving before the worker waits.
- Failed idle closure remains fenced and later acquisition preserves its original
  error and `idle_expiry` close reason. Cross-runtime reuse fails explicitly.
- The high-level Rust runtime test confirms settings wiring, background closure,
  preservation of the original policy through runner changes, rejection of later
  settings changes, and conflicts when injecting a shared inventory.
- Python regressions cover synchronous and awaited background close success/failure
  after a synchronous invocation, unchanged returned host outcomes, and later setup
  failures retaining the idle close diagnostic. Maintainer-run `pdm run test` and
  `pdm run test-rust` passed.
- Workspace Rust tests, the no-default-features build, formatting, clippy, Python
  lint/type/stub checks, and the documentation build passed. Capacity eviction,
  automatic run finalization, and graceful shutdown remain later work.

### Phase-4.4 validation evidence

- Capacity lifecycle tests retain 80 idle connections under unlimited defaults,
  select oldest idle intervals under positive limits, and protect final command
  usage and mutex waiters with zero capacity. Capacity-only policies run without
  a time-based timeout.
- Shared-count tests cover reacquisition before selection, an acquisition/retirement
  race, revisiting hosts with new idle epochs, and busy oldest lifecycle gates.
  Expiry reduces the count before capacity selection; failed capacity closure
  stays fenced without consuming retained idle capacity or evicting extra sessions.
- High-level Rust tests apply zero capacity with one and four workers. Python
  tests cover positive per-manager capacity across hosts with both worker counts,
  plus synchronous/awaited capacity closure success and failure, preserving
  returned host outcomes and later `idle_capacity` cleanup diagnostics.
- Maintainer-run `pdm run test` and `pdm run test-rust` passed. Workspace Rust tests,
  the no-default-features build, formatting, clippy, Python lint/type/stub checks,
  and the documentation build passed. Broad integration regressions remain phase
  4.5; automatic run finalization and graceful shutdown remain later work.

### Phase-4.5 validation evidence

- `genja/tests/connection_retention.rs` registers a minimal connection plugin
  through public APIs. Its controlled-clock workload runs 50 hosts with 10 workers,
  two-minute task bodies in five batches, and ten subsequent short roots. All roots
  retain their ordering and reuse one generation per host despite long idle gaps
  between batches.
- An 80-host inventory uses serial and threaded runners, visits disjoint filtered
  subsets, waits through two five-minute virtual gaps, and revisits the first
  subset through another runner view. All generations remain reusable under the
  unlimited defaults, with one opening per host and no automatic closure.
- Concurrent invocations through filtered views share a generation while keeping
  separate leases and run ownership. Expiry-only, capacity-only, and combined
  policies retire an unrelated idle host while protecting both active users;
  finishing one invocation does not permit closure beneath the remaining user.
- Python workflow tests cover the 80-host filtered revisit and equivalent
  concurrent-view scenarios for each retention policy. They use session identity
  commands and explicit completion signals rather than timing assumptions.
  The large-inventory test exposed a threaded bridge deadlock without deadlines:
  spawned workers lose PyO3 task-local loop state, and a fallback `asyncio.run()`
  can occupy the same Rust workers required by awaited managed commands. Task
  bodies and async checks use their explicitly captured caller loop regardless
  of deadline state; existing deadline completion signals are preserved. Workflow
  tests assert loop identity and bound invocations to fail instead of hanging.
  A focused regression covers both `check_async()` and `start_async()` with serial
  and threaded runners and no configured deadline. Maintainer reruns passed after
  correcting the bridge scheduling path.
- Existing core regressions exercise stale epoch/generation selection, acquisition
  races, zero/positive/unlimited capacity, combined expiry/capacity selection, and
  failed or unconfirmed cleanup. The workspace suite passes alongside the new
  workflow tests. Base build, formatting, clippy, Python lint/type checks, and the
  documentation build pass. Maintainer-run `pdm run test` and `pdm run test-rust`
  passed against the final workflow regressions and caller-loop bridge correction.
- Automatic run-finalization assertions belong to phase 5; these tests verify
  current retention behavior without claiming end-of-run cleanup is implemented.

### Phase-5.1 validation evidence

- High-level single-task, ordered-list, empty-list, synchronous, and asynchronous
  invocations return `RunResults` after one finalization observation. Default
  closure and explicit cross-run retention have separate workflow assertions.
  Failed host outcomes retain their meaning; fatal processor errors preserve
  completed and partial roots and the original execution error.
- Core finalization regressions cover idempotence, finished-run admission,
  other run owners, retained generations, failed closure, deferred work, and
  existing timeout budgets. Executor tests bound forty blocked callbacks to
  sixteen active workers and verify final usage release after runtime teardown.
  High-level cancellation requests cleanup independently of the dropped waiter.
- Rust workspace tests, base-crate check, formatting, and full workspace clippy
  pass. Python bindings build, type checks, lint, and stub/docstring checks pass;
  the documentation build passes. The maintainer confirmed `pdm run test` and
  `pdm run test-rust` passed after correcting two test migration assumptions.
- Custom runner hooks continue returning their task results to the high-level
  runtime. The breaking migration applies to high-level invocations, with
  migration guidance in `CHANGELOG.md`. Cleanup summary methods and correlated
  logging remain phase 5.2; explicit shutdown, contexts, and interruption remain
  later phases.

### Phase-5.2 validation evidence

- Typed Rust summaries and Python dictionaries count all six dispositions per
  tracked instance, with run identity, total count, and elapsed seconds. Detail
  accessors expose the same frozen entries without changing exported run JSON.
  Tests cover empty reports, multiple instances on one host, error results,
  retained/shared outcomes, and independent Python copies.
- Runtime logging regressions cover one summary per ordered-list invocation,
  empty and concurrent runs, execution failure, and cleanup failure. Counts and
  elapsed seconds agree with the structured report. Correlated warnings retain
  host/plugin identity while backend error text stays in detailed evidence.
  Low-level warnings still emit once per shared close operation.
- Python bridge regressions verify INFO capture after earlier records and
  effective-level changes from WARNING to INFO and back. The bridge caches
  logger objects without stale effective levels.
- Workspace Rust tests, base-crate check, formatting, clippy, Python lint/type
  checks, stub/docstring checks, and documentation build pass. The maintainer
  confirmed `pdm run test` and `pdm run test-rust` passed against the corrected
  logging bridge. Explicit shutdown remains phase 5.3.

### Phase-5.3.2 validation evidence

- Manager-level regressions cover retained sessions, idempotent repeated requests,
  one total observation interval across eight active hosts, immutable late-completion
  reports, failed close fencing, empty shutdown, and existing timeout budgets.
  Interrupted opening ownership remains visible after its caller returns; late
  closure proceeds without changing the earlier report. Shutdown observation and
  final usage release also survive teardown of the invoking runtime for supported
  synchronous backends.
- Runtime regressions cover serial/threaded queued hosts, descendants and later
  roots, retry-wait interruption without another attempt, connection-free blocking
  work after caller cancellation, and weak context handles that do not prolong
  completed work. Existing admission and run-finalization regressions also pass.
- Workspace Rust tests, base-crate check, formatting, full workspace clippy,
  Python binding build/type checks, lint, stub/docstring checks, and documentation
  build pass. The maintainer confirmed `pdm run test` and `pdm run test-rust` passed
  against the shared draining and Python completion-token changes.
- The low-level Rust observer and shutdown report are documented as current
  behavior. High-level Rust and Python `shutdown`/`shutdown_async`
  integration remain phase 5.3.3; context management remains phase 5.4.

### Phase 5.3.3 validation

- High-level Rust synchronous/asynchronous APIs share the manager-owned observer;
  regressions cover filtered views, configured intervals independent of runner
  cleanup, explicit overrides, cancellation, frozen reports after late completion,
  and invalid calls that leave admission open.
- Core setting regressions cover numeric-seconds JSON/YAML round trips, the
  30-second default, and rejection of invalid scalar types and intervals.
- Python workflow regressions cover blocking work while the GIL is released,
  coroutine completion, cancelled shutdown waiters, retained-session closure,
  failed-close reports, repeated requests, and filtered views.
- Workspace Rust tests, the base-crate check, formatting, full workspace clippy,
  Python binding build/type checks, lint, stub/docstring checks, and documentation
  build pass. The maintainer confirmed `pdm run test` and `pdm run test-rust` both
  passed against the high-level shutdown integration.

### Phase 5.4 validation

- Python synchronous and asynchronous contexts return the same runtime and
  observe manager-wide shutdown on exit. Entry rejects stopped managers and
  rejects synchronous use inside a running asyncio loop.
- Workflow regressions cover retained sessions, filtered and nested views,
  repeated exit, failed cleanup, existing `RunError` results, body exception
  identity/cause, restricted diagnostic attributes, and cancelled bodies.
- Cancellation-during-exit regressions retain the first cancellation or original
  body error, observe one bounded report, and keep pending work protected.
  Cleanup-initialization regressions preserve the underlying API error.
  Python 3.10 cancellation regressions verify identity at context exit and
  diagnostic access through the exception chain after task-result reconstruction.
- Shared shutdown logging regressions cover empty, closed, failed, and deferred
  observations, exact report correlation, repeated requests, and exclusion of
  credential/backend text. Python context regressions also assert one INFO
  summary through synchronous/asynchronous exit and cancellation.
- Workspace Rust tests, base-crate check, formatting, full workspace clippy,
  binding build/type checks, lifecycle implementation typing, Python lint,
  stub/docstring checks, and documentation build pass. The maintainer confirmed
  `pdm run test` and `pdm run test-rust` both passed against these changes.

### Phase 5.5 validation

- The runnable Rust helper and its subprocess suite pass actual Unix SIGINT and
  SIGTERM delivery, natural draining before closure, skipped queued hosts,
  pending asynchronous and blocking work, explicit waiter cancellation, original
  run errors, further-interrupt exit, and SIGKILL without cleanup claims.
  The subprocess worker retains task and command usage across external work.
- Python subprocess regressions exercise the runnable helper on normal/failed
  runs, actual Unix signals, pending work, cancellation-ignoring task bodies,
  handler restoration, one correlated shutdown log, further interrupts, and
  forced termination. Import/construction signal state is also checked.
- Async example regressions cover caller-loop execution, retained session closure,
  one summary across cached-report retrieval, `CleanupError`, preserved run
  results and execution causes, and cancellation/repeated cancellation with
  diagnostics. The caller's loop and signal handlers remain owned by the caller.
- Workspace Rust tests, base-crate check, formatting, full workspace clippy,
  binding build/type checks, Python lint, standalone helper typing/lint,
  stub/docstring checks, and documentation build pass. The maintainer confirmed
  `pdm run test` and `pdm run test-rust` both passed, including both Python helper
  variants and the subprocess interruption regressions.

### Phase 5.6 acceptance audit and validation

The acceptance suite combines the public workflows below with the focused race
and failure regressions from earlier phases. No new lifetime API or scheduling
policy is introduced by this audit.

| Acceptance area | Rust coverage | Python coverage |
| --- | --- | --- |
| Disabled maintenance, long root gaps, and inventories above 64 hosts | `connection_retention.rs`: paused-clock batches for 50/80 hosts and ten later roots | `test_connection_lifecycle.py`: 80 hosts, a connection-free gap, and reuse until invocation finalization |
| Cross-run retention, maintenance retirement, fresh generations, and shutdown | `connection_retention.rs`: expiry/capacity revisit workflows in both runners; shutdown closes 80 retained instances | `test_connection_lifecycle.py` and `test_retention_workflows.py`: expiry/capacity revisit and 80-instance shutdown |
| More than one plugin on one host | `connection_retention.rs`: independent generations and two cleanup entries | `test_connection_lifecycle.py`: independent session tokens, per-plugin close calls, and instance counts |
| Concurrent usage and command ownership | `connection_leases.rs`, `connection_retention.rs`, and `shutdown_draining.rs` | `test_managed_connections.py`, `test_retention_workflows.py`, and `test_context_managers.py` |
| Failed/panicking close, partial results, fencing, and observation budgets | `connection_leases.rs`, `connection_run_finalization.rs`, and `connection_shutdown.rs` | `test_connection_plugins.py`, `test_runtime.py`, and `test_context_managers.py` |
| Immutable reports, instance counts, and correlated logs | `connection_cleanup_reporting.rs`, `cleanup_logging.rs`, and `connection_shutdown.rs` | `test_retention_workflows.py`, `test_context_managers.py`, and `test_shutdown_async_example.py` |
| Explicit shutdown, caller cancellation, and process interruption | `shutdown_api.rs`, `shutdown_draining.rs`, and `shutdown_interruptions.rs` | `test_shutdown.py`, `test_shutdown_async_example.py`, and `test_shutdown_interruptions.py` |

The documentation review removes obsolete "configuration only" descriptions of
cross-run reuse, describes `ConnectionCloseHandle` rather than a receiver, and
distinguishes task-host lease release from invocation finalization. Core design
records and their local preview describe implemented maintenance, finalization,
and shutdown rather than treating completed phases as future work.

Workspace Rust tests, the base-crate build, formatting, full workspace clippy,
binding build/type checks, Python lint, stub/docstring checks, and the
documentation build pass. The maintainer confirmed `pdm run test` and
`pdm run test-rust` both passed against these phase 5.6 changes.

### Phase 6 documentation and release-readiness audit

| Surface | Review outcome |
| --- | --- |
| Settings and connection guides | Describe disabled idle expiry and unlimited idle capacity by default, invocation finalization, opt-in retention, runtime affinity, and distinct cleanup/shutdown budgets. |
| Task and runner guides | Describe uniform invocation results, per-instance cleanup evidence, unchanged host outcomes, concurrent sharing, and ordered roots. |
| Logging and shutdown examples | Describe one correlated summary, immutable observations, pending work, context exit, application-owned signals, and forced-exit limits. |
| Package quick starts | Retain `RunResults` for cleanup inspection; Python async tasks use the managed async command accessor. |
| Migration notes | Unreleased changelog entries cover managed access/raw-cache isolation, fallible closure, close observers/reasons, normalized casing, and result-wrapper/error migration, including consuming Rust access. |
| Python API and Rust public documentation | Exports, stubs, docstrings, and type fixtures cover managed access, settings, result/error wrappers, shutdown, and context management. No additional API change is required. |

This final phase changes documentation only. The maintainer-confirmed phase 5.6
Python and Rust-backed suites validate the same implementation. Workspace Rust
tests, formatting, clippy, the base-crate build, and Python lint/type checks from
phase 5.6 also apply to the unchanged implementation.

Final validation passes for the guide build, Python API/stub checks, all twelve
Python README examples' syntax, release metadata, and documentation package
versions against the current `0.5.0` manifests. Intentional retry migration
comparisons retain their versions with documented checker exceptions. Rust
library API documentation builds with
`cargo doc --workspace --exclude genja-core-python --lib --all-features --no-deps`;
the Python extension and CLI binary share the main crate's output name and cannot
join one combined documentation build. Python public documentation is checked
through `pdm run check-stubs` and the guides.

Version bumps, tags, package publication, and remote issue closure belong to the
release/merge workflow.
