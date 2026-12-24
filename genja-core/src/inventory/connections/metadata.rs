//! Diagnostics for initial connection setup and shared local close observations.

use super::ConnectionFailureKind;
use serde::Serialize;

fn is_false(value: &bool) -> bool {
    !*value
}

/// Result of initial connection setup for one task on one host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionOutcome {
    /// A new or inactive connection was successfully opened.
    Opened,
    /// An already-live cached connection was returned without opening.
    CacheReused,
    /// Setup failed before the task body could use a connection.
    Failed,
}

/// Reason initial connection setup stopped with a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStopReason {
    /// An eligible failure reached the configured total attempt limit.
    AttemptsExhausted,
    /// The backend identified a permanent failure.
    PermanentFailure,
    /// Retry eligibility could not be established.
    UnclassifiedFailure,
    /// The overall task deadline expired, possibly during cleanup.
    TaskDeadline,
    /// Relevant local completion or cleanup was not confirmed.
    CleanupUnconfirmed,
}

/// Last initial connection failure, retained even when a later attempt succeeds.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionFailureMetadata {
    /// Backend-established classification; no message matching is performed.
    pub kind: ConnectionFailureKind,
    /// Backend diagnostic, which must not contain credentials.
    pub message: String,
}

/// Observed deadline events during initial connection setup.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectionTimeoutMetadata {
    /// Number of opening attempts whose per-attempt timer expired.
    pub attempt_timeouts: usize,
    /// Whether the overall task deadline ended setup or its cleanup.
    pub task_deadline_expired: bool,
}

/// Cleanup observations during initial setup, excluding subsequent task cleanup.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionCleanupMetadata {
    /// Total task-host cleanup observation budget, shared with later task cleanup.
    pub grace_seconds: f64,
    /// Cumulative time spent observing cleanup during initial connection setup.
    pub elapsed_seconds: f64,
    /// Whether relevant local opening work finished and required cleanup succeeded.
    pub local_termination_confirmed: bool,
    /// Whether the most recent failed/interrupted instance's close returned.
    pub connection_close_observed: bool,
    /// Shared close snapshot, including returned errors and pending active usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close: Option<super::ConnectionCloseMetadata>,
    /// Cleanup cannot establish remote state or cancellation.
    pub external_state_known: bool,
}

/// Initial connection execution summary, nested under host execution metadata.
///
/// Task attempts and session-verification replacements are counted separately.
/// Optional diagnostics are omitted when inapplicable. No per-attempt history is
/// collected; the final failure is retained after successful recovery.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionExecutionMetadata {
    /// Opening attempts started; live cache reuse and lock waits count as zero.
    pub attempts: usize,
    /// Configured total opening attempt limit, including the first.
    pub max_attempts: usize,
    /// Whether setup ultimately returned a live cached connection.
    pub cache_reused: bool,
    /// Final setup outcome; a later task failure does not change this value.
    pub outcome: ConnectionOutcome,
    /// Whether setup succeeded after an earlier connection failure; omitted when false.
    #[serde(skip_serializing_if = "is_false")]
    pub recovered: bool,
    /// Whether an eligible failure reached the opening attempt limit; omitted when false.
    #[serde(skip_serializing_if = "is_false")]
    pub retry_exhausted: bool,
    /// Configured per-attempt seconds, omitted when there is no connection timer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<f64>,
    /// Why setup failed, omitted on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<ConnectionStopReason>,
    /// Last failure, including one recovered by a later opening attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<ConnectionFailureMetadata>,
    /// Deadline events, omitted when none occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<ConnectionTimeoutMetadata>,
    /// Cleanup observations, omitted when cleanup was not needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<ConnectionCleanupMetadata>,
}
