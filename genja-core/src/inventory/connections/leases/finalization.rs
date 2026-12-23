//! Idempotent run ownership release and bounded, independently owned observation.

use super::super::{
    ConnectionCloseState, RunCleanupDisposition, RunCleanupEntry, RunCleanupReport,
};
use super::*;
use std::sync::OnceLock;
use std::time::{Duration, Instant as Clock};

#[derive(Debug)]
enum Plan {
    Retained(Arc<Entry>),
    Shared(Arc<Entry>),
    Close(
        Arc<Entry>,
        ConnectionCloseHandle,
        Option<Arc<super::super::ConnectionCleanupBudget>>,
    ),
}

enum Action {
    Close,
    Shared,
    Retained,
}

#[derive(Debug)]
struct FinalizationState {
    run_id: u64,
    started: Clock,
    deadline: Clock,
    plans: Vec<Plan>,
    report: OnceLock<RunCleanupReport>,
    changed: Notify,
}

/// Read-only observer for one invocation's finalization.
///
/// Repeated requests share the same operation and total observation deadline.
/// Dropping an observer does not stop cleanup. Final reports are immutable even
/// if a backend completes after the observation deadline.
#[derive(Clone, Debug)]
pub struct ConnectionRunFinalization(Arc<FinalizationState>);

impl ConnectionRunFinalization {
    /// Return the final report once observation has completed.
    pub fn snapshot(&self) -> Option<RunCleanupReport> {
        self.0.report.get().cloned()
    }

    /// Observe the invocation's existing cleanup interval without resetting it.
    pub async fn wait(&self) -> RunCleanupReport {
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

    fn publish(&self) {
        let entries = self
            .0
            .plans
            .iter()
            .map(|plan| {
                let (entry, disposition, close) = match plan {
                    Plan::Retained(entry) => (entry, RunCleanupDisposition::Retained, None),
                    Plan::Shared(entry) => (entry, RunCleanupDisposition::Shared, None),
                    Plan::Close(entry, close, _) => {
                        let snapshot = close.snapshot();
                        let disposition = if snapshot.local_termination_confirmed() {
                            RunCleanupDisposition::Closed
                        } else if snapshot.state == ConnectionCloseState::Failed {
                            RunCleanupDisposition::Failed
                        } else if snapshot.deferred_active_use {
                            RunCleanupDisposition::Deferred
                        } else {
                            RunCleanupDisposition::Unconfirmed
                        };
                        (entry, disposition, Some(snapshot))
                    }
                };
                RunCleanupEntry {
                    hostname: entry.key.hostname.clone(),
                    plugin_name: entry.key.plugin_name.clone(),
                    generation: Some(entry.generation),
                    disposition,
                    close,
                }
            })
            .collect();
        let _ = self.0.report.set(RunCleanupReport {
            run_id: self.0.run_id,
            entries,
            elapsed_seconds: self.0.started.elapsed().as_secs_f64(),
        });
        self.0.changed.notify_waiters();
    }

    async fn observe(&self) {
        for plan in &self.0.plans {
            if let Plan::Close(_, close, budget) = plan {
                let mut deadline = self.0.deadline;
                if let Some(budget) = budget {
                    // Existing task-timeout cleanup receives no fresh interval.
                    let elapsed = close.snapshot().elapsed;
                    let remaining = budget
                        .remaining()
                        .min(budget.limit().saturating_sub(elapsed));
                    deadline = deadline.min(
                        Clock::now()
                            .checked_add(remaining)
                            .unwrap_or_else(Clock::now),
                    );
                }
                if deadline > Clock::now() {
                    let _ = tokio::time::timeout_at(deadline.into(), close.wait()).await;
                }
            }
        }
        self.publish();
    }
}

impl ManagedConnectionPool {
    /// Release one run's ownership and request eligible cleanup exactly once.
    ///
    /// All close callbacks are independently owned and bounded by the pool's
    /// cleanup executor. Observation uses one total `timeout` interval, not an
    /// interval per instance. Other active run owners remain protected. Explicit
    /// cross-run policy retains reusable, unused instances. Active residual work
    /// without another owner is retired and closed only after its final usage ends.
    ///
    /// This does not block or run backend code on the caller. Managed acquisition
    /// prepares the executor before any lease can require drop cleanup.
    ///
    /// # Panics
    /// Panics for a zero or clock-unrepresentable observation interval, or when
    /// the run belongs to another pool.
    pub fn request_run_finalization(
        &self,
        run: &ConnectionRun,
        timeout: Duration,
    ) -> ConnectionRunFinalization {
        let started = Clock::now();
        assert!(
            !timeout.is_zero(),
            "run cleanup observation interval must be positive"
        );
        let deadline = started
            .checked_add(timeout)
            .expect("run cleanup interval exceeds clock range");
        let mut ledger = run.0.ledger.lock().expect("run ownership poisoned");
        assert!(
            ledger
                .pool
                .as_ref()
                .is_none_or(|owner| Weak::ptr_eq(owner, &Arc::downgrade(&self.0))),
            "run finalization must use its owning shared manager"
        );
        if let Some(finalization) = &ledger.finalization {
            return finalization.clone();
        }
        ledger.finished = true;
        let retain = self.reuse_across_runs();
        let mut plans = Vec::with_capacity(ledger.entries.len());
        for entry in &ledger.entries {
            let action = {
                let mut usage = entry.usage.lock().expect("connection usage poisoned");
                usage.runs.remove(&run.id());
                if usage.retiring {
                    Action::Close
                } else if !usage.runs.is_empty() {
                    Action::Shared
                } else if retain && usage.leases.is_empty() && usage.operations == 0 {
                    Action::Retained
                } else {
                    let mut count = entry.idle_count.lock().expect("idle count poisoned");
                    usage
                        .retirement_reason
                        .get_or_insert(ConnectionCloseReason::RunFinalization);
                    usage.retiring = true;
                    if usage.idle_since.take().is_some() {
                        *count -= 1;
                    }
                    Action::Close
                }
            };
            match action {
                Action::Shared => plans.push(Plan::Shared(entry.clone())),
                Action::Retained => plans.push(Plan::Retained(entry.clone())),
                Action::Close => {
                    let close = self
                        .start_retirement(entry, ConnectionCloseReason::RunFinalization)
                        .with_gate(self.gate(&entry.key));
                    let budget = entry
                        .retirement
                        .lock()
                        .expect("connection retirement poisoned")
                        .budget
                        .clone();
                    plans.push(Plan::Close(entry.clone(), close, budget));
                }
            }
        }
        let has_close = plans.iter().any(|plan| matches!(plan, Plan::Close(..)));
        let finalization = ConnectionRunFinalization(Arc::new(FinalizationState {
            run_id: run.id(),
            started,
            deadline,
            plans,
            report: OnceLock::new(),
            changed: Notify::new(),
        }));
        ledger.finalization = Some(finalization.clone());
        drop(ledger);
        if has_close {
            match self.retirement_handle() {
                Ok(executor) => {
                    let observer = finalization.clone();
                    let pool = self.clone();
                    executor.spawn(async move {
                        let _owner = pool;
                        observer.observe().await;
                    });
                }
                Err(_) => finalization.publish(),
            }
        } else {
            finalization.publish();
        }
        finalization
    }
}
