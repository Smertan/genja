//! One-way shared admission state, separate from draining and backend closure.

use super::*;

#[derive(Debug, Default)]
pub(super) struct AdmissionState {
    pub(super) stopped: bool,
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
}
