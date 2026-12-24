//! Manager-owned bounded draining, including setup workers outside their waiters.
//! The single observer logs its frozen summary before publishing the report;
//! repeated requests and cancelled waiters do not duplicate or suppress that log.

use super::super::{
    ConnectionCleanupBudget, ConnectionCloseState, RunCleanupDisposition, RunCleanupEntry,
};
use super::*;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{OnceLock, atomic::AtomicBool};
use std::time::{Duration, Instant as Clock};

/// Admitted task-host work still running at the shutdown observation boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShutdownTask {
    /// Inventory host identity.
    pub hostname: String,
    /// Task identity, including child tasks and connection-free work.
    pub task_name: String,
}

/// Immutable manager-wide shutdown observation, separate from invocation results.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionShutdownReport {
    /// Identifier shared by repeated observers of this shutdown operation.
    pub shutdown_id: u64,
    /// Final observations for managed generations and interrupted opening attempts.
    pub entries: Vec<RunCleanupEntry>,
    /// Actual admitted task work that has not completed, including external workers.
    pub pending_tasks: Vec<ShutdownTask>,
    /// Setup operations still owning opening, acceptance, or cleanup work.
    pub pending_openings: Vec<ConnectionKey>,
    /// Total observation time in seconds, bounded by one requested interval.
    pub elapsed_seconds: f64,
}

impl ConnectionShutdownReport {
    /// Whether all tracked local work and required connection cleanup completed.
    /// This does not establish that remote work stopped.
    pub fn is_successful(&self) -> bool {
        self.pending_tasks.is_empty()
            && self.pending_openings.is_empty()
            && self
                .entries
                .iter()
                .all(|entry| entry.disposition == RunCleanupDisposition::Closed)
    }
}

/// Emit aggregate observation counts without parameters or backend diagnostics.
fn log_shutdown_report(report: &ConnectionShutdownReport) {
    let (mut closed, mut failed, mut unconfirmed, mut deferred) = (0, 0, 0, 0);
    for entry in &report.entries {
        match entry.disposition {
            RunCleanupDisposition::Closed => closed += 1,
            RunCleanupDisposition::Failed => failed += 1,
            RunCleanupDisposition::Unconfirmed => unconfirmed += 1,
            RunCleanupDisposition::Deferred => deferred += 1,
            RunCleanupDisposition::Shared | RunCleanupDisposition::Retained => {}
        }
    }
    log::info!(target: "genja::cleanup",
        "finished shutdown: shutdown_id={} total={} closed={} failed={} unconfirmed={} deferred={} pending_tasks={} pending_openings={} elapsed_seconds={:.6}",
        report.shutdown_id, report.entries.len(), closed, failed, unconfirmed, deferred,
        report.pending_tasks.len(), report.pending_openings.len(), report.elapsed_seconds);
}

#[derive(Debug)]
pub(super) struct OpeningState {
    key: ConnectionKey,
    active: AtomicBool,
    closes: Mutex<Vec<(ConnectionCloseHandle, Arc<ConnectionCleanupBudget>)>>,
    entry: Mutex<Option<Arc<Entry>>>,
}

#[derive(Debug)]
struct OpeningOwner {
    pool: ManagedConnectionPool,
    id: u64,
    state: Arc<OpeningState>,
}

impl Drop for OpeningOwner {
    fn drop(&mut self) {
        self.state.active.store(false, Ordering::Release);
        let mut admission = self
            .pool
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        let resolved = self
            .state
            .closes
            .lock()
            .expect("opening observations poisoned")
            .iter()
            .all(|(close, _)| close.snapshot().local_termination_confirmed());
        if admission.shutdown.is_some() || resolved {
            admission.openings.remove(&self.id);
        }
        drop(admission);
        self.pool.0.shutdown_changed.notify_waiters();
    }
}

/// Owned by actual setup workers as well as the caller waiting for them.
#[derive(Clone, Debug)]
pub(crate) struct OpeningScope(Arc<OpeningOwner>);

impl OpeningScope {
    pub(crate) fn check(&self) -> Result<(), ConnectionOpenError> {
        if self.0.pool.is_shutting_down() {
            Err(admission::stopped_error())
        } else {
            Ok(())
        }
    }

    pub(crate) async fn stopped(&self) {
        loop {
            let changed = self.0.pool.0.shutdown_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.0.pool.is_shutting_down() {
                return;
            }
            changed.await;
        }
    }

    pub(crate) fn track_close(
        &self,
        close: ConnectionCloseHandle,
        budget: Arc<ConnectionCleanupBudget>,
    ) {
        self.0
            .state
            .closes
            .lock()
            .expect("opening observations poisoned")
            .push((close, budget));
        self.0.pool.0.shutdown_changed.notify_waiters();
    }

