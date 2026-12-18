//! Immutable invocation cleanup observations, separate from host task outcomes.

use super::ConnectionCloseMetadata;
use serde::Serialize;

/// Final disposition of one connection generation at the observation boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunCleanupDisposition {
    /// The backend confirmed local closure.
    Closed,
    /// Closure returned an error.
    Failed,
    /// Local cleanup could not be confirmed before observation ended.
    Unconfirmed,
    /// Closure remains deferred while admitted usage finishes.
    Deferred,
    /// Another active invocation still owns this reusable generation.
    Shared,
    /// Explicit cross-run policy retains this reusable generation.
    Retained,
}

/// One instance's cleanup observation; resolved credentials are never included.
#[derive(Clone, Debug, Serialize)]
pub struct RunCleanupEntry {
    /// Inventory host identity.
    pub hostname: String,
    /// Connection plugin identity.
    pub plugin_name: String,
    /// Generation identity, absent for failed initial-opening diagnostics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Final invocation disposition, unaffected by later backend completion.
    pub disposition: RunCleanupDisposition,
    /// Available local close evidence, absent for intentionally retained/shared sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close: Option<ConnectionCloseMetadata>,
}

/// One invocation's immutable cleanup report, including empty invocations.
#[derive(Clone, Debug, Serialize)]
pub struct RunCleanupReport {
    /// Stable invocation identifier for correlation.
    pub run_id: u64,
    /// One observation per tracked connection instance.
    pub entries: Vec<RunCleanupEntry>,
    /// Total cleanup observation elapsed time in seconds.
    pub elapsed_seconds: f64,
}

impl RunCleanupReport {
    /// Whether required cleanup succeeded; sharing and explicit retention are normal.
    pub fn is_successful(&self) -> bool {
        self.entries.iter().all(|entry| {
            matches!(
                entry.disposition,
                RunCleanupDisposition::Closed
                    | RunCleanupDisposition::Shared
                    | RunCleanupDisposition::Retained
            )
        })
    }
}
