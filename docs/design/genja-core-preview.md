<!-- Local preview copy of genja-core/DESIGN.md. Regenerate from that source; do not edit this copy. -->

# Genja Core Design Notes

## Connection Lifetime Implementation Target (#178)

Status: phase-two leases and phase-3.1/3.2 close contracts are validated, including
maintainer-run Python tests. Phase-3.3 regression coverage, normalized output,
and documentation review are validated, including maintainer-run Python tests. The shared
runtime/API contract lives in
[Connection lifetime contract](connection-lifetime-contract.md).

Phase 4.1 stores validated retention settings in `CoreConfig`: optional positive
`Duration` idle expiry, optional `usize` idle capacity, and boolean cross-run reuse.
Defaults are `None`, `None`, and `false`. Cross-run reuse requires positive idle
expiry. Python uses seconds and optional integers; file loading preserves numeric
types, including unsigned counts above `i64::MAX`, before strict field validation.
Numeric strings and booleans cannot silently become retention durations or counts.
Settings snapshots survive runner changes and filtered views. Phase 5.1 applies
automatic finalization through high-level invocations, validated with workspace
Rust checks and maintainer-run Python and Rust-backed tests.

Phase 4.2 records each generation's `idle_since` and `idle_epoch` under the usage
mutex. The final lease or operation release starts an idle interval only when
both usage counts are zero and the generation is not retiring. Command guards
release the backend mutex before recording idle state; canceled mutex waiters and
external-work guards use the same release path. Run ownership does not affect idle
state. Repeated revocation and run-owner removal preserve the original timestamp.
Lease acquisition clears the timestamp atomically with admission, and retirement
clears it while barring new leases. Each new idle interval advances the epoch;
maintenance rechecks generation, epoch, and usage before acting on a
candidate. Opening has no managed idle entry. The timestamp uses a monotonic
clock, with paused-clock tests for long gaps and an acquisition/release race test.
This metadata is tracked independently of settings and starts no expiry timer.

`leases.rs` provides generation-aware entries, run ownership, revocable task-host
leases, and guards for admitted operations. `Inventory` lazily initializes one
shared managed pool, with a separate raw backend cache sharing factory/counters
with its legacy manager. The legacy cache described below is unmanaged; its raw
helpers cannot retrieve managed execution sessions.

Pool gates serialize acquisition/replacement. Entry usage mutexes protect short
metadata transitions and are released before awaiting a command mutex or backend
work. Operation admission and task revocation use the same usage mutex. Dropping
a command guard releases its backend mutex before decrementing operation usage.
Retirement records its first reason under the usage mutex when marking the
generation unavailable. A concurrent finalizer or timeout request uses that
reason even if it publishes the shared close record first.
Retirement marks the generation unavailable before waiting for leases/operations;
one owned worker closes it and publishes shared completion. It never needs a pool
gate to release usage. Conditional removal checks entry identity so late retirement
cannot remove a replacement. Unconfirmed retirement keeps the generation fenced.

`Connection::close` returns `Result<ConnectionKey, ConnectionCloseError>`. A failed
close never confirms local cleanup. Opening workers retain the original opening
error, attach the typed close error, and keep the lifecycle gate fenced instead
of retrying. Managed retirement records its close error in the shared completion
state and keeps the generation unavailable; later acquisition/replacement surfaces
that diagnostic through `ConnectionOpenError::cleanup_error`. The returned plugin
key cannot remove another instance. Raw close helpers return errors and retain
their unmanaged ownership contract.

