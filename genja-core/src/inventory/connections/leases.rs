//! Managed connection identity, run ownership, revocable usage, and idle transitions.
//!
//! Idle metadata changes under the usage mutex alongside admission and retirement.
//! A configured maintenance service observes idle timestamps independently of
//! invocation runtimes. With expiry and capacity disabled, no idle service starts.
//! High-level invocation guards request finalization independently of maintenance;
//! one pool-owned executor keeps closure alive after caller runtime teardown.
//! Manager admission can be stopped independently; run registration and lease
//! publication share that transition without revoking existing execution leases.

use super::{
    Connection, ConnectionCloseHandle, ConnectionCloseMetadata, ConnectionCloseReason,
    ConnectionKey, ConnectionManager, ConnectionOpenError, ConnectionOpenOptions,
    ResolvedConnectionParams,
};
use crate::settings::CoreConfig;
use std::collections::HashSet;
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, Notify, OwnedMutexGuard};
use tokio::time::Instant;

mod admission;
mod finalization;
mod maintenance;
mod retirement;
mod shutdown;
pub use admission::{ConnectionTaskGuard, ConnectionTaskHandle};
pub use finalization::ConnectionRunFinalization;
use maintenance::{Maintenance, MaintenanceSignal, RetentionPolicy};
pub(super) use shutdown::OpeningScope;
pub use shutdown::{ConnectionShutdown, ConnectionShutdownReport, ShutdownTask};

pub(super) fn admission_error() -> ConnectionOpenError {
    admission::stopped_error()
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Identity and ownership for one high-level invocation, shared by its task tree.
#[derive(Clone, Debug)]
pub struct ConnectionRun(Arc<RunState>);

#[derive(Debug)]
struct RunState {
    id: u64,
    // Preserve completed generations until run finalization can report them.
    // Entries store run IDs, not run objects, so this does not form an ownership cycle.
    ledger: Mutex<RunLedger>,
}

#[derive(Debug, Default)]
struct RunLedger {
    entries: Vec<Arc<Entry>>,
    pool: Option<Weak<PoolState>>,
    finished: bool,
    finalization: Option<ConnectionRunFinalization>,
}

impl ConnectionRun {
    /// Start an independent invocation. Cloning preserves its identity.
    pub fn new() -> Self {
        Self(Arc::new(RunState {
            id: next_id(),
            ledger: Mutex::default(),
        }))
    }

    /// Stable identifier for this invocation.
    pub fn id(&self) -> u64 {
        self.0.id
    }

    fn ensure_active(&self) -> Result<(), ConnectionOpenError> {
        let ledger = self.0.ledger.lock().expect("run ownership poisoned");
        if ledger.finished {
            return Err(ConnectionOpenError::new(
                super::ConnectionFailureKind::Permanent,
                "connection invocation has finished",
            ));
        }
        if ledger
            .pool
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|pool| {
                pool.admission
                    .lock()
                    .expect("connection admission poisoned")
                    .stopped
            })
        {
            return Err(admission::stopped_error());
        }
        Ok(())
    }

    fn bind_pool(&self, pool: &ManagedConnectionPool) -> Result<(), ConnectionOpenError> {
        let mut ledger = self.0.ledger.lock().expect("run ownership poisoned");
        let owner = Arc::downgrade(&pool.0);
        if ledger
            .pool
            .as_ref()
            .is_some_and(|current| !Weak::ptr_eq(current, &owner))
        {
            return Err(ConnectionOpenError::new(
                super::ConnectionFailureKind::Permanent,
                "a connection run scope belongs to one shared connection manager",
            ));
        }
        // Lock order: run ledger -> manager admission -> entry usage -> idle count.
        // Admission and the state transition are linearized by this same mutex.
        let state = pool
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        if state.stopped {
            return Err(admission::stopped_error());
        }
        ledger.pool.get_or_insert(owner);
        Ok(())
    }
}

impl Default for ConnectionRun {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RunState {
    fn drop(&mut self) {
        for entry in self
            .ledger
            .get_mut()
            .expect("run ownership poisoned")
            .entries
            .iter()
        {
            entry
                .usage
                .lock()
                .expect("connection usage poisoned")
                .runs
                .remove(&self.id);
        }
    }
}

/// Failure to use a handle after its task-host execution has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionAccessError;

impl fmt::Display for ConnectionAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("connection access expired: its task-host execution has ended")
    }
}

