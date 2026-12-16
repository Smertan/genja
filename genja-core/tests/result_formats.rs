use genja_core::inventory::{ConnectionCloseOperation, ConnectionCloseReason, ConnectionKey};
use genja_core::task::{HostTaskResult, TaskFailure, TaskFailureKind, TaskResults, TaskSuccess};
use serde_json::{Value, json};

#[test]
fn normalized_outcomes_are_snake_case_and_raw_outcomes_keep_rust_names_recursively() {
    let close = ConnectionCloseOperation::new(
        &ConnectionKey::new("failed-host", "ssh"),
        Some(42),
        ConnectionCloseReason::TaskTimeout,
    );
    close.complete(Err("close failed".into()));
    let diagnostic = close.handle().snapshot();
    let mut results = TaskResults::new("formats");
    results.insert_host_result(
        "passed-host",
        HostTaskResult::passed(TaskSuccess::new().with_summary("ok")),
    );
    results.insert_host_result(
        "warning-host",
        HostTaskResult::passed_with_warnings(TaskSuccess::new().with_warning("check state")),
    );
    results.insert_host_result(
        "failed-host",
        HostTaskResult::failed(
            TaskFailure::new(genja_core::GenjaError::Message("task timed out".into()))
                .with_kind(TaskFailureKind::Timeout)
                .with_details(json!({"connection_close": diagnostic})),
        ),
    );
    results.insert_host_result(
        "skipped-host",
        HostTaskResult::skipped_with_reason("unavailable"),
    );
    results.insert_sub_task("child", results.clone());
    let normalized: Value = serde_json::from_str(&results.to_json_string().unwrap()).unwrap();
    let raw: Value = serde_json::from_str(&results.to_raw_json_string().unwrap()).unwrap();
    let pretty: Value = serde_json::from_str(&results.to_pretty_json_string().unwrap()).unwrap();
    assert_eq!(normalized, pretty);
    for (normal_node, raw_node) in [
        (&normalized, &raw),
        (
            &normalized["sub_tasks"]["child"],
            &raw["sub_tasks"]["child"],
        ),
    ] {
        for (host, lower, rust) in [
            ("passed-host", "passed", "Passed"),
            ("warning-host", "passed_with_warnings", "PassedWithWarnings"),
            ("failed-host", "failed", "Failed"),
            ("skipped-host", "skipped", "Skipped"),
        ] {
            let normal_outcome = &normal_node["hosts"][host]["outcome"];
            let raw_outcome = &raw_node["hosts"][host]["outcome"];
            assert!(normal_outcome.get(lower).is_some());
            assert!(normal_outcome.get(rust).is_none());
            assert!(raw_outcome.get(rust).is_some());
            assert!(raw_outcome.get(lower).is_none());
        }
        assert_eq!(
            normal_node["hosts"]["failed-host"]["outcome"]["failed"]["message"],
            "task timed out"
        );
        assert_eq!(
            normal_node["hosts"]["failed-host"]["outcome"]["failed"]["details"]["connection_close"],
            raw_node["hosts"]["failed-host"]["outcome"]["Failed"]["details"]["connection_close"]
        );
    }
}