`close.rs` supplies shared terminal observations. Each retiring generation owns
one record; initial opening workers use the same outcome vocabulary. An observer
cannot publish completion. Custom resolver workers retain a separate
`ConnectionCloseOperation` owner and return its read-only handle. Owner drop
without acknowledgement marks cleanup unconfirmed without calling the backend.
Close snapshots freeze duration at completion and exclude resolved parameters.
Pending observers retain no backend guard and grant no additional cleanup budget.
Managed close observers also join the pool gate, so retiring an old generation
does not report an owned fresh replacement finished while it still holds that key.
Snapshots expose this lifecycle wait separately from close success. Entry
retirement waits use the underlying record without taking that gate, preserving
the existing lock ordering. `connection_close_observed` records return, including
failure; close success and local termination confirmation are separate facts.
Opening, task-timeout, and failed-verification result diagnostics retain snapshots
and primary errors. Unsafe retirement stops replacement attempts. Invocation
cleanup reports preserve tracked generation observations and initial-opening
cleanup snapshots from collected task results.

Normalized `TaskResults` exports use snake_case outcome keys in the private human
JSON view; native `HostTaskOutcome` and raw serde exports retain Rust variant
names. The Python default exporter preserves this normalized contract and its
input reader accepts either casing. Closure metadata is independent of the
outcome key spelling and retains its complete snapshot in either format.

High-level task-host lease ownership spans retries and checks and ends before
subtasks execute. Context/handle clones do not extend authorization. Opening keeps
the existing #177 worker ownership, with no new outer timeout around its cleanup.
Python command waiters use an owned operation task so cancelling their wait does
not release the command mutex or usage while backend work is still running.
Blocking bodies retain separate admitted-work guards in their actual worker
closures. Python coroutine wrappers retain completion tokens through `finally`;
dropping a Rust waiter cannot release their usage before Python exits. These
tokens do not extend authorization for new commands after the task lease ends.

### Shutdown Admission

`ManagedConnectionPool::begin_run()` binds a new scope before high-level runner
execution, including connection-free tasks and empty lists. Clones and filtered
views share one irreversible admission state; independent pools do not. The
low-level `stop_admission()` transition returns true once and rejects later
scope registration and managed lease admission. It does not drain active task
execution, stop maintenance, or close retained sessions. Those require the
manager-owned shutdown request described below.

Lock order is run ledger, manager admission, entry usage, then idle count. Scope
binding and lease publication hold the admission mutex through their metadata
transition. Stopping admission takes only that mutex and never runs backend code
or waits for usage. No admission lock crosses an await. An opening or replacement
already admitted can finish, but cannot publish a late lease: its fresh instance
follows existing owned retirement. Existing leases retain authorization and
operation tracking; finalization remains valid after admission closes and does
not reopen it. Low-level `ConnectionRun::new()` scopes bind on first acquisition;
high-level runtimes bind before executing any tasks.

### Bounded Manager Shutdown

The high-level runtimes expose `shutdown`/`shutdown_async` using the separate
`core.shutdown_timeout` default (30 seconds), with explicit per-call overrides.
They pass one positive duration to the pool, whose first request fixes the
manager-wide deadline regardless of later callers' settings or overrides.
Rust returns the typed report and Python returns independent dictionaries;
unfinished work and unsuccessful closure are report evidence, not API errors.
Synchronous entry points reject an active async runtime/loop; Python releases the
GIL while waiting. Python async cancellation does not own the manager observer.
Python context exit delegates to this same observer using configured shutdown
settings. Its cancellation and exception-precedence contract lives in the
cross-crate connection lifetime record. Application-owned interrupt handling
remains separate work.

`request_shutdown(timeout)` initializes one shared `ConnectionShutdown` observer
under the admission mutex, alongside the irreversible stop. It snapshots current
generations and already-admitted setup records, stops the maintenance signal, and
runs on the pool-owned retirement executor. The first request supplies the single
absolute observation deadline; later requests reuse the same operation. No caller
waiter owns backend closure, and no mutex guard crosses an observation await.

Setup scope ownership spans both the caller and the actual raw opening worker,
including acceptance and close. The registry stores metadata records, not owning
scope tokens; each token retains the pool while work remains. Normal resolved
records are removed, while failed/unconfirmed setup stays visible for shutdown.
Late generations are attached to their existing setup record and join shutdown
retirement without publishing a new lease. Caller cancellation cannot make an
opening disappear from the shutdown report. Raw unmanaged callers use the
original opening path without managed admission hooks.