impl std::error::Error for ConnectionAccessError {}

#[derive(Debug, Default)]
struct Usage {
    leases: HashSet<u64>,
    operations: usize,
    runs: HashSet<u64>,
    retiring: bool,
    /// First retirement decision, recorded atomically with barring new usage.
    retirement_reason: Option<ConnectionCloseReason>,
    /// Final usage release for this idle interval; absent while active or retiring.
    idle_since: Option<Instant>,
    /// Changes on each new idle interval so stale maintenance candidates can be rejected.
    idle_epoch: u64,
}

impl Usage {
    /// Record an idle interval once, after both execution and operation usage end.
    /// Run ownership does not prevent idleness, and repeated revocation cannot reset it.
    fn mark_idle_if_unused(&mut self, idle_count: &Mutex<usize>) {
        if !self.retiring
            && self.leases.is_empty()
            && self.operations == 0
            && self.idle_since.is_none()
        {
            let mut count = idle_count.lock().expect("idle count poisoned");
            self.idle_epoch = self
                .idle_epoch
                .checked_add(1)
                .expect("idle epoch exhausted");
            self.idle_since = Some(Instant::now());
            *count += 1;
        }
    }
}

#[derive(Default)]
struct Retirement {
    close: Option<ConnectionCloseHandle>,
    budget: Option<Arc<super::ConnectionCleanupBudget>>,
}

struct Entry {
    generation: u64,
    key: ConnectionKey,
    params: Option<ResolvedConnectionParams>,
    connection: Arc<AsyncMutex<dyn Connection>>,
    usage: Mutex<Usage>,
    retirement: Mutex<Retirement>,
    changed: Notify,
    maintenance: Weak<MaintenanceSignal>,
    runtime: Option<tokio::runtime::Handle>,
    /// Lock order is entry usage, then shared count; never acquire usage while
    /// holding the count. Idle admission/removal and capacity checks share it.
    idle_count: Arc<Mutex<usize>>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionEntry")
            .field("generation", &self.generation)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Entry {
    fn new(
        key: ConnectionKey,
        params: Option<ResolvedConnectionParams>,
        connection: Arc<AsyncMutex<dyn Connection>>,
        maintenance: Weak<MaintenanceSignal>,
        idle_count: Arc<Mutex<usize>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            generation: next_id(),
            key,
            params,
            connection,
            usage: Mutex::default(),
            retirement: Mutex::default(),
            changed: Notify::new(),
            maintenance,
            runtime: tokio::runtime::Handle::try_current().ok(),
            idle_count,
        })
    }

    /// Wake retirement observers and the optional manager-owned idle service.
    fn notify_changed(&self) {
        self.changed.notify_waiters();
        if let Some(maintenance) = self.maintenance.upgrade() {
            maintenance.wake();
        }
    }

    async fn wait_unused(&self) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let usage = self.usage.lock().expect("connection usage poisoned");
                if usage.leases.is_empty() && usage.operations == 0 {
                    return;
                }
            }
            notified.await;
        }
    }

    async fn wait_retired(&self) -> bool {
        let close = self
            .retirement
            .lock()
            .expect("connection retirement poisoned")
            .close
            .clone()
            .expect("retirement was requested");
        close.wait().await.local_termination_confirmed()
    }

    fn close_snapshot(&self) -> Option<ConnectionCloseMetadata> {
        self.retirement
            .lock()
            .expect("connection retirement poisoned")
            .close
            .as_ref()
            .map(ConnectionCloseHandle::snapshot)
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if self
            .usage
            .get_mut()
            .expect("connection usage poisoned")
            .idle_since
            .is_some()
        {
            *self.idle_count.lock().expect("idle count poisoned") -= 1;
        }
    }
}

/// Read-only usage snapshot for a specific connection generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionUsage {
    /// Number of task-host executions still authorized to use the instance.
    pub leases: usize,
    /// Operations admitted before task access was revoked, including mutex waiters.
    pub operations: usize,
    /// Live invocations that have used this instance.
    pub runs: usize,
    /// Whether new acquisitions are barred while retirement is pending.
    pub retiring: bool,
}

