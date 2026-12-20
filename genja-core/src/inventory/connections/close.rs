//! Shared, cancellation-safe observations of one local connection close.

use super::{ConnectionCloseError, ConnectionKey};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, Notify};

/// Why an instance first became unavailable for reuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionCloseReason {
    /// Failed, interrupted, or abandoned initial opening.
    OpeningCleanup,
    /// An executing task exceeded its deadline.
    TaskTimeout,
    /// Resolved connection parameters changed.
    ParameterChange,
    /// A cached instance failed its liveness check.
    Unhealthy,
    /// Verification requires a fresh session.
    Replacement,
    /// A fresh session was opened after its requesting caller disappeared.
    AbandonedReplacement,
    /// A configured idle timeout elapsed after final usage release.
    IdleExpiry,
    /// The configured maximum retained idle connection count was exceeded.
    IdleCapacity,
    /// The final invocation owner finished and cross-run retention is disabled.
    RunFinalization,
    /// Manager-wide shutdown requested closure after admitted usage ends.
    Shutdown,
}

/// State observed for one close operation; no state proves remote termination.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionCloseState {
    /// Local work or close has not finished.
    Pending,
    /// The backend close returned successfully.
    Closed,
    /// The backend close returned an error.
    Failed,
    /// Local completion cannot be established, for example after a backend panic.
    Unconfirmed,
    /// No instance needed closing, for example when its factory supplied none.
    NotRequired,
}

/// Immutable close observation shared by Rust and serialized Python results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionCloseMetadata {
    /// Inventory host identity, excluding resolved credentials.
    pub hostname: String,
    /// Connection plugin identity.
    pub plugin_name: String,
    /// Managed generation, omitted for unmanaged or initial-opening instances.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// First retirement reason; later observers do not replace it.
    pub reason: ConnectionCloseReason,
    /// Current local close outcome.
    pub state: ConnectionCloseState,
    /// Whether local closure was requested.
    pub close_requested: bool,
    /// Whether the backend close returned, including an error return.
    pub close_returned: bool,
    /// Whether the backend close returned successfully.
    pub close_success: bool,
    /// Closure is currently waiting for other leases or admitted operations.
    pub deferred_active_use: bool,
    /// Another acquisition, replacement, or observer holds this key's lifecycle gate.
    pub lifecycle_pending: bool,
    /// Time since the close request, frozen at completion and serialized in seconds.
    #[serde(rename = "elapsed_seconds", serialize_with = "duration_seconds")]
    pub elapsed: Duration,
    /// Backend failure or safe local diagnostic, omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ConnectionCloseError>,
}

fn duration_seconds<S: serde::Serializer>(
    duration: &Duration,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_f64(duration.as_secs_f64())
}

impl ConnectionCloseMetadata {
    /// Whether required local cleanup succeeded and key ownership was released.
    pub fn local_termination_confirmed(&self) -> bool {
        !self.lifecycle_pending
            && matches!(
                self.state,
                ConnectionCloseState::Closed | ConnectionCloseState::NotRequired
            )
    }
}

struct Observation {
    metadata: ConnectionCloseMetadata,
    started: Option<Instant>,
}

struct CloseRecord {
    observation: Mutex<Observation>,
    changed: Notify,
}

/// Read-only clonable observer for a single owned close operation.
///
/// Dropping a waiter never cancels backend work. Custom resolvers create a
/// `ConnectionCloseOperation` and retain it in their owned worker.
/// Multiple waiters observe the same terminal result; completion is idempotent.
#[derive(Clone)]
pub struct ConnectionCloseHandle {
    record: Arc<CloseRecord>,
    gate: Option<Arc<AsyncMutex<()>>>,
}

impl std::fmt::Debug for ConnectionCloseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl ConnectionCloseHandle {
    /// Create an observation before starting owned local cleanup work.
    pub(crate) fn new(
        key: &ConnectionKey,
        generation: Option<u64>,
        reason: ConnectionCloseReason,
    ) -> Self {
        Self {
            record: Arc::new(CloseRecord {
                observation: Mutex::new(Observation {
                    metadata: ConnectionCloseMetadata {
                        hostname: key.hostname.clone(),
                        plugin_name: key.plugin_name.clone(),
                        generation,
                        reason,
                        state: ConnectionCloseState::Pending,
                        close_requested: false,
                        close_returned: false,
                        close_success: false,
                        deferred_active_use: false,
                        lifecycle_pending: false,
                        elapsed: Duration::ZERO,
                        error: None,
                    },
                    started: None,
                }),
                changed: Notify::new(),
            }),
            gate: None,
        }
    }

    /// Record a close request without issuing another backend call.
    pub(crate) fn request(&self) {
        let mut observation = self
            .record
            .observation
            .lock()
            .expect("close observation poisoned");
        if observation.metadata.state == ConnectionCloseState::Pending {
            observation.started.get_or_insert_with(Instant::now);
            observation.metadata.close_requested = true;
        }
    }

    /// Record whether active usage currently prevents the owned worker from closing.
    pub(crate) fn set_deferred_active_use(&self, deferred: bool) {
        let mut observation = self
            .record
            .observation
            .lock()
            .expect("close observation poisoned");
        if observation.metadata.state == ConnectionCloseState::Pending {
            observation.metadata.deferred_active_use = deferred;
        }
    }

