//! Manager-owned idle expiry and capacity, independent of invocation executors.

use super::*;
use std::sync::Condvar;
use std::time::Duration;

/// Immutable idle maintenance and run-finalization retention policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RetentionPolicy {
    idle_timeout: Option<Duration>,
    maximum: Option<usize>,
    cross_run: bool,
}

impl From<&CoreConfig> for RetentionPolicy {
    fn from(core: &CoreConfig) -> Self {
        Self {
            idle_timeout: core.connection_idle_timeout(),
            maximum: core.max_idle_connections(),
            cross_run: core.reuse_connections_across_runs(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Maintenance {
    pub(super) policy: Option<RetentionPolicy>,
}

#[derive(Debug, Default)]
struct WakeState {
    epoch: u64,
    stopped: bool,
}

/// Generation-counted wakeups prevent a release during a scan being lost at wait.
#[derive(Debug, Default)]
pub(super) struct MaintenanceSignal {
    state: Mutex<WakeState>,
    changed: Condvar,
}

impl MaintenanceSignal {
    pub(super) fn wake(&self) {
        let mut state = self.state.lock().expect("maintenance wake poisoned");
        state.epoch = state.epoch.wrapping_add(1);
        self.changed.notify_one();
    }

    /// Stop scheduling expiry without waiting for backend close operations.
    pub(super) fn stop(&self) {
        let mut state = self.state.lock().expect("maintenance wake poisoned");
        state.stopped = true;
        self.changed.notify_all();
    }

    fn epoch(&self) -> Option<u64> {
        let state = self.state.lock().expect("maintenance wake poisoned");
        (!state.stopped).then_some(state.epoch)
    }

    fn wait(&self, epoch: u64, deadline: Option<Instant>) {
        let mut state = self.state.lock().expect("maintenance wake poisoned");
        while !state.stopped && state.epoch == epoch {
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return;
                }
                let (next, _) = self
                    .changed
                    .wait_timeout(state, remaining)
                    .expect("maintenance wake poisoned");
                state = next;
            } else {
                state = self.changed.wait(state).expect("maintenance wake poisoned");
            }
        }
    }
}

impl Drop for PoolState {
    fn drop(&mut self) {
        self.signal.stop();
    }
}

impl ManagedConnectionPool {
    pub(super) fn reuse_across_runs(&self) -> bool {
        if self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned")
            .shutdown
            .is_some()
        {
            return false;
        }
        self.0
            .maintenance
            .lock()
            .expect("maintenance poisoned")
            .policy
            .as_ref()
            .is_some_and(|policy| policy.cross_run)
    }

    pub(super) fn configure_policy(
        &self,
        policy: RetentionPolicy,
    ) -> Result<(), ConnectionOpenError> {
        let admission = self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        if admission.stopped {
            return Err(super::admission::stopped_error());
        }
        let mut maintenance = self.0.maintenance.lock().expect("maintenance poisoned");
        if let Some(current) = &maintenance.policy {
            return if current == &policy {
                Ok(())
            } else {
                Err(ConnectionOpenError::new(
                    super::super::ConnectionFailureKind::Permanent,
                    "shared connection manager retention settings conflict with its bound policy",
                ))
            };
        }
        if policy.idle_timeout.is_some() || policy.maximum.is_some() {
            start(
                Arc::downgrade(&self.0),
                self.0.signal.clone(),
                policy.clone(),
            )?;
        }
        maintenance.policy = Some(policy);
        Ok(())
    }

    pub(super) fn has_idle_maintenance(&self) -> bool {
        self.0
            .maintenance
            .lock()
            .expect("maintenance poisoned")
            .policy
            .as_ref()
            .is_some_and(|policy| policy.idle_timeout.is_some() || policy.maximum.is_some())
    }

    /// Apply expiry first so expired instances no longer consume idle capacity.
    fn maintain_idle(&self, policy: &RetentionPolicy, now: Instant) -> Option<Instant> {
        let expiry = policy
            .idle_timeout
            .and_then(|timeout| self.expire_idle(timeout, now));
        let capacity = policy
            .maximum
            .and_then(|maximum| self.enforce_capacity(maximum, now));
        match (expiry, capacity) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Retire oldest idle intervals until the shared count is within its limit.
    /// Reacquisition removes an instance from the count before a candidate can be
    /// selected. Busy oldest keys defer capacity selection instead of sacrificing
    /// younger idle sessions; time-based expiry still progresses on other keys.
    fn enforce_capacity(&self, maximum: usize, now: Instant) -> Option<Instant> {
        if *self.0.idle_count.lock().expect("idle count poisoned") <= maximum {
            return None;
        }
        let entries: Vec<_> = self
            .0
            .entries
            .iter()
            .map(|entry| entry.value().clone())
            .collect();
        let mut candidates: Vec<_> = entries
            .into_iter()
            .filter_map(|entry| {
                let idle = {
                    let usage = entry.usage.lock().expect("connection usage poisoned");
                    usage.idle_since.map(|since| (since, usage.idle_epoch))
                };
                idle.map(|(since, epoch)| (since, entry.generation, epoch, entry))
            })
            .collect();
        candidates.sort_unstable_by_key(|(since, generation, _, _)| (*since, *generation));
        for (since, _, epoch, entry) in candidates {
            if *self.0.idle_count.lock().expect("idle count poisoned") <= maximum {
                break;
            }
            {
                let usage = entry.usage.lock().expect("connection usage poisoned");
                if usage.idle_since != Some(since) || usage.idle_epoch != epoch || usage.retiring {
                    continue;
                }
            }
            let Ok(_gate) = self.gate(&entry.key).try_lock_owned() else {
                return Some(now + Duration::from_millis(25));
            };
            self.retire_idle_candidate(
                &entry,
                epoch,
                since,
                ConnectionCloseReason::IdleCapacity,
                Some(maximum),
            );
        }
        None
    }

    /// Scan snapshots, then revalidate due instances under their lifecycle gates.
    /// No backend work or gate waiting occurs under map/usage guards.
    fn expire_idle(&self, timeout: Duration, now: Instant) -> Option<Instant> {
        let entries: Vec<_> = self
            .0
            .entries
            .iter()
            .map(|entry| entry.value().clone())
            .collect();
        let mut next = None;
        for entry in entries {
            let candidate = {
                let usage = entry.usage.lock().expect("connection usage poisoned");
                usage.idle_since.map(|since| (usage.idle_epoch, since))
            };
            let Some((epoch, since)) = candidate else {
                continue;
            };
            let Some(deadline) = since.checked_add(timeout) else {
                continue;
            };
            if deadline > now {
                next = Some(next.map_or(deadline, |current: Instant| current.min(deadline)));
                continue;
            }
            let Ok(_gate) = self.gate(&entry.key).try_lock_owned() else {
                // Acquisition/replacement owns this key. Retry without delaying other keys.
                let retry = now + Duration::from_millis(25);
                next = Some(next.map_or(retry, |current| current.min(retry)));
                continue;
            };
            self.expire_candidate(&entry, epoch, since);
        }
        next
    }

    /// Called with the key's lifecycle gate held. Admission and retirement share
    /// the usage mutex, so a stale epoch or reacquired generation cannot be closed.
    fn expire_candidate(&self, entry: &Arc<Entry>, epoch: u64, since: Instant) -> bool {
        self.retire_idle_candidate(entry, epoch, since, ConnectionCloseReason::IdleExpiry, None)
    }

    /// The count check and idle removal occur together, after usage validation.
    /// All transitions acquire usage before the count, never in reverse order.
    fn retire_idle_candidate(
        &self,
        entry: &Arc<Entry>,
        epoch: u64,
        since: Instant,
        reason: ConnectionCloseReason,
        maximum: Option<usize>,
    ) -> bool {
        if !self
            .0
            .entries
            .get(&entry.key)
            .is_some_and(|current| Arc::ptr_eq(current.value(), entry))
        {
            return false;
        }
        {
            let mut usage = entry.usage.lock().expect("connection usage poisoned");
            if usage.retiring
                || !usage.leases.is_empty()
                || usage.operations != 0
                || usage.idle_epoch != epoch
                || usage.idle_since != Some(since)
            {
                return false;
            }
            let mut count = entry.idle_count.lock().expect("idle count poisoned");
            if maximum.is_some_and(|maximum| *count <= maximum) {
                return false;
            }
            usage.retirement_reason.get_or_insert(reason);
            usage.retiring = true;
            usage.idle_since = None;
            *count -= 1;
        }
        self.start_retirement(entry, reason);
        true
    }
}

/// Own the timer driver in a dedicated thread; only weak pool ownership crosses
/// the wait. Active close workers retain their existing independent ownership.
fn start(
    pool: Weak<PoolState>,
    signal: Arc<MaintenanceSignal>,
    policy: RetentionPolicy,
) -> Result<(), ConnectionOpenError> {
    let (ready, started) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("genja-idle-maintenance".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("genja-idle-runtime")
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = ready.send(Ok(()));
            {
                let _context = runtime.enter();
                while let Some(epoch) = signal.epoch() {
                    let Some(pool) = pool.upgrade() else {
                        break;
                    };
                    let next = ManagedConnectionPool(pool).maintain_idle(&policy, Instant::now());
                    signal.wait(epoch, next);
                }
            }
            runtime.shutdown_timeout(Duration::ZERO);
        })
        .map_err(|error| {
            ConnectionOpenError::from(format!("could not start idle maintenance: {error}"))
        })?;
    started
        .recv()
        .map_err(|_| ConnectionOpenError::from("idle maintenance startup failed"))?
        .map_err(|error| {
            ConnectionOpenError::from(format!("could not build idle maintenance runtime: {error}"))
        })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod capacity_tests;