/// Cloneable access to a connection during one task-host execution.
///
/// Clones share authorization, not additional leases. An admitted operation owns
/// usage independently of the handle and remains protected after authorization ends.
#[derive(Clone, Debug)]
pub struct ConnectionHandle {
    entry: Arc<Entry>,
    lease_id: u64,
    cleanup: Option<Arc<super::ConnectionCleanupBudget>>,
}

impl ConnectionHandle {
    /// Identity of the connection's host and plugin.
    pub fn key(&self) -> &ConnectionKey {
        &self.entry.key
    }

    /// Generation identity; replacement always receives a different value.
    pub fn generation(&self) -> u64 {
        self.entry.generation
    }

    /// Snapshot usage without exposing backend objects or resolved credentials.
    pub fn usage(&self) -> ConnectionUsage {
        let usage = self.entry.usage.lock().expect("connection usage poisoned");
        ConnectionUsage {
            leases: usage.leases.len(),
            operations: usage.operations,
            runs: usage.runs.len(),
            retiring: usage.retiring,
        }
    }

    /// Retain admitted external work without holding the command mutex.
    ///
    /// Runtime/language bridges use this while work can outlive its Rust waiter.
    /// The guard protects lifetime but does not extend authorization for new calls.
    pub fn retain_usage(&self) -> Result<ConnectionUsageGuard, ConnectionAccessError> {
        let mut usage = self.entry.usage.lock().expect("connection usage poisoned");
        if !usage.leases.contains(&self.lease_id) {
            return Err(ConnectionAccessError);
        }
        usage.operations += 1;
        Ok(ConnectionUsageGuard(self.entry.clone()))
    }

    /// Acquire exclusive backend access while tracking both waiting and active use.
    pub async fn lock(&self) -> Result<ConnectionGuard, ConnectionAccessError> {
        let operation = self.retain_usage()?;
        let guard = self.entry.connection.clone().lock_owned().await;
        Ok(ConnectionGuard {
            guard,
            _operation: operation,
        })
    }

    /// Acquire backend access from a blocking task.
    ///
    /// Like Tokio's blocking lock, this must not run on an async runtime thread.
    pub fn blocking_lock(&self) -> Result<ConnectionGuard, ConnectionAccessError> {
        let operation = self.retain_usage()?;
        let guard = self.entry.connection.clone().blocking_lock_owned();
        Ok(ConnectionGuard {
            guard,
            _operation: operation,
        })
    }

    pub(crate) fn revoke(&self) {
        {
            let mut usage = self.entry.usage.lock().expect("connection usage poisoned");
            if usage.leases.remove(&self.lease_id) {
                usage.mark_idle_if_unused(&self.entry.idle_count);
            }
        }
        self.entry.notify_changed();
    }

    // Only the compatibility resolver bridge may extract an unmanaged backend.
    pub(crate) fn legacy_connection(&self) -> Arc<AsyncMutex<dyn Connection>> {
        self.entry.connection.clone()
    }
}

/// Lifetime protection for admitted work, independent of exclusive command access.
pub struct ConnectionUsageGuard(Arc<Entry>);

impl Drop for ConnectionUsageGuard {
    fn drop(&mut self) {
        {
            let mut usage = self.0.usage.lock().expect("connection usage poisoned");
            usage.operations -= 1;
            usage.mark_idle_if_unused(&self.0.idle_count);
        }
        self.0.notify_changed();
    }
}

/// Exclusive backend guard that keeps admitted usage alive until the lock releases.
pub struct ConnectionGuard {
    // Field drop order releases the command mutex before releasing operation usage.
    guard: OwnedMutexGuard<dyn Connection>,
    _operation: ConnectionUsageGuard,
}

impl Deref for ConnectionGuard {
    type Target = dyn Connection;
    fn deref(&self) -> &Self::Target {
        &*self.guard
    }
}
impl DerefMut for ConnectionGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut *self.guard
    }
}