Task admission registers work independently of connection leases. The last actual
work guard removes its task-host record. Blocking closures and Python coroutine
completion tokens hold guard clones; runtime contexts retain weak handles only.
Default resolver hooks remain unmanaged, while the high-level resolver supplies
shared admission and stop notification. Queued hosts, roots, and descendants skip
without starting task hooks; retry waits wake and preserve the last failure.
Replacement verification cannot start a later attempt after the stop.

The observer joins instance-owned close operations and respects existing task and
opening cleanup budgets. A budget expiry freezes that close observation, rather
than granting a new interval. Pending task/setup ownership can remain after the
global deadline. The separate `ConnectionShutdownReport` freezes connection
entries, pending task identities, pending setup keys, shutdown identity, and total
elapsed seconds. Subsequent backend completion and repeated observers do not
rewrite it. Report success requires confirmed local closure and no pending work.

The one owned observer logs a correlated INFO summary through `genja::cleanup`
before publishing its frozen report, without holding admission or entry locks.
Counts and elapsed observation time come from that snapshot. Repeated callers
and cancelled waiters neither duplicate nor suppress the summary; this covers
explicit high-level shutdown and Python context exit through the same operation.
Backend error text and resolved parameters stay out of aggregate logs.

```mermaid
flowchart TD
    Request["Request manager shutdown"] --> Existing{"Existing shutdown operation?"}
    Existing -->|Yes| Join["Return the same observer and deadline"]
    Existing -->|No| Stop["Stop run/task/lease admission and idle maintenance"]
    Stop --> Capture["Track current generations and owned setup workers"]
    Capture --> Fence["Start or join shared retirement; preserve active usage"]
    Fence --> Drain["Observe actual task work, setup completion, and closes"]
    Drain --> Boundary{"Complete or total deadline reached?"}
    Boundary -->|No| Drain
    Boundary -->|Yes| Report["Publish one immutable shutdown report"]
    Report --> Late["Owned unfinished cleanup continues; late completion leaves report unchanged"]
```

### Run Finalization

A run ledger holds strong references to generations it used, including retired
generations already removed from the cache. Entries hold run identifiers rather
than run owners, avoiding a reference cycle. Admission locks the run ledger before
entry usage; finalization uses the same order, finishes admission, and removes
only its own ownership. A low-level `ConnectionRun` drop releases ownership only;
high-level invocation guards explicitly request finalization on completion or drop.

Finalization shares one idempotent operation and fixed observation deadline.
Another run owner produces `Shared`; explicit cross-run reuse produces `Retained`
only for unused reusable instances. Other generations are fenced before owned
closure waits for their admitted usage. All closes are queued before observation;
existing task-timeout budgets are not reset. Reports freeze each instance's final
disposition at the observation boundary, without rewriting host outcomes.

One lazily prepared executor belongs to each pool: one async coordinator and at
most sixteen blocking close callbacks. Admission prepares it before opening so
high-level drop cleanup never needs to build a runtime. Async usage waits occupy
no callback slot. Owned workers retain the pool and instance through closure and
survive caller runtime teardown. Dropping the executor uses background shutdown,
including when its own worker releases the last pool owner. There is no global
executor and no thread per connection. Backend close enters the opening runtime
context when available; this does not keep its event loop running.

`RunResults` owns ordered root results and a `RunCleanupReport`. `RunError`
preserves this wrapper and an optional execution error. Built-in runners attach
collected partial roots through `GenjaError::TaskExecution` on fatal errors.
Failed initial-opening evidence has no managed generation and is copied from
collected host metadata without receiving a new observation interval. Opening
workers retain their existing independent ownership and cleanup responsibility.

`RunCleanupReport::summary()` derives a typed `RunCleanupSummary` solely from
the report's entries. Each entry contributes to exactly one of six disposition
counts, whose sum is `total`; run identity and elapsed seconds come from the same
snapshot. Counts describe instances rather than unique hosts. `RunResults` exposes
`cleanup_summary()` and a borrowed `cleanup_details()` slice. Python serializes
independent dictionaries/lists from these same observations. Convenience access
does not add fields to the run JSON or consult live backend state.