    pub(super) fn track_entry(&self, entry: Arc<Entry>) {
        *self.0.state.entry.lock().expect("opening entry poisoned") = Some(entry);
        self.0.pool.0.shutdown_changed.notify_waiters();
    }
}

#[derive(Debug)]
struct ShutdownState {
    id: u64,
    started: Clock,
    deadline: Clock,
    openings: Vec<Arc<OpeningState>>,
    entries: Mutex<HashMap<u64, Arc<Entry>>>,
    report: OnceLock<ConnectionShutdownReport>,
    changed: Notify,
}

/// Read-only observer of one independently owned manager shutdown operation.
/// Repeated requests share its deadline and immutable report; dropping a waiter
/// does not cancel draining or backend closure.
#[derive(Clone, Debug)]
pub struct ConnectionShutdown(Arc<ShutdownState>);

fn disposition(close: &ConnectionCloseMetadata) -> RunCleanupDisposition {
    if close.local_termination_confirmed() {
        RunCleanupDisposition::Closed
    } else if close.state == ConnectionCloseState::Failed {
        RunCleanupDisposition::Failed
    } else if close.deferred_active_use {
        RunCleanupDisposition::Deferred
    } else {
        RunCleanupDisposition::Unconfirmed
    }
}

impl ConnectionShutdown {
    /// Read the final shutdown report after the existing observation finishes.
    pub fn snapshot(&self) -> Option<ConnectionShutdownReport> {
        self.0.report.get().cloned()
    }

    /// Wait for this operation without starting another cleanup interval.
    pub async fn wait(&self) -> ConnectionShutdownReport {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(report) = self.snapshot() {
                return report;
            }
            changed.await;
        }
    }

    async fn observe(&self, pool: ManagedConnectionPool) {
        let mut frozen = HashMap::<u64, ConnectionCloseMetadata>::new();
        let mut frozen_openings = HashMap::<(usize, usize), ConnectionCloseMetadata>::new();
        loop {
            let changed = pool.0.shutdown_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let entries: Vec<_> = {
                let mut entries = self.0.entries.lock().expect("shutdown entries poisoned");
                for opening in &self.0.openings {
                    if let Some(entry) = opening
                        .entry
                        .lock()
                        .expect("opening entry poisoned")
                        .clone()
                    {
                        entries.entry(entry.generation).or_insert(entry);
                    }
                }
                entries.values().cloned().collect()
            };
            let mut observations = Vec::new();
            let mut all_closed = true;
            let mut wake_at = self.0.deadline;
            for entry in &entries {
                let close = pool.start_retirement(entry, ConnectionCloseReason::Shutdown);
                let mut snapshot = frozen
                    .get(&entry.generation)
                    .cloned()
                    .unwrap_or_else(|| close.snapshot());
                let budget = entry
                    .retirement
                    .lock()
                    .expect("connection retirement poisoned")
                    .budget
                    .clone();
                if let Some(budget) = budget {
                    let remaining = budget
                        .remaining()
                        .min(budget.limit().saturating_sub(snapshot.elapsed));
                    if remaining.is_zero() {
                        frozen
                            .entry(entry.generation)
                            .or_insert_with(|| snapshot.clone());
                    } else {
                        wake_at = wake_at.min(
                            Clock::now()
                                .checked_add(remaining)
                                .unwrap_or(self.0.deadline),
                        );
                    }
                }
                if let Some(observed) = frozen.get(&entry.generation) {
                    snapshot = observed.clone();
                }
                all_closed &= snapshot.local_termination_confirmed()
                    || frozen.contains_key(&entry.generation)
                    || matches!(
                        snapshot.state,
                        ConnectionCloseState::Failed | ConnectionCloseState::Unconfirmed
                    );
                observations.push(RunCleanupEntry {
                    hostname: entry.key.hostname.clone(),
                    plugin_name: entry.key.plugin_name.clone(),
                    generation: Some(entry.generation),
                    disposition: disposition(&snapshot),
                    close: Some(snapshot),
                });
            }
            drop(entries);
            let mut pending_openings = Vec::new();
            for (opening_index, opening) in self.0.openings.iter().enumerate() {
                if opening.active.load(Ordering::Acquire) {
                    pending_openings.push(opening.key.clone());
                }
                for (attempt_index, (close, budget)) in opening
                    .closes
                    .lock()
                    .expect("opening observations poisoned")
                    .iter()
                    .enumerate()
                {
                    let key = (opening_index, attempt_index);
                    let snapshot = frozen_openings
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| close.snapshot());
                    if snapshot.state == ConnectionCloseState::NotRequired {
                        continue;
                    }
                    let remaining = budget
                        .remaining()
                        .min(budget.limit().saturating_sub(snapshot.elapsed));
                    if remaining.is_zero() {
                        frozen_openings
                            .entry(key)
                            .or_insert_with(|| snapshot.clone());
                    } else {
                        wake_at = wake_at.min(
                            Clock::now()
                                .checked_add(remaining)
                                .unwrap_or(self.0.deadline),
                        );
                    }
                    all_closed &= snapshot.local_termination_confirmed()
                        || frozen_openings.contains_key(&key)
                        || matches!(
                            snapshot.state,
                            ConnectionCloseState::Failed | ConnectionCloseState::Unconfirmed
                        );
                    observations.push(RunCleanupEntry {
                        hostname: snapshot.hostname.clone(),
                        plugin_name: snapshot.plugin_name.clone(),
                        generation: None,
                        disposition: disposition(&snapshot),
                        close: Some(snapshot),
                    });
                }
            }
            let mut pending_tasks: Vec<_> = pool
                .0
                .admission
                .lock()
                .expect("connection admission poisoned")
                .work
                .values()
                .cloned()
                .collect();
            if Clock::now() >= self.0.deadline
                || (all_closed && pending_openings.is_empty() && pending_tasks.is_empty())
            {
                observations.sort_by(|a, b| {
                    (&a.hostname, &a.plugin_name, a.generation).cmp(&(
                        &b.hostname,
                        &b.plugin_name,
                        b.generation,
                    ))
                });
                pending_tasks
                    .sort_by(|a, b| (&a.hostname, &a.task_name).cmp(&(&b.hostname, &b.task_name)));
                let report = ConnectionShutdownReport {
                    shutdown_id: self.0.id,
                    entries: observations,
                    pending_tasks,
                    pending_openings,
                    elapsed_seconds: self.0.started.elapsed().as_secs_f64(),
                };
                // This operation has one owned observer. Log before publication so
                // waiters can inspect the summary as soon as they receive the report.
                log_shutdown_report(&report);
                let _ = self.0.report.set(report);
                self.0.changed.notify_waiters();
                return;
            }
            tokio::select! { _ = changed => {}, _ = tokio::time::sleep_until(wake_at.into()) => {} }
        }
    }
}