/// Execution-owned lease; dropping it revokes every cloned handle for that execution.
#[derive(Debug)]
pub struct ConnectionLease {
    handle: ConnectionHandle,
    _run: Option<ConnectionRun>,
}

impl ConnectionLease {
    fn new(entry: Arc<Entry>, run: Option<&ConnectionRun>) -> Self {
        Self::try_new(entry, run).expect("new connection entry is reusable")
    }

    fn try_new(entry: Arc<Entry>, run: Option<&ConnectionRun>) -> Option<Self> {
        let lease_id = next_id();
        let mut ledger = run.map(|run| run.0.ledger.lock().expect("run ownership poisoned"));
        if ledger.as_ref().is_some_and(|ledger| ledger.finished) {
            return None;
        }
        let pool = ledger
            .as_ref()
            .and_then(|ledger| ledger.pool.as_ref())
            .and_then(Weak::upgrade);
        let admission = pool.as_ref().map(|pool| {
            pool.admission
                .lock()
                .expect("connection admission poisoned")
        });
        if admission.as_ref().is_some_and(|state| state.stopped) {
            return None;
        }
        {
            let mut usage = entry.usage.lock().expect("connection usage poisoned");
            if usage.retiring {
                return None;
            }
            let mut count = entry.idle_count.lock().expect("idle count poisoned");
            if usage.idle_since.take().is_some() {
                *count -= 1;
            }
            usage.leases.insert(lease_id);
            if let Some(run) = run {
                if usage.runs.insert(run.id()) {
                    ledger
                        .as_mut()
                        .expect("run ledger exists")
                        .entries
                        .push(entry.clone());
                }
            }
        }
        drop(admission);
        drop(ledger);
        entry.notify_changed();
        Some(Self {
            handle: ConnectionHandle {
                entry,
                lease_id,
                cleanup: None,
            },
            _run: run.cloned(),
        })
    }

    /// Adapt a custom resolver's explicitly unmanaged connection.
    ///
    /// The caller retains responsibility for any raw references outside Genja.
    /// Built-in invocations use the isolated managed pool instead.
    pub fn unmanaged(key: ConnectionKey, connection: Arc<AsyncMutex<dyn Connection>>) -> Self {
        Self::new(
            Entry::new(key, None, connection, Weak::new(), Arc::default()),
            None,
        )
    }

    /// Clone task access without extending its authorization beyond this lease.
    pub fn handle(&self) -> ConnectionHandle {
        self.handle.clone()
    }
}

impl Drop for ConnectionLease {
    fn drop(&mut self) {
        self.handle.revoke();
    }
}

#[derive(Debug)]
struct PoolState {
    backend: ConnectionManager,
    entries: dashmap::DashMap<ConnectionKey, Arc<Entry>>,
    gates: dashmap::DashMap<ConnectionKey, Arc<AsyncMutex<()>>>,
    admission: Mutex<admission::AdmissionState>,
    shutdown_changed: Notify,
    maintenance: Mutex<Maintenance>,
    signal: Arc<MaintenanceSignal>,
    idle_count: Arc<Mutex<usize>>,
    retirement_executor: std::sync::OnceLock<Result<retirement::RetirementExecutor, String>>,
}

/// Managed task sessions isolated from legacy raw manager cache helpers.
///
/// Uses the same factory and counters as its source manager. Leases track
/// execution, operations, run identity, and idle intervals after final usage
/// release. Configured idle expiry runs independently of invocation runtimes;
/// an optional count limit evicts the oldest idle instances. High-level run
/// finalization closes eligible sessions by default. Shared admission can be
/// stopped independently of draining and cleanup.
#[derive(Clone, Debug)]
pub struct ManagedConnectionPool(Arc<PoolState>);

impl ManagedConnectionPool {
    pub(crate) fn new(backend: ConnectionManager) -> Self {
        Self(Arc::new(PoolState {
            backend,
            entries: dashmap::DashMap::new(),
            gates: dashmap::DashMap::new(),
            admission: Mutex::default(),
            shutdown_changed: Notify::new(),
            maintenance: Mutex::default(),
            signal: Arc::default(),
            idle_count: Arc::default(),
            retirement_executor: std::sync::OnceLock::new(),
        }))
    }