The high-level finalizer logs once after attaching collected opening evidence,
before returning success or a run error. Its INFO counts match the structured
summary, including empty invocations. WARN details identify incomplete required
cleanup; DEBUG details identify normal sharing/retention. Correlation uses the
run ID. Cleanup logs contain fixed diagnostic labels, never resolved parameters
or arbitrary backend error text; detailed errors remain in the report. Low-level
close warnings and invocation observations describe distinct boundaries. Dropped
invocations request cleanup without observing a complete report, so they emit no
high-level completion summary.

```mermaid
flowchart TD
    Finish["Execution completes, fails, or caller drops"] --> Ledger["Finish admission and release this run's ownership"]
    Ledger --> Other{"Another run owns the generation?"}
    Other -->|Yes| Shared["Report shared; preserve its work"]
    Other -->|No| Retain{"Explicit retention and no active usage?"}
    Retain -->|Yes| Cached["Report retained; maintenance still applies"]
    Retain -->|No| Fence["Fence and join or request owned close"]
    Fence --> Wait["Close after final usage; bounded backend workers"]
    Wait --> Observe["Observe one total interval without resetting timeout cleanup"]
    Shared --> Report["One immutable invocation cleanup report"]
    Cached --> Report
    Observe --> Report
```

### Managed Connection Entry Flow

This diagram describes the implemented managed entry path. Each high-level
invocation creates one run identity. Only a host execution that actually requests
a connection acquires a lease; queued hosts do not enter this acquisition path.

```mermaid
flowchart TD
    Run["High-level task or task-list invocation"] --> Scope["Create one ConnectionRun shared by roots and subtasks"]
    Scope --> Host["Runner starts a task-host execution"]
    Host --> Required{"Task declares a connection plugin?"}
    Required -->|No| Without["Execute without a connection lease"]
    Required -->|Yes| Resolve["Resolve host/plugin key and connection parameters"]
    Resolve --> Pool["Inventory.managed_connections: shared managed pool"]
    Pool --> Gate["Acquire per-key pool gate within task deadline"]
    Gate --> Cached{"Managed generation exists?"}
    Cached -->|No| Open["Backend opening policy: reuse live session or open with #177 limits"]
    Cached -->|Yes| Eligible{"Healthy, matching parameters, and not retiring?"}
    Eligible -->|Yes| Open
    Eligible -->|No| Retire["Start or join owned retirement; bar new leases"]
    Retire --> Wait["Wait for existing leases and admitted work, then observe close"]
    Wait --> Confirmed{"Local retirement confirmed?"}
    Confirmed -->|Yes| Open
    Confirmed -->|No or deadline| Unsafe["Return failure; keep generation unavailable"]
    Open --> Opened{"Opening or cache reuse succeeds?"}
    Opened -->|No| Failure["Return setup failure with connection diagnostics"]
    Opened -->|Yes| Generation["Bind the returned instance to its tracked generation"]
    Generation --> Lease{"Atomically acquire a task-host lease before retirement?"}
    Lease -->|No| Retire
    Lease -->|Yes| Access["Register run ownership, release gate, and pass revocable handle to task"]
    Access --> Execute["Run checks, attempts, retry waits, and verification"]
    Legacy["Explicit legacy Inventory.connections helpers"] --> Raw["Separate unmanaged raw cache"]
```

The managed backend and legacy cache share factory configuration and aggregate
counters, but not sessions. The backend opening policy performs the final cache
and liveness check; reusing a live instance consumes no opening attempt. Setup
waits can fail at the task deadline before ownership is acquired, without closing
another caller's connection. Unconfirmed opening or retirement marks the host
unavailable through the runtime resolver. Fresh-session verification follows its
separate replacement path: revoke old execution access before waiting for the
pool gate, retire the old generation, and open a fresh instance under owned
worker protection.

### Connection Use, Release, and Retirement

