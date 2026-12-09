# Genja Core Design Notes

## Connection Lifetime Implementation Target (#178)

Status: proposed; the sections below describe the existing manager. The shared
runtime/API contract lives in
[Connection lifetime contract](../docs/design/connection-lifetime-contract.md).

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
[Initial connection attempt contract](../docs/design/execution-policy-baseline.md#initial-connection-attempt-contract-for-177).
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
acknowledge whether close returned, so factory failure without an instance cannot
be mistaken for successful connection closure. Summary updates never call backend
code while holding the summary mutex.
