//! Manager-owned idle expiry, independent of temporary invocation executors.

use super::*;
use std::sync::Condvar;
use std::time::Duration;

/// Immutable policy identity, including settings implemented by later stages.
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
    fn stop(&self) {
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
    pub(super) fn configure_policy(
        &self,
        policy: RetentionPolicy,
    ) -> Result<(), ConnectionOpenError> {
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
        if let Some(timeout) = policy.idle_timeout {
            start(Arc::downgrade(&self.0), self.0.signal.clone(), timeout)?;
        }
        maintenance.policy = Some(policy);
        Ok(())
    }

    pub(super) fn idle_timeout(&self) -> Option<Duration> {
        self.0
            .maintenance
            .lock()
            .expect("maintenance poisoned")
            .policy
            .as_ref()
            .and_then(|policy| policy.idle_timeout)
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
            usage.retiring = true;
            usage.idle_since = None;
        }
        self.start_retirement(entry, ConnectionCloseReason::IdleExpiry);
        true
    }
}

/// Own the timer driver in a dedicated thread; only weak pool ownership crosses
/// the wait. Active close workers retain their existing independent ownership.
fn start(
    pool: Weak<PoolState>,
    signal: Arc<MaintenanceSignal>,
    timeout: Duration,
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
                    let next = ManagedConnectionPool(pool).expire_idle(timeout, Instant::now());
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