Leases protect execution lifetime. Operation guards additionally protect admitted
work, including mutex waiters and language-bridge work that outlives its Rust
waiter. The command mutex provides exclusive backend access.

```mermaid
flowchart TD
    Call["Task uses its ConnectionHandle"] --> Authorized{"Execution authorization still valid?"}
    Authorized -->|No| Expired["Return expired-access error"]
    Authorized -->|Yes| Admit["Record admitted operation usage"]
    Admit --> Mutex["Wait for exclusive connection mutex"]
    Mutex --> Command["Execute backend operation"]
    Command --> Unlock["Release mutex, then release operation usage"]

    Finish["Task-host execution ends or its owner is dropped"] --> Revoke["Release lease and revoke its cloned handles"]
    Revoke --> IdleCheck{"No leases or operations, and not retiring?"}
    Unlock --> IdleCheck
    IdleCheck -->|Yes| Idle["Record idle timestamp once; advance idle epoch"]
    IdleCheck -->|No| Protected["Keep active or retiring state; no idle timestamp"]
    Idle --> Cached["Session remains cached; release alone does not close it"]
    Cached --> Reacquire["New lease clears idle timestamp atomically with admission"]

    Request["Timeout or explicit retirement request"] --> Fence["Mark generation retiring, clear idle timestamp, revoke requesting execution access"]
    Fence --> Unused{"All leases and admitted work released?"}
    Unused -->|No| Wait["Keep session protected while users finish"]
    Wait --> Unused
    Unlock -.->|Usage released| Unused
    Revoke -.->|Lease released| Unused
    Unused -->|Yes| Close["One owned worker calls backend close"]
    Close --> Outcome{"Local close outcome?"}
    Outcome -->|Success| Remove["Remove expected generation; publish closed"]
    Outcome -->|Error returned| Failed["Publish failed with diagnostic; keep generation unavailable"]
    Outcome -->|Still running| Pending["Snapshot pending; owned worker continues"]
    Outcome -->|Worker panic| Unconfirmed["Publish unconfirmed; keep generation unavailable"]
    Pending -.->|Late completion| Outcome
```

The release arrows into the retirement check represent progress for an already
requested retirement; releasing usage alone does not initiate closure. Backend
work is never performed under the short usage-metadata mutex. Canceling a mutex
waiter releases its operation usage; admitted work that continues independently
keeps its own guard until actual completion. Cleanup observation can time out
while the owned retirement continues. A timeout observer also waits for any
owned replacement holding the key's pool gate before claiming completion.

### Idle State Tracking

The idle transition uses the same usage mutex as lease admission and retirement.
`ConnectionHandle::revoke()` checks for idleness only when it removes a lease;
`ConnectionUsageGuard::drop()` checks after decrementing operation usage.

```mermaid
flowchart TD
    Release["Lease removed or admitted operation released"] --> Check{"No leases or operations, and not retiring?"}
    Check -->|No| Protected["No idle timestamp; active or retiring"]
    Check -->|Yes| Recorded{"Idle timestamp already recorded?"}
    Recorded -->|Yes| Preserve["Preserve timestamp and epoch"]
    Recorded -->|No| Idle["Set idle_since to monotonic time; increment idle_epoch"]
    Idle --> Cached["Remain cached; wake configured maintenance"]
    Cached -->|ConnectionLease::try_new accepts a lease| Acquire["Clear idle_since under usage mutex"]
    Acquire --> Active["Execution holds a lease; not idle"]
    Active -->|Final usage released| Release
    Cached -->|start_retirement| Retire["Set retiring and clear idle_since under usage mutex"]
    Active -->|start_retirement| Retire
    Retire --> Later["Later usage releases cannot restore idle state"]
```

Run ownership changes do not reset the timestamp. Each new idle interval gets a
new epoch, allowing later maintenance to distinguish it from an older interval
on the same generation. Recording idle metadata alone does not enable expiry,
capacity eviction, or end-of-run cleanup.

### Owned Idle Maintenance

