//! Immutable invocation cleanup observations and summaries, separate from host outcomes.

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

/// Counts of connection instances at one invocation's cleanup observation boundary.
///
/// Every entry contributes to exactly one disposition. These are instance counts,
/// not host counts; shared and intentionally retained instances are normal outcomes.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunCleanupSummary {
    /// Invocation identity, matching the detailed report and correlated logs.
    pub run_id: u64,
    /// Number of tracked instances, equal to the sum of all disposition counts.
    pub total: usize,
    /// Instances whose local closure was confirmed.
    pub closed: usize,
    /// Instances whose closure returned an error.
    pub failed: usize,
    /// Instances whose local cleanup could not be confirmed.
    pub unconfirmed: usize,
    /// Instances waiting for admitted usage to end before closure.
    pub deferred: usize,
    /// Instances still owned by another active invocation.
    pub shared: usize,
    /// Instances retained by explicit cross-run policy.
    pub retained: usize,
    /// Total cleanup observation time in seconds, copied from the report.
    pub elapsed_seconds: f64,
}

impl RunCleanupReport {
    /// Summarize this immutable report without consulting live connection state.
    pub fn summary(&self) -> RunCleanupSummary {
        let mut summary = RunCleanupSummary {
            run_id: self.run_id,
            total: self.entries.len(),
            closed: 0,
            failed: 0,
            unconfirmed: 0,
            deferred: 0,
            shared: 0,
            retained: 0,
            elapsed_seconds: self.elapsed_seconds,
        };
        for entry in &self.entries {
            match entry.disposition {
                RunCleanupDisposition::Closed => summary.closed += 1,
                RunCleanupDisposition::Failed => summary.failed += 1,
                RunCleanupDisposition::Unconfirmed => summary.unconfirmed += 1,
                RunCleanupDisposition::Deferred => summary.deferred += 1,
                RunCleanupDisposition::Shared => summary.shared += 1,
                RunCleanupDisposition::Retained => summary.retained += 1,
            }
        }
        summary
    }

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
