//! Cleanup summaries describe the frozen invocation snapshot, not live sessions.

use genja_core::inventory::{RunCleanupDisposition, RunCleanupEntry, RunCleanupReport};
use genja_core::task::RunResults;

#[test]
fn summary_counts_instances_with_each_disposition_and_preserves_detail_identity() {
    use RunCleanupDisposition::*;
    let report = RunCleanupReport {
        run_id: 42,
        entries: [
            Closed,
            Failed,
            Unconfirmed,
            Deferred,
            Shared,
            Retained,
            Closed,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, disposition)| RunCleanupEntry {
            hostname: "router1".into(),
            plugin_name: "ssh".into(),
            generation: Some(index as u64),
            disposition,
            close: None,
        })
        .collect(),
        elapsed_seconds: 0.125,
    };
    let run = RunResults::new(Vec::new(), report);
    let summary = run.cleanup_summary();
    assert_eq!(
        serde_json::to_value(&summary).unwrap(),
        serde_json::json!({
            "run_id": 42, "total": 7, "closed": 2, "failed": 1, "unconfirmed": 1,
            "deferred": 1, "shared": 1, "retained": 1, "elapsed_seconds": 0.125,
        })
    );
    assert_eq!(summary, run.cleanup().summary());
    assert_eq!(
        summary.total,
        summary.closed
            + summary.failed
            + summary.unconfirmed
            + summary.deferred
            + summary.shared
            + summary.retained
    );
    assert!(!run.cleanup().is_successful());
    assert_eq!(run.cleanup_details().len(), 7);
    assert_eq!(run.cleanup_details()[1].generation, Some(1));
    let mut separate_report = run.cleanup().clone();
    separate_report.entries.clear();
    assert_eq!(run.cleanup_summary(), summary);
    // Convenience accessors do not change the serialized report shape.
    let exported: serde_json::Value = serde_json::from_str(&run.to_json_string().unwrap()).unwrap();
    assert_eq!(exported["cleanup"]["entries"].as_array().unwrap().len(), 7);
    assert!(exported["cleanup"].get("summary").is_none());
}

#[test]
fn empty_invocation_has_zero_counts_and_keeps_its_run_identity() {
    let run = RunResults::new(
        Vec::new(),
        RunCleanupReport {
            run_id: 99,
            entries: Vec::new(),
            elapsed_seconds: 0.0,
        },
    );
    assert_eq!(
        serde_json::to_value(run.cleanup_summary()).unwrap(),
        serde_json::json!({
            "run_id": 99, "total": 0, "closed": 0, "failed": 0, "unconfirmed": 0,
            "deferred": 0, "shared": 0, "retained": 0, "elapsed_seconds": 0.0,
        })
    );
    assert!(run.cleanup_details().is_empty());
    assert!(run.cleanup().is_successful());
}