Phase 4.3 binds one immutable policy to each shared pool. Configured constructors
bind it immediately; other paths validate it before execution. Direct pool users
configure before acquisition, which otherwise binds defaults. Matching settings
are idempotent; conflicts across shared inventories/views fail without mutation.
The identity includes idle timeout, capacity, and cross-run reuse. Idle expiry and
capacity are applied; high-level finalization also applies cross-run retention.

A positive timeout or configured count limit starts one manager-owned thread and
a dedicated Tokio runtime; disabling both starts neither. Usage changes signal a generation-counted condition
variable. The worker snapshots its wake epoch before scanning, then waits until
the next deadline or a state change, preventing lost wakeups. It holds only a weak
pool reference while waiting. Pool destruction sets the explicit stop flag and
wakes the worker; runtime teardown does not wait for backend closure. Already-owned
retirement workers retain their existing independent completion responsibility.

```mermaid
flowchart TD
    Policy["Bind immutable retention policy"] --> Enabled{"Timeout or count limit configured?"}
    Enabled -->|No| Disabled["No maintenance service"]
    Enabled -->|Yes| Service["Start owned thread and Tokio runtime"]
    Service --> Scan["Upgrade weak pool; snapshot idle epochs and deadlines"]
    Scan --> Due{"Deadline reached?"}
    Due -->|No| Capacity["Apply configured idle capacity after expiry selection"]
    Capacity --> Wait["Release pool; wait for earliest deadline or usage change"]
    Wait --> Scan
    Due -->|Yes| Gate{"Lifecycle gate available?"}
    Gate -->|No| Retry["Retry this key after 25 ms; continue other keys"]
    Retry --> Capacity
    Gate -->|Yes| Check{"Same generation and idle epoch; zero usage; not retiring?"}
    Check -->|No| Capacity
    Check -->|Yes| Retire["Fence under usage mutex; start shared IdleExpiry retirement"]
    Retire --> Capacity
    Drop["Pool dropped or explicit stop flag"] --> Stop["Wake service; stop scheduling and tear down owned runtime"]
```

Scanning clones entries before inspecting metadata and never waits for a busy
lifecycle gate. Selection rechecks map identity, idle epoch/timestamp, usage, and
retirement while holding that key's gate and usage mutex. Failure or panic during
close fences the generation and remains visible on later acquisition. Failure to
spawn a retirement worker also publishes unconfirmed cleanup rather than losing
the close owner. No backend work runs under metadata/map guards.

Idle-managed reuse is limited to the opening Tokio runtime. Each entry retains
its opening handle for retirement context; acquisition on a different runtime
fails clearly instead of transferring a possibly runtime-bound backend. The service
survives temporary invocation runtimes, but a handle does not keep a shut-down
runtime's drivers alive. Runtime-dependent backend completion after teardown is
therefore not guaranteed. Python plugins must keep required event loops alive;
maintenance does not migrate loop-bound objects. High-level finalization selects
cross-run retention; maintenance continues to enforce expiry and idle capacity.

### Idle Capacity Selection

Phase 4.4 applies `max_idle_connections` per shared manager, independently of
worker count and idle timeout. `None` has no count limit; zero requests retirement
after final usage release. Only reusable idle intervals count. Opening, active,
and retiring instances are excluded, even while a backend close is pending or has
failed. This is not a limit on total open connections or backend termination time.

Each entry shares its pool's idle counter. Recording an idle interval increments
it; acquisition and retirement remove that interval. Entry destruction removes
any remaining contribution. Mutations lock entry usage before the shared counter;
no path acquires usage while holding that counter. Capacity selection validates
generation/epoch/usage, then checks the current count and fences/removes the idle
interval under those same locks. A concurrent reacquisition therefore cannot leave
a stale count that causes an extra eviction. Backend work runs after unlocking.