    /// Bind immutable retention settings to this shared manager.
    ///
    /// Matching calls are idempotent. Conflicting settings fail without changing
    /// another runtime's policy. A positive timeout or configured count limit
    /// starts manager-owned idle maintenance. With both disabled, no service starts.
    /// Run finalization also honors the bound cross-run retention setting.
    /// Call before acquisition; direct unconfigured acquisition binds defaults.
    pub fn configure_retention(&self, core: &CoreConfig) -> Result<(), ConnectionOpenError> {
        self.configure_policy(RetentionPolicy::from(core))
    }

    fn ensure_policy(&self) -> Result<(), ConnectionOpenError> {
        let mut maintenance = self.0.maintenance.lock().expect("maintenance poisoned");
        maintenance
            .policy
            .get_or_insert_with(RetentionPolicy::default);
        Ok(())
    }

    fn gate(&self, key: &ConnectionKey) -> Arc<AsyncMutex<()>> {
        self.0
            .gates
            .entry(key.clone())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Open or reuse a generation, then atomically authorize one task-host execution.
    pub async fn acquire(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        options: &ConnectionOpenOptions,
        run: &ConnectionRun,
    ) -> Result<Option<ConnectionLease>, ConnectionOpenError> {
        self.ensure_policy()?;
        run.ensure_active()?;
        run.bind_pool(self)?;
        let opening = self.opening_scope(key)?;
        self.retirement_handle().map_err(|error| {
            ConnectionOpenError::from(format!(
                "could not prepare connection cleanup executor: {error}"
            ))
        })?;
        let gate = self.gate(key);
        let gate_wait = async {
            match options.deadline {
                Some(deadline) => tokio::time::timeout_at(deadline.into(), gate.lock_owned())
                    .await
                    .map_err(|_| managed_deadline_error()),
                None => Ok(gate.lock_owned().await),
            }
        };
        let _gate = tokio::select! { result = gate_wait => result?, _ = opening.stopped() => return Err(admission::stopped_error()) };
        loop {
            run.ensure_active()?;
            let old = self.0.entries.get(key).map(|entry| entry.value().clone());
            if let Some(entry) = old {
                let retiring = entry
                    .usage
                    .lock()
                    .expect("connection usage poisoned")
                    .retiring;
                let healthy = if retiring || entry.params.as_ref() != Some(params) {
                    false
                } else {
                    self.check_runtime(&entry)?;
                    match options.deadline {
                        Some(deadline) => {
                            tokio::time::timeout_at(deadline.into(), entry.connection.lock())
                                .await
                                .map_err(|_| managed_deadline_error())?
                                .is_alive()
                        }
                        None => entry.connection.lock().await.is_alive(),
                    }
                };
                if retiring || !healthy || entry.params.as_ref() != Some(params) {
                    self.start_retirement(
                        &entry,
                        if entry.params.as_ref() != Some(params) {
                            ConnectionCloseReason::ParameterChange
                        } else {
                            ConnectionCloseReason::Unhealthy
                        },
                    );
                    self.observe_retirement(&entry, options).await?;
                }
            }
            let connection = self
                .0
                .backend
                .open_connection_with_admission(key, params, options, &opening)
                .await?;
            let Some(connection) = connection else {
                return Ok(None);
            };
            let mut entry = self
                .0
                .entries
                .entry(key.clone())
                .or_insert_with(|| {
                    Entry::new(
                        key.clone(),
                        Some(params.clone()),
                        connection.clone(),
                        Arc::downgrade(&self.0.signal),
                        self.0.idle_count.clone(),
                    )
                })
                .clone();
            if !Arc::ptr_eq(&entry.connection, &connection) {
                let fresh = Entry::new(
                    key.clone(),
                    Some(params.clone()),
                    connection,
                    Arc::downgrade(&self.0.signal),
                    self.0.idle_count.clone(),
                );
                self.0.entries.insert(key.clone(), fresh.clone());
                entry = fresh;
            }
            opening.track_entry(entry.clone());
            if let Some(mut lease) = ConnectionLease::try_new(entry.clone(), Some(run)) {
                lease.handle.cleanup = Some(options.cleanup.clone());
                return Ok(Some(lease));
            }
            if let Err(error) = run.ensure_active() {
                self.start_retirement(&entry, self.rejected_access_reason());
                return Err(error);
            }
            self.observe_retirement(&entry, options).await?;
        }
    }

    async fn observe_retirement(
        &self,
        entry: &Entry,
        options: &ConnectionOpenOptions,
    ) -> Result<(), ConnectionOpenError> {
        let completed = match options.deadline {
            Some(deadline) => tokio::time::timeout_at(deadline.into(), entry.wait_retired())
                .await
                .ok(),
            None => Some(entry.wait_retired().await),
        };
        if completed == Some(true) {
            return Ok(());
        }
        let mut error = if completed.is_none() {
            managed_deadline_error()
        } else {
            ConnectionOpenError::from("managed connection retirement is unconfirmed")
        };
        error.local_termination_confirmed = false;
        error.cleanup_close = entry.close_snapshot().map(Box::new);
        error.cleanup_error = error
            .cleanup_close
            .as_ref()
            .and_then(|close| close.error.clone());
        Err(error)
    }

    /// Retained backends may depend on their opening runtime. Do not silently
    /// transfer an idle-managed session to an unrelated executor.
    fn check_runtime(&self, entry: &Entry) -> Result<(), ConnectionOpenError> {
        if self.has_idle_maintenance()
            && entry
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.id() != tokio::runtime::Handle::current().id())
        {
            return Err(ConnectionOpenError::new(
                super::ConnectionFailureKind::Permanent,
                "idle-managed connections cannot be reused across different Tokio runtimes; use one persistent runtime",
            ));
        }
        Ok(())
    }

