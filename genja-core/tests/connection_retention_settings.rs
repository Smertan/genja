use genja_core::Settings;
use genja_core::settings::CoreConfig;
use serde_json::{Value, json};
use std::time::Duration;

#[test]
fn empty_yaml_uses_defaults_and_multiple_documents_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.yaml");
    for contents in ["", "# optional settings\n"] {
        std::fs::write(&path, contents).unwrap();
        let settings = Settings::from_file(path.to_str().unwrap()).unwrap();
        assert_eq!(settings.core().connection_idle_timeout(), None);
    }
    for contents in ["null", "[]", "{}\n---\n{}"] {
        std::fs::write(&path, contents).unwrap();
        assert!(Settings::from_file(path.to_str().unwrap()).is_err());
    }
}

#[test]
fn omitted_and_null_retention_settings_preserve_unbounded_defaults() {
    for value in [
        json!({}),
        json!({"raise_on_error": true}),
        json!({
            "connection_idle_timeout": null, "max_idle_connections": null,
            "reuse_connections_across_runs": false,
        }),
    ] {
        let core: CoreConfig = serde_json::from_value(value).unwrap();
        assert_eq!(core.connection_idle_timeout(), None);
        assert_eq!(core.max_idle_connections(), None);
        assert!(!core.reuse_connections_across_runs());
        let wire = serde_json::to_value(&core).unwrap();
        assert!(wire["connection_idle_timeout"].is_null());
        assert!(wire["max_idle_connections"].is_null());
        assert_eq!(wire["reuse_connections_across_runs"], false);
    }
    let core = CoreConfig::default();
    assert_eq!(core.connection_idle_timeout(), None);
    assert_eq!(core.max_idle_connections(), None);
    let yaml: CoreConfig =
        serde_yaml::from_str("connection_idle_timeout: null\nmax_idle_connections: null\n")
            .unwrap();
    assert_eq!(yaml.connection_idle_timeout(), None);
}

#[test]
fn retention_round_trips_numeric_seconds_counts_and_reuse_through_files() {
    let directory = tempfile::tempdir().unwrap();
    for capacity in [None, Some(0), Some(10_000), Some(usize::MAX)] {
        let core = CoreConfig::builder()
            .raise_on_error(true)
            .connection_idle_timeout(Duration::from_millis(125))
            .max_idle_connections(capacity)
            .reuse_connections_across_runs(true)
            .build();
        let wire = serde_json::to_value(&core).unwrap();
        assert_eq!(wire["connection_idle_timeout"], 0.125);
        for (extension, contents) in [
            (
                "json",
                serde_json::to_string(&json!({"core": wire.clone()})).unwrap(),
            ),
            (
                "yaml",
                serde_yaml::to_string(&json!({"core": wire.clone()})).unwrap(),
            ),
        ] {
            let path = directory.path().join(format!("settings.{extension}"));
            std::fs::write(&path, contents).unwrap();
            let settings = Settings::from_file(path.to_str().unwrap()).unwrap();
            assert!(settings.core().raise_on_error());
            assert_eq!(
                settings.core().connection_idle_timeout(),
                Some(Duration::from_millis(125))
            );
            assert_eq!(settings.core().max_idle_connections(), capacity);
            assert!(settings.core().reuse_connections_across_runs());
            let serialized = serde_json::to_value(settings.core()).unwrap();
            assert_eq!(serialized, wire);
        }
    }
}

#[test]
fn optional_builder_values_can_be_reset_and_one_nanosecond_is_valid() {
    let core = CoreConfig::builder()
        .connection_idle_timeout(Some(Duration::from_nanos(1)))
        .max_idle_connections(Some(64))
        .build();
    let wire = serde_json::to_value(&core).unwrap();
    let decoded: CoreConfig = serde_json::from_value(wire).unwrap();
    assert_eq!(
        decoded.connection_idle_timeout(),
        Some(Duration::from_nanos(1))
    );
    let disabled = CoreConfig::builder()
        .connection_idle_timeout(Duration::from_secs(120))
        .max_idle_connections(64)
        .connection_idle_timeout(None)
        .max_idle_connections(None)
        .build();
    assert_eq!(disabled.connection_idle_timeout(), None);
    assert_eq!(disabled.max_idle_connections(), None);
}

