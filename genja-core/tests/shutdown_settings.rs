//! Shutdown durations preserve strict scalar types and numeric-seconds serialization.

use genja_core::{Settings, settings::CoreConfig};
use serde_json::json;
use std::time::Duration;

#[test]
fn shutdown_defaults_and_file_round_trips_use_numeric_seconds() {
    assert_eq!(
        CoreConfig::default().shutdown_timeout(),
        Duration::from_secs(30)
    );
    let directory = tempfile::tempdir().unwrap();
    let core = CoreConfig::builder()
        .shutdown_timeout(Duration::from_millis(125))
        .build();
    let value = serde_json::to_value(&core).unwrap();
    assert_eq!(value["shutdown_timeout"], 0.125);
    for (extension, contents) in [
        (
            "json",
            serde_json::to_string(&json!({"core":value})).unwrap(),
        ),
        (
            "yaml",
            serde_yaml::to_string(&json!({"core":value})).unwrap(),
        ),
    ] {
        let path = directory.path().join(format!("settings.{extension}"));
        std::fs::write(&path, contents).unwrap();
        let settings = Settings::from_file(path.to_str().unwrap()).unwrap();
        assert_eq!(
            settings.core().shutdown_timeout(),
            Duration::from_millis(125)
        );
    }
}

#[test]
fn invalid_shutdown_settings_are_rejected_in_json_and_yaml_files() {
    let directory = tempfile::tempdir().unwrap();
    for invalid in [
        json!(null),
        json!(true),
        json!("30"),
        json!(0),
        json!(-1),
        json!(1e300),
        json!([]),
    ] {
        let value = json!({"core":{"shutdown_timeout":invalid}});
        assert!(serde_json::from_value::<Settings>(value.clone()).is_err());
        for (extension, contents) in [
            ("json", serde_json::to_string(&value).unwrap()),
            ("yaml", serde_yaml::to_string(&value).unwrap()),
        ] {
            let path = directory.path().join(format!("invalid.{extension}"));
            std::fs::write(&path, contents).unwrap();
            assert!(
                Settings::from_file(path.to_str().unwrap()).is_err(),
                "{invalid}"
            );
        }
    }
}