    fn start_retirement(
        &self,
        entry: &Arc<Entry>,
        reason: ConnectionCloseReason,
    ) -> ConnectionCloseHandle {
        self.start_retirement_with_budget(entry, reason, None)
    }

    fn start_retirement_with_budget(
        &self,
        entry: &Arc<Entry>,
        reason: ConnectionCloseReason,
        budget: Option<Arc<super::ConnectionCleanupBudget>>,
    ) -> ConnectionCloseHandle {
        let (deferred, reason) = {
            let mut usage = entry.usage.lock().expect("connection usage poisoned");
            let mut count = entry.idle_count.lock().expect("idle count poisoned");
            let reason = *usage.retirement_reason.get_or_insert(reason);
            usage.retiring = true;
            if usage.idle_since.take().is_some() {
                *count -= 1;
            }
            (!usage.leases.is_empty() || usage.operations > 0, reason)
        };
        entry.notify_changed();
        let mut retirement = entry
            .retirement
            .lock()
            .expect("connection retirement poisoned");
        if let Some(close) = &retirement.close {
            return close.clone();
        }
        let close = ConnectionCloseHandle::new(&entry.key, Some(entry.generation), reason);
        close.request();
        close.set_deferred_active_use(deferred);
        retirement.close = Some(close.clone());
        retirement.budget = budget;
        self.dispatch_retirement(entry.clone(), close.clone());
        close
    }