#[test]
fn invalid_retention_values_are_rejected_without_numeric_or_boolean_coercion() {
    let invalid = [
        (
            "connection_idle_timeout",
            vec![
                json!(0),
                json!(-1),
                json!(true),
                json!(false),
                json!("120"),
                json!(1e-300),
                json!(1e300),
                json!([]),
                json!({}),
            ],
        ),
        (
            "max_idle_connections",
            vec![
                json!(-1),
                json!(true),
                json!(false),
                json!(1.0),
                json!(1.5),
                json!("64"),
                json!(1e30),
                json!([]),
            ],
        ),
        (
            "reuse_connections_across_runs",
            vec![Value::Null, json!(0), json!(1), json!("true")],
        ),
    ];
    for (field, values) in invalid {
        for value in values {
            let error = serde_json::from_value::<CoreConfig>(json!({field: value})).unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
    }
    for number in [".nan", ".inf", "-.inf"] {
        let error =
            serde_yaml::from_str::<CoreConfig>(&format!("connection_idle_timeout: {number}\n"))
                .unwrap_err();
        assert!(
            error.to_string().contains("connection_idle_timeout"),
            "{error}"
        );
    }
}

#[test]
fn file_loading_preserves_strict_retention_scalar_types() {
    let directory = tempfile::tempdir().unwrap();
    for (field, value) in [
        ("connection_idle_timeout", json!(true)),
        ("connection_idle_timeout", json!("120")),
        ("max_idle_connections", json!(false)),
        ("max_idle_connections", json!(1.0)),
        ("max_idle_connections", json!(1.5)),
        ("max_idle_connections", json!("64")),
        ("reuse_connections_across_runs", json!(1)),
        ("reuse_connections_across_runs", json!("true")),
    ] {
        let document = json!({"core": {field: value}});
        for (extension, contents) in [
            ("json", serde_json::to_string(&document).unwrap()),
            ("yaml", serde_yaml::to_string(&document).unwrap()),
        ] {
            let path = directory.path().join(format!("invalid.{extension}"));
            std::fs::write(&path, contents).unwrap();
            let error = Settings::from_file(path.to_str().unwrap()).unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
    }
    for number in [".nan", ".inf", "-.inf"] {
        let path = directory.path().join("nonfinite.yaml");
        std::fs::write(
            &path,
            format!("core:\n  connection_idle_timeout: {number}\n"),
        )
        .unwrap();
        let error = Settings::from_file(path.to_str().unwrap()).unwrap_err();
        assert!(
            error.to_string().contains("connection_idle_timeout"),
            "{error}"
        );
    }
}

#[test]
fn cross_run_retention_requires_idle_expiry_and_unknown_fields_stay_invalid() {
    for value in [
        json!({"reuse_connections_across_runs": true}),
        json!({"reuse_connections_across_runs": true, "connection_idle_timeout": null}),
    ] {
        let error = serde_json::from_value::<CoreConfig>(value).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires a positive connection_idle_timeout")
        );
    }
    assert!(serde_json::from_value::<CoreConfig>(json!({"connection_idle_timout": 120})).is_err());
    assert!(
        std::panic::catch_unwind(|| CoreConfig::builder().connection_idle_timeout(Duration::ZERO))
            .is_err()
    );
    assert!(
        std::panic::catch_unwind(|| CoreConfig::builder().connection_idle_timeout(Duration::MAX))
            .is_err()
    );
    assert!(
        std::panic::catch_unwind(|| CoreConfig::builder()
            .reuse_connections_across_runs(true)
            .build())
        .is_err()
    );
    let enabled = CoreConfig::builder()
        .reuse_connections_across_runs(true)
        .connection_idle_timeout(Duration::from_secs(120))
        .build();
    assert!(enabled.reuse_connections_across_runs());
}
