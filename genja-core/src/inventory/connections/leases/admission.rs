//! One-way shared admission state, separate from draining and backend closure.

use super::*;

#[derive(Debug, Default)]
pub(super) struct AdmissionState {
    pub(super) stopped: bool,
    pub(super) shutdown: Option<super::shutdown::ConnectionShutdown>,
    pub(super) openings: std::collections::HashMap<u64, Arc<super::shutdown::OpeningState>>,
    pub(super) work: std::collections::HashMap<u64, super::shutdown::ShutdownTask>,
}

pub(super) fn stopped_error() -> ConnectionOpenError {
    ConnectionOpenError::new(
        super::super::ConnectionFailureKind::Permanent,
        "managed connection manager is shutting down",
    )
}

impl ManagedConnectionPool {
    /// Admit a run against this manager before any task execution, including
    /// invocations that require no connections. Fails once admission is stopped.
    ///
    /// Cloning the returned scope preserves its identity. Finalization or dropping
    /// its last owner releases run ownership without reopening manager admission.
    pub fn begin_run(&self) -> Result<ConnectionRun, ConnectionOpenError> {
        let run = ConnectionRun::new();
        run.bind_pool(self)?;
        Ok(run)
    }

    /// Irreversibly stop new run and managed lease admission for this manager.
    ///
    /// Returns true only for the first request. All clones and runtime views
    /// sharing this manager observe the same state. Existing usage remains
    /// protected and usable by its admitted task-host lease.
    ///
    /// This is the admission step of shutdown only: it does not drain work,
    /// stop idle maintenance, request backend closure, or wait for cleanup.
    pub fn stop_admission(&self) -> bool {
        let mut state = self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        let first = !state.stopped;
        state.stopped = true;
        drop(state);
        self.0.shutdown_changed.notify_waiters();
        first
    }

    /// Whether the manager's irreversible admission stop has been requested.
    pub fn is_shutting_down(&self) -> bool {
        self.0
            .admission
            .lock()
            .expect("connection admission poisoned")
            .stopped
    }

    /// Wait for the shared admission stop without starting an observation budget.
    pub async fn wait_for_admission_stop(&self) {
        loop {
            let changed = self.0.shutdown_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.is_shutting_down() {
                return;
            }
            changed.await;
        }
    }

    /// Admit one task-host execution independently of whether it uses a connection.
    /// Clones of the returned guard protect independently scheduled actual work.
    pub fn admit_task(
        &self,
        task_name: &str,
        hostname: &str,
    ) -> Result<ConnectionTaskGuard, ConnectionOpenError> {
        let mut state = self
            .0
            .admission
            .lock()
            .expect("connection admission poisoned");
        if state.stopped {
            return Err(stopped_error());
        }
        let id = next_id();
        state.work.insert(
            id,
            super::shutdown::ShutdownTask {
                task_name: task_name.into(),
                hostname: hostname.into(),
            },
        );
        Ok(ConnectionTaskGuard(Arc::new(TaskOwner {
            pool: self.clone(),
            id,
        })))
    }
}

#[derive(Debug)]
struct TaskOwner {
    pool: ManagedConnectionPool,
    id: u64,
}

impl Drop for TaskOwner {
    fn drop(&mut self) {
        self.pool
            .0
            .admission
            .lock()
            .expect("connection admission poisoned")
            .work
            .remove(&self.id);
        self.pool.0.shutdown_changed.notify_waiters();
    }
}

/// Lifetime protection for a task-host execution and its independently running work.
/// Retain clones in the actual worker, rather than only in its waiting future.
#[derive(Clone, Debug)]
pub struct ConnectionTaskGuard(Arc<TaskOwner>);

impl ConnectionTaskGuard {
    /// Whether admission has stopped while this already-admitted work drains.
    pub fn is_shutting_down(&self) -> bool {
        self.0.pool.is_shutting_down()
    }

    /// Observe admission stopping, without extending any cleanup interval.
    pub async fn wait_stopped(&self) {
        loop {
            let changed = self.0.pool.0.shutdown_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.is_shutting_down() {
                return;
            }
            changed.await;
        }
    }

    /// Non-owning access for runtime contexts; keeping it does not prolong work.
    pub fn handle(&self) -> ConnectionTaskHandle {
        ConnectionTaskHandle(Arc::downgrade(&self.0))
    }
}

/// Non-owning reference used to register actual externally scheduled task work.
#[derive(Clone, Debug)]
pub struct ConnectionTaskHandle(Weak<TaskOwner>);

impl ConnectionTaskHandle {
    /// Retain the existing work lifetime while its owning execution is still live.
    pub fn retain(&self) -> Option<ConnectionTaskGuard> {
        self.0.upgrade().map(ConnectionTaskGuard)
    }
}