    /// Replace a generation after revoking the requesting execution's old access.
    pub async fn replace(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        run: &ConnectionRun,
        previous: Option<&ConnectionHandle>,
    ) -> Result<Option<ConnectionLease>, ConnectionOpenError> {
        self.ensure_policy()?;
        run.ensure_active()?;
        run.bind_pool(self)?;
        let opening = self.opening_scope(key)?;
        self.retirement_handle().map_err(|error| {
            ConnectionOpenError::from(format!(
                "could not prepare connection cleanup executor: {error}"
            ))
        })?;
        let cleanup = previous.and_then(|handle| handle.cleanup.clone());
        if let Some(previous) = previous {
            previous.revoke();
        }
        // A contender holding the gate may itself be waiting for our old lease.
        // Release authorization first; admitted operations remain independently tracked.
        let gate = tokio::select! { gate = self.gate(key).lock_owned() => gate,
        _ = opening.stopped() => return Err(admission::stopped_error()) };
        let entry = self.0.entries.get(key).map(|entry| entry.value().clone());
        if let Some(entry) = entry {
            self.check_runtime(&entry)?;
            self.start_retirement(&entry, ConnectionCloseReason::Replacement);
            if !entry.wait_retired().await {
                let mut error = unconfirmed_error("managed connection retirement is unconfirmed");
                error.cleanup_close = entry.close_snapshot().map(Box::new);
                error.cleanup_error = error
                    .cleanup_close
                    .as_ref()
                    .and_then(|close| close.error.clone());
                return Err(error);
            }
        }
        let pool = self.clone();
        let key = key.clone();
        let params = params.clone();
        let run = run.clone();
        let runtime = tokio::runtime::Handle::current();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (accept, accepted) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("genja-connection-replace".into())
            .spawn(move || {
                let _context = runtime.enter();
                let mut gate = Some(gate);
                let completed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Exactly one fresh opening per verification attempt. Task initial
                    // retry limits and per-attempt timeout are not applied here.
                    let options = ConnectionOpenOptions {
                        max_attempts: 1,
                        ..Default::default()
                    };
                    let connection = match runtime.block_on(
                        pool.0
                            .backend
                            .open_connection_with_admission(&key, &params, &options, &opening),
                    ) {
                        Ok(Some(connection)) => connection,
                        Ok(None) => {
                            let _ = tx.send(Ok(None));
                            return;
                        }
                        Err(error) => {
                            if !error.local_termination_confirmed() {
                                std::mem::forget(gate.take());
                            }
                            let _ = tx.send(Err(error));
                            return;
                        }
                    };
                    let entry = Entry::new(
                        key.clone(),
                        Some(params),
                        connection,
                        Arc::downgrade(&pool.0.signal),
                        pool.0.idle_count.clone(),
                    );
                    opening.track_entry(entry.clone());
                    let Some(mut lease) = ConnectionLease::try_new(entry.clone(), Some(&run))
                    else {
                        pool.0.entries.insert(key, entry.clone());
                        pool.start_retirement(&entry, pool.rejected_access_reason());
                        let error = run.ensure_active().err().unwrap_or_else(|| {
                            ConnectionOpenError::from("connection invocation has finished")
                        });
                        let _ = tx.send(Err(error));
                        return;
                    };
                    lease.handle.cleanup = cleanup;
                    pool.0.entries.insert(key, entry.clone());
                    let sent = tx.send(Ok(Some(lease))).is_ok();
                    if !(sent && accepted.recv().is_ok()) {
                        pool.start_retirement(&entry, ConnectionCloseReason::AbandonedReplacement);
                        if !runtime.block_on(entry.wait_retired()) {
                            std::mem::forget(gate.take());
                        }
                    }
                }));
                if completed.is_err() {
                    std::mem::forget(gate.take());
                }
            })
            .map_err(|error| ConnectionOpenError::from(error.to_string()))?;
        let result = rx
            .await
            .map_err(|_| unconfirmed_error("connection replacement worker failed"))?;
        if result.as_ref().is_ok_and(Option::is_some) {
            accept
                .send(())
                .map_err(|_| unconfirmed_error("connection replacement acceptance failed"))?;
        }
        result
    }

    /// Request timeout retirement without closing beneath another active user.
    ///
    /// Call from a running Tokio runtime. Repeated requests share the generation's
    /// close record. Dropping an observer leaves owned retirement running.
    ///
    /// # Panics
    /// Panics when called outside a Tokio runtime.
    pub fn request_close(&self, handle: ConnectionHandle) -> ConnectionCloseHandle {
        handle.revoke();
        self.start_retirement_with_budget(
            &handle.entry,
            ConnectionCloseReason::TaskTimeout,
            handle.cleanup.clone(),
        )
        .with_gate(self.gate(handle.key()))
    }
}

fn managed_deadline_error() -> ConnectionOpenError {
    let mut error = ConnectionOpenError::new(
        super::ConnectionFailureKind::Permanent,
        "task deadline expired waiting for managed connection usage",
    );
    error.task_deadline_expired = true;
    error
}

fn unconfirmed_error(message: &str) -> ConnectionOpenError {
    let mut error = ConnectionOpenError::from(message);
    error.local_termination_confirmed = false;
    error
}

#[cfg(test)]
mod tests;