After time-based expiry selection, maintenance sorts idle snapshots by idle start
time, with generation identity breaking ties. It requests retirement from oldest
to newest until the current count fits. Stale candidates are skipped. A busy oldest
key defers capacity selection for 25 ms instead of closing younger idle instances;
expiry on other keys still progresses. State-change wakeups trigger another scan.
Capacity-only policies start the same owned service and obey the same runtime
lifetime restrictions as time-based expiry.

```mermaid
flowchart TD
    Begin["Expiry selection completed or no idle timeout configured"] --> Limit{"Idle count limit configured?"}
    Limit -->|No| Unlimited["No capacity eviction"]
    Limit -->|Yes| Count{"Current idle count exceeds limit?"}
    Count -->|No| Wait["Wait for usage changes or next expiry"]
    Count -->|Yes| Oldest["Sort idle snapshots; choose oldest current interval"]
    Oldest --> Gate{"Key lifecycle gate available?"}
    Gate -->|No| Retry["Retain younger instances; retry capacity selection after 25 ms"]
    Gate -->|Yes| Validate{"Same generation and idle epoch; zero usage; not retiring?"}
    Validate -->|No| Next["Skip stale candidate"]
    Next --> Count
    Validate -->|Yes| Check{"Shared idle count still exceeds limit?"}
    Check -->|No| Wait
    Check -->|Yes| Fence["Mark retiring; clear idle timestamp; decrement count atomically"]
    Fence --> Close["Start shared IdleCapacity retirement outside metadata locks"]
    Close --> Count
```

Normal end-of-run finalization and explicit shutdown use the same owned
retirement operations as maintenance. Their observation, reporting, and logging
contracts are described above; the maintenance diagrams focus on idle selection.

Implementation must preserve these manager invariants:

- Each cached instance has a generation and explicit opening, reusable, closing,
  or unavailable state. A cache key alone never authorizes late cleanup.
- Stable per-key lifecycle gates serialize acquire, retire, replace, and close.
  Keep metadata transitions short; never call backend code under a map or metadata
  guard. Document lock order and avoid awaiting usage release while holding a
  lock required by that release.
- Track run ownership separately from task-host and admitted-operation usage.
  Idle eligibility requires zero usage; normal finalization additionally respects
  other live run owners. Opening and closing instances are never idle candidates.
- Acquisition and idle eviction atomically validate generation, lease count, and
  idle epoch. An old timer or completion cannot evict a newer/reacquired entry.
- Every exposed managed connection access participates in usage tracking. Ending
  a task revokes escaped handles without hiding already admitted operations.
- All close triggers share one instance-owned operation and completion record.
  Failed/unconfirmed close retains unavailable state and lifecycle protection;
  observation timeout does not establish completion or authorize reuse.
- Maintenance ownership must outlive temporary invocation runtimes where supported
  without creating a manager/service reference cycle. Shutdown and final usage
  release cooperate to finish closure without interrupting active users.

## Connection Manager Lifecycle Locking

`ConnectionManager` stores two per-connection-key structures:

- `connections_map: DashMap<ConnectionKey, Arc<Mutex<dyn Connection>>>`
- `connection_locks: DashMap<ConnectionKey, Arc<Mutex<()>>>`

The connection map stores the actual cached connection object. The mutex inside
that value protects mutable plugin state for a specific connection instance, such
as `open`, `execute_command`, and `close`.

The lifecycle lock map stores one async mutex per `ConnectionKey`. Its value is
`Arc<Mutex<()>>` because it carries no data; it is only a stable gate for cache
lifecycle operations. A lifecycle operation is any async path that may create,
open, evict, replace, or insert the cached connection for a key.

These locks are separate because the connection object mutex cannot protect the
cache slot while the entry is absent. During replacement, the old connection must
be removed before the new connection is created and opened. Without a stable
per-key lifecycle lock, another opener could observe the missing cache entry,
create a competing connection, and insert or return it while replacement is still
in progress.

Protected async methods use this workflow:

```text
open_connection(key)
    lock connection_locks[key]
    get or create connections_map[key]
    open the connection if it is not alive
    unlock connection_locks[key]

replace_connection(key)
    lock connection_locks[key]
    remove connections_map[key]
    close old connection best-effort
    create a new connection through the factory
    open the new connection
    insert connections_map[key]
    unlock connection_locks[key]
```