impl ManagedConnectionPool {
    pub(super) fn rejected_access_reason(&self) -> ConnectionCloseReason {
        if self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned")
            .shutdown
            .is_some()
        {
            ConnectionCloseReason::Shutdown
        } else {
            ConnectionCloseReason::RunFinalization
        }
    }

    pub(super) fn opening_scope(
        &self,
        key: &ConnectionKey,
    ) -> Result<OpeningScope, ConnectionOpenError> {
        let mut admission = self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        if admission.stopped {
            return Err(admission::stopped_error());
        }
        let id = next_id();
        let state = Arc::new(OpeningState {
            key: key.clone(),
            active: AtomicBool::new(true),
            closes: Mutex::default(),
            entry: Mutex::default(),
        });
        admission.openings.insert(id, state.clone());
        Ok(OpeningScope(Arc::new(OpeningOwner {
            pool: self.clone(),
            id,
            state,
        })))
    }

    /// Stop admission and idle maintenance, retire managed sessions, and observe
    /// actual task/setup work within one total interval. Repeated requests reuse
    /// the first operation and never reset its deadline or repeat backend closes.
    /// Existing task-host leases stay usable until released. This operation drains
    /// admitted work naturally; it does not forcibly terminate active task bodies.
    ///
    /// # Panics
    /// Panics for zero or a clock-unrepresentable observation interval.
    pub fn request_shutdown(
        &self,
        timeout: Duration,
    ) -> Result<ConnectionShutdown, ConnectionOpenError> {
        let started = Clock::now();
        assert!(
            !timeout.is_zero(),
            "shutdown observation interval must be positive"
        );
        let deadline = started
            .checked_add(timeout)
            .expect("shutdown interval exceeds clock range");
        let executor = self
            .retirement_handle()
            .map_err(ConnectionOpenError::from)?;
        let mut admission = self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        if let Some(shutdown) = &admission.shutdown {
            return Ok(shutdown.clone());
        }
        admission.stopped = true;
        let shutdown = ConnectionShutdown(Arc::new(ShutdownState {
            id: next_id(),
            started,
            deadline,
            openings: admission.openings.values().cloned().collect(),
            entries: Mutex::new(
                self.0
                    .entries
                    .iter()
                    .map(|entry| (entry.generation, entry.value().clone()))
                    .collect(),
            ),
            report: OnceLock::new(),
            changed: Notify::new(),
        }));
        admission.shutdown = Some(shutdown.clone());
        drop(admission);
        self.0.signal.stop();
        self.0.shutdown_changed.notify_waiters();
        let observer = shutdown.clone();
        let pool = self.clone();
        executor.spawn(async move {
            observer.observe(pool).await;
        });
        Ok(shutdown)
    }
}