    /// Publish a returned backend close result exactly once.
    pub(crate) fn complete(&self, result: Result<(), ConnectionCloseError>) {
        self.request();
        match result {
            Ok(()) => self.finish(ConnectionCloseState::Closed, None),
            Err(error) => self.finish(ConnectionCloseState::Failed, Some(error)),
        }
    }

    /// Publish that no instance required closure, without claiming a close call.
    pub(crate) fn not_required(&self) {
        self.finish(ConnectionCloseState::NotRequired, None);
    }

    /// Publish an unconfirmed outcome without claiming that the backend returned.
    pub(crate) fn unconfirmed(&self, error: impl Into<ConnectionCloseError>) {
        self.request();
        self.finish(ConnectionCloseState::Unconfirmed, Some(error.into()));
    }

    fn finish(&self, state: ConnectionCloseState, error: Option<ConnectionCloseError>) {
        let mut observation = self
            .record
            .observation
            .lock()
            .expect("close observation poisoned");
        if observation.metadata.state != ConnectionCloseState::Pending {
            return;
        }
        observation.metadata.elapsed = observation
            .started
            .map_or(Duration::ZERO, |started| started.elapsed());
        observation.metadata.state = state;
        observation.metadata.close_returned = matches!(
            state,
            ConnectionCloseState::Closed | ConnectionCloseState::Failed
        );
        observation.metadata.close_success = state == ConnectionCloseState::Closed;
        observation.metadata.close_requested = state != ConnectionCloseState::NotRequired;
        observation.metadata.deferred_active_use = false;
        observation.metadata.error = error;
        let warning = matches!(state, ConnectionCloseState::Failed | ConnectionCloseState::Unconfirmed)
            .then(|| format!("connection cleanup: host={:?} plugin={:?} generation={:?} reason={:?} state={:?} diagnostic={}",
                observation.metadata.hostname, observation.metadata.plugin_name,
                observation.metadata.generation, observation.metadata.reason, state,
                if state == ConnectionCloseState::Failed { "backend_close_failed" } else { "local_cleanup_unconfirmed" }));
        drop(observation);
        self.record.changed.notify_waiters();
        if let Some(warning) = warning {
            log::warn!("{warning}");
        }
    }

    fn record_snapshot(&self) -> ConnectionCloseMetadata {
        let observation = self
            .record
            .observation
            .lock()
            .expect("close observation poisoned");
        let mut metadata = observation.metadata.clone();
        if metadata.state == ConnectionCloseState::Pending {
            metadata.elapsed = observation
                .started
                .map_or(Duration::ZERO, |started| started.elapsed());
        }
        metadata
    }

    /// Read the current outcome without waiting or granting cleanup more time.
    pub fn snapshot(&self) -> ConnectionCloseMetadata {
        let mut metadata = self.record_snapshot();
        metadata.lifecycle_pending = self
            .gate
            .as_ref()
            .is_some_and(|gate| gate.try_lock().is_err());
        metadata
    }

    /// Observe shared terminal completion, including owned replacement work.
    ///
    /// Callers bound this future with their existing cumulative cleanup budget.
    pub async fn wait(&self) -> ConnectionCloseMetadata {
        let _gate = match &self.gate {
            Some(gate) => Some(gate.lock().await),
            None => None,
        };
        loop {
            let notified = self.record.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let metadata = self.record_snapshot();
            if metadata.state != ConnectionCloseState::Pending {
                return metadata;
            }
            notified.await;
        }
    }

    pub(super) fn with_gate(mut self, gate: Arc<AsyncMutex<()>>) -> Self {
        self.gate = Some(gate);
        self
    }
}

/// Completion authority retained by a custom resolver's owned cleanup worker.
///
/// Return `handle()` to callers, then move this owner into the worker that calls
/// the backend. Observers cannot publish completion or alter lifecycle facts.
/// Dropping an owner without completion publishes an unconfirmed outcome; it
/// does not call the backend or establish that cleanup succeeded.
pub struct ConnectionCloseOperation {
    handle: ConnectionCloseHandle,
}

impl Drop for ConnectionCloseOperation {
    fn drop(&mut self) {
        self.handle
            .unconfirmed("close operation owner ended without confirming local cleanup");
    }
}

impl ConnectionCloseOperation {
    /// Create a close operation; start its clock when closure is requested.
    pub fn new(
        key: &ConnectionKey,
        generation: Option<u64>,
        reason: ConnectionCloseReason,
    ) -> Self {
        Self {
            handle: ConnectionCloseHandle::new(key, generation, reason),
        }
    }

    /// Obtain a read-only observer that can outlive its requesting caller.
    pub fn handle(&self) -> ConnectionCloseHandle {
        self.handle.clone()
    }

    /// Record the close request without issuing another backend call.
    pub fn request(&self) {
        self.handle.request();
    }

    /// Record whether active usage currently defers the backend call.
    pub fn set_deferred_active_use(&self, deferred: bool) {
        self.handle.set_deferred_active_use(deferred);
    }

    /// Publish the backend close's returned result exactly once.
    pub fn complete(&self, result: Result<(), ConnectionCloseError>) {
        self.handle.complete(result);
    }

    /// Publish that no instance required closure.
    pub fn not_required(&self) {
        self.handle.not_required();
    }

    /// Publish unconfirmed completion without claiming a returned close.
    pub fn unconfirmed(&self, error: impl Into<ConnectionCloseError>) {
        self.handle.unconfirmed(error);
    }
}
