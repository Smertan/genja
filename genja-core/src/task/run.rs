//! Invocation results and failures, with task outcomes separate from cleanup.

use super::TaskResults;
use crate::{
    GenjaError,
    inventory::{RunCleanupEntry, RunCleanupReport, RunCleanupSummary},
};
use serde::Serialize;

/// Uniform result for a single task tree or an ordered list of root task trees.
///
/// The list has one root for a single-task call and may be empty for a task list.
/// Subtasks remain inside their parent's `TaskResults`. Cleanup belongs to this
/// invocation, never to individual host outcomes or duplicated on each root.
#[derive(Clone, Debug, Serialize)]
pub struct RunResults {
    task_results: Vec<TaskResults>,
    cleanup: RunCleanupReport,
}

impl RunResults {
    /// Combine collected root results with one final cleanup observation.
    pub fn new(task_results: Vec<TaskResults>, cleanup: RunCleanupReport) -> Self {
        Self {
            task_results,
            cleanup,
        }
    }

    /// Root task results in invocation order, including any collected partial results.
    pub fn task_results(&self) -> &[TaskResults] {
        &self.task_results
    }

    /// Consume the wrapper and return its root results.
    pub fn into_task_results(self) -> Vec<TaskResults> {
        self.task_results
    }

    /// Immutable invocation cleanup report.
    pub fn cleanup(&self) -> &RunCleanupReport {
        &self.cleanup
    }

    /// Instance counts and elapsed observation time from this run's final snapshot.
    /// Includes normal shared/retained outcomes; never rechecks live backend state.
    pub fn cleanup_summary(&self) -> RunCleanupSummary {
        self.cleanup.summary()
    }

    /// Borrow the final instance observations, including available close evidence.
    /// These details are the same entries exposed by `cleanup().entries`.
    pub fn cleanup_details(&self) -> &[RunCleanupEntry] {
        &self.cleanup.entries
    }

    /// Serialize normalized task results and cleanup into an invocation object.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.to_json_value(false)?)
    }

    /// Serialize normalized task results and cleanup with readable indentation.
    pub fn to_pretty_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.to_json_value(false)?)
    }

    /// Serialize task results with native Rust variants and the same cleanup schema.
    pub fn to_raw_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.to_json_value(true)?)
    }

    /// Serialize native task results and cleanup with readable indentation.
    pub fn to_raw_pretty_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.to_json_value(true)?)
    }

    fn to_json_value(&self, raw: bool) -> Result<serde_json::Value, serde_json::Error> {
        let roots: Vec<serde_json::Value> = self
            .task_results
            .iter()
            .map(|root| {
                let encoded = if raw {
                    root.to_raw_json_string()?
                } else {
                    root.to_json_string()?
                };
                serde_json::from_str(&encoded)
            })
            .collect::<Result<_, _>>()?;
        Ok(serde_json::json!({"task_results": roots, "cleanup": self.cleanup}))
    }
}

/// Invocation failure preserving cleanup, collected task results, and original error.
#[derive(Clone, Debug)]
pub struct RunError {
    results: RunResults,
    execution_error: Option<Box<GenjaError>>,
}

impl RunError {
    /// Preserve an invocation's observation without rewriting individual task outcomes.
    pub fn new(results: RunResults, execution_error: Option<GenjaError>) -> Self {
        Self {
            results,
            execution_error: execution_error.map(Box::new),
        }
    }

    /// Collected roots and cleanup evidence, available even when the invocation fails.
    pub fn results(&self) -> &RunResults {
        &self.results
    }

    /// Original runner/execution failure, if one preceded finalization.
    pub fn execution_error(&self) -> Option<&GenjaError> {
        self.execution_error.as_deref()
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(error) = &self.execution_error {
            write!(f, "run execution failed: {error}")?;
        }
        if !self.results.cleanup.is_successful() {
            if self.execution_error.is_some() {
                write!(f, "; ")?;
            }
            write!(f, "run connection cleanup failed or remains unconfirmed")?;
        }
        Ok(())
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.execution_error.as_deref().map(|error| error as _)
    }
}