The lifecycle lock is held across async `open` and `close` calls on purpose. It
serializes ownership of the cache slot for the key. Different keys use different
mutexes and can still make progress concurrently.

`connection_locks` entries are intentionally not removed during normal lifecycle
operations. Removing a lock entry while an operation still holds its `Arc` could
allow another operation to create a second lock for the same key, breaking
serialization. The memory cost is one small lock per touched connection key for
the lifetime of the manager.

`get_or_create` remains a low-level synchronous helper for existing callers and
tests. New async lifecycle methods should acquire `lock_connection_lifecycle`
first and use the private `get_or_create_unlocked` helper while the lifecycle
guard is held.

## Initial Connection Attempt Safety (#177)

Status: phase-three managed opening is implemented. The runtime-wide settings, counting,
deadline, and result contract lives in
[Initial connection attempt contract](execution-policy-baseline.md#initial-connection-attempt-contract-for-177).
These additional invariants govern `open_connection_with_options`:

- An attempt owns a specific connection instance, not merely a cache key.
  Track ownership from factory creation through opening and cleanup, including
  instances that have not yet been published in the cache.
- Keep failed or interrupted instances unavailable for reuse. Before another
  attempt opens a fresh instance, confirm termination of the previous local work
  and any required cleanup. Retrying `open()` on partially initialized mutable
  plugin state is not the default retry strategy.
- Preserve the stable per-key lifecycle gate across open, eviction, and
  replacement. Dropping a timed-out waiter must not release protection for work
  that is still running: retain an owned operation guard or explicit unavailable
  state until completion is established. The exact mechanism is an implementation
  choice; holding an unobservable operation indefinitely must not block the caller's
  bounded timeout result.
- A caller timing out before it owns an instance must not close or evict another
  caller's connection. Cleanup callbacks must check instance/generation ownership
  before modifying the cache, so late completion cannot remove a newer instance.
- A close request and a completed close are separate facts. Dropping an opening
  future does not prove backend work terminated. Feed completion evidence into
  the runtime's shared cleanup budget and host-unavailable guard.
- Preserve concurrency across independent keys. Validate same-key contention,
  timeout during lock acquisition/open, unpublished-instance cleanup, and late
  completion with controlled barriers.

Session-verification replacement continues to use its existing independent
attempt settings. Any shared manager refactoring must preserve its fresh-instance
semantics and lifecycle serialization without applying initial-connection limits
or per-attempt timeouts to that flow.

Opening workers own the lifecycle guard and their specific instance until the
caller accepts success or opening and closure finish. Unpublished/failed instances
are never reusable from the cache. Workers never evict by key, so late completion
cannot remove a newer instance. Dropping the caller disconnects acceptance and
causes eventual closure while the lifecycle gate remains held. A backend panic
retains the gate permanently because cleanup cannot be established. The caller's
observation remains bounded and the runtime marks that host unavailable.

The worker uses the caller's Tokio handle so connection resources remain associated
with the invocation runtime. `open()` returning and `close()` completing are the
backend's local completion boundaries; this does not confirm detached work or
remote state. Runtime shutdown does not join owned worker threads. Cleanup
observation shares the runner-configured `cleanup_timeout` budget with the rest
of that task-host (five seconds by default). Each task/subtask gets a fresh
budget with the selected limit. This changes observation time only; it does not
guarantee clean termination or release unsafe ownership on expiry.

Initial opening options contain a shared summary slot, fresh for each task-host.
The manager updates it on attempt start, cache reuse, recovery, and final failure.
Result recording snapshots it into `execution_metadata.connection`; subsequent
task execution and replacement sessions do not increment these counters. Workers
acknowledge whether close returned and preserve its error separately, so factory
failure without an instance cannot be mistaken for closure. A close error leaves
local termination unconfirmed and prevents retry. Summary updates never call backend
code while holding the summary mutex.
