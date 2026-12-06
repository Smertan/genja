use super::env_defaults::{
    ENV_INVENTORY_PLUGIN, ENV_LOG_FILE, ENV_LOG_LEVEL, ENV_LOG_TO_CONSOLE, ENV_RAISE_ON_ERROR,
    ENV_RUNNER_PLUGIN, deserialize_bool_loose, get_default_log_file, get_inventory_plugin_config,
    get_log_level_default, get_log_to_console_default, get_runner_plugin_default, parse_bool_loose,
    raise_on_error,
};
use super::{OptionsConfig, RunnerConfig, SSHConfig};
use crate::task::{TaskRetryConfig, TaskRetryPolicyKind, TaskRunOptions};
use regex::Regex;
use serde_json::json;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Returns a static reference to a mutex used for synchronizing environment variable access in tests.
///
/// This function ensures that tests modifying environment variables do not run concurrently,
/// preventing race conditions and test interference. The mutex is initialized once and reused
/// across all test invocations.
///
/// # Returns
///
/// A static reference to a `Mutex<()>` that can be locked to serialize environment variable operations.
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn lock_env() -> MutexGuard<'static, ()> {
    env_lock().lock().unwrap_or_else(|err| err.into_inner())
}

fn set_env_var(key: &str, val: &str) {
    // Tests using this helper hold `env_lock`, so process-wide environment
    // mutation is serialized within this test module.
    unsafe { env::set_var(key, val) };
}

fn remove_env_var(key: &str) {
    // Tests using this helper hold `env_lock`, so process-wide environment
    // mutation is serialized within this test module.
    unsafe { env::remove_var(key) };
}

/// Temporarily sets or removes an environment variable for the duration of a test function.
///
/// This function provides a safe way to test code that depends on environment variables by:
/// 1. Acquiring an exclusive lock to prevent concurrent environment modifications
/// 2. Saving the current value of the environment variable
/// 3. Setting or removing the environment variable as specified
/// 4. Executing the provided test function
/// 5. Restoring the original environment variable state
///
/// # Parameters
///
/// * `key` - The name of the environment variable to modify
/// * `val` - The value to set for the environment variable. If `Some(value)`, the variable
///   is set to that value. If `None`, the variable is removed from the environment.
/// * `f` - A closure containing the test code to execute with the modified environment variable
fn with_env_var(key: &str, val: Option<&str>, f: impl FnOnce()) {
    let _guard = lock_env();
    let prev = env::var(key).ok();
    match val {
        Some(v) => set_env_var(key, v),
        None => remove_env_var(key),
    }
    f();
    match prev {
        Some(v) => set_env_var(key, &v),
        None => remove_env_var(key),
    }
}

struct Context {
    _tempdir: tempfile::TempDir,
    filename: PathBuf,
}

fn write_temp_ssh_config(contents: &str) -> Context {
    let tempdir = tempfile::tempdir().unwrap();
    let unique = format!(
        "sshconfig_test_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let filename = tempdir.path().join(unique);
    let mut file = std::fs::File::create(&filename).unwrap();
    file.write_all(contents.as_bytes()).unwrap();
    Context {
        _tempdir: tempdir,
        filename,
    }
}

fn yaml_single_quoted(value: &str) -> String {
    value.replace('\'', "''")
}

#[test]
fn validate_ok_with_valid_config() {
    let context = write_temp_ssh_config("Host example\n  HostName example.com\n");
    let ssh_config = SSHConfig {
        config_file: Some(context.filename.to_string_lossy().to_string()),
    };

    let result = ssh_config.validate();
    assert!(result.is_ok());
}

#[test]
fn validate_ok_with_no_config_file() {
    let ssh_config = SSHConfig { config_file: None };
    assert!(ssh_config.validate().is_ok());
}

#[test]
fn validate_err_with_invalid_config() {
    let context = write_temp_ssh_config("Contents that are not valid ssh config contents\n");
    let ssh_config = SSHConfig {
        config_file: Some(context.filename.to_string_lossy().to_string()),
    };
    let result = ssh_config.validate();
    assert!(matches!(
        result,
        Err(crate::SshConfigError::ParseFailed { .. })
    ));
    let pattern =
        Regex::new(r"Failed to parse SSH config file \S+: unknown field: Contents").unwrap();
    assert!(pattern.is_match(&result.unwrap_err().to_string()));
}

#[test]
fn parse_returns_config_when_present() {
    let context = write_temp_ssh_config("Host example\n  HostName example.com\n");
    let ssh_config = SSHConfig {
        config_file: Some(context.filename.to_string_lossy().to_string()),
    };

    let result = ssh_config.parse();
    assert!(matches!(result, Ok(Some(_))));
}

#[test]
fn parse_returns_none_when_missing() {
    let ssh_config = SSHConfig { config_file: None };
    assert!(matches!(ssh_config.parse(), Ok(None)));
}

#[test]
fn ensure_exists_returns_ok_when_present() {
    let context = write_temp_ssh_config("Host example\n  HostName example.com\n");
    let ssh_config = SSHConfig {
        config_file: Some(context.filename.to_string_lossy().to_string()),
    };

    let result = ssh_config.ensure_exists(&context.filename);
    assert!(result.is_ok());
}

#[test]
fn ensure_exists_returns_err_when_missing() {
    let ssh_config = SSHConfig { config_file: None };
    let result = ssh_config.ensure_exists(Path::new("nonexistent_file.txt"));
    assert!(matches!(
        result,
        Err(crate::SshConfigError::NotFound { .. })
    ));
    assert_eq!(
        result.unwrap_err().to_string(),
        "SSH config file not found: nonexistent_file.txt"
    );
}

#[test]
fn options_config_default_is_all_none() {
    let options = OptionsConfig::default();
    assert!(options.hosts_file.is_none());
    assert!(options.groups_file.is_none());
    assert!(options.defaults_file.is_none());
}

#[test]
fn options_config_deserializes_empty_object_to_none() {
    let options: OptionsConfig = serde_json::from_str("{}").unwrap();
    assert!(options.hosts_file.is_none());
    assert!(options.groups_file.is_none());
    assert!(options.defaults_file.is_none());
}

#[test]
fn options_config_deserializes_with_values() {
    let json = r#"{
        "hosts_file": "/tmp/hosts.yaml",
        "groups_file": "/tmp/groups.yaml",
        "defaults_file": "/tmp/defaults.yaml"
    }"#;
    let options: OptionsConfig = serde_json::from_str(json).unwrap();
    assert_eq!(options.hosts_file.as_deref(), Some("/tmp/hosts.yaml"));
    assert_eq!(options.groups_file.as_deref(), Some("/tmp/groups.yaml"));
    assert_eq!(options.defaults_file.as_deref(), Some("/tmp/defaults.yaml"));
}

#[test]
fn runner_config_default_values() {
    let runner = RunnerConfig::default();
    assert_eq!(runner.plugin(), "threaded");
    assert_eq!(runner.options(), &json!({}));
    assert_eq!(runner.worker_count(), None);
    assert_eq!(runner.max_task_depth(), 10);
    assert_eq!(runner.max_connection_attempts(), 3);
    assert_eq!(runner.task_timeout(), None);
    assert_eq!(runner.task_retry().allow(), Some(false));
    assert_eq!(runner.task_retry().max_attempts(), Some(1));
    assert_eq!(runner.task_retry().delay_ms(), Some(0));
}

#[test]
fn runner_config_deserializes_empty_object_to_defaults() {
    let runner: RunnerConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(runner.plugin(), "threaded");
    assert_eq!(runner.options(), &json!({}));
    assert_eq!(runner.worker_count(), None);
    assert_eq!(runner.max_task_depth(), 10);
    assert_eq!(runner.max_connection_attempts(), 3);
    assert_eq!(runner.task_timeout(), None);
    assert_eq!(runner.task_retry().allow(), Some(false));
    assert_eq!(runner.task_retry().max_attempts(), Some(1));
    assert_eq!(runner.task_retry().delay_ms(), Some(0));
}

#[test]
fn runner_config_deserializes_with_values() {
    let json = r#"{
        "plugin": "custom",
        "options": {"queue": "fast", "strategy": "burst"},
        "worker_count": 6,
        "max_task_depth": 5,
        "max_connection_attempts": 7,
        "task_retry": {
            "allow": true,
            "max_attempts": 4,
            "delay_ms": 250
        }
    }"#;
    let runner: RunnerConfig = serde_json::from_str(json).unwrap();
    assert_eq!(runner.plugin(), "custom");
    assert_eq!(
        runner.options(),
        &json!({"queue": "fast", "strategy": "burst"})
    );
    assert_eq!(runner.worker_count(), Some(6));
    assert_eq!(runner.max_task_depth(), 5);
    assert_eq!(runner.max_connection_attempts(), 7);
    assert_eq!(runner.task_retry().allow(), Some(true));
    assert_eq!(runner.task_retry().max_attempts(), Some(4));
    assert_eq!(runner.task_retry().delay_ms(), Some(250));
}

#[test]
fn runner_config_deserializes_partial_retry_to_defaults() {
    let json = r#"{
        "task_retry": {
            "max_attempts": 4
        }
    }"#;
    let runner: RunnerConfig = serde_json::from_str(json).unwrap();

    assert_eq!(runner.task_retry().allow(), Some(false));
    assert_eq!(runner.task_retry().max_attempts(), Some(4));
    assert_eq!(runner.task_retry().delay_ms(), Some(0));
}

#[test]
fn runner_config_serializes_task_retry_key() {
    let runner = RunnerConfig::builder()
        .task_retry(TaskRetryConfig::builder().allow(true).build())
        .build();
    let value = serde_json::to_value(&runner).unwrap();

    assert_eq!(value["task_retry"]["allow"], true);
    assert!(value.get("retry").is_none());
    assert!(value.get("task_timeout").is_none());
}

#[test]
fn runner_task_timeout_round_trips_in_seconds() {
    let runner = RunnerConfig::builder()
        .task_timeout(std::time::Duration::from_millis(1500))
        .build();
    let value = serde_json::to_value(&runner).unwrap();
    assert_eq!(value["task_timeout"], 1.5);
    let restored: RunnerConfig = serde_json::from_value(value).unwrap();
    assert_eq!(
        restored.task_timeout(),
        Some(std::time::Duration::from_millis(1500))
    );
}

#[test]
fn runner_cleanup_timeout_defaults_validates_and_round_trips() {
    use std::time::Duration;
    assert_eq!(
        RunnerConfig::default().cleanup_timeout(),
        Duration::from_secs(5)
    );
    assert_eq!(
        serde_json::from_value::<RunnerConfig>(json!({"cleanup_timeout": null}))
            .unwrap()
            .cleanup_timeout(),
        Duration::from_secs(5)
    );
    let runner = RunnerConfig::builder()
        .cleanup_timeout(Duration::from_millis(250))
        .build();
    let value = serde_json::to_value(runner).unwrap();
    assert_eq!(value["cleanup_timeout"], 0.25);
    assert_eq!(
        serde_json::from_value::<RunnerConfig>(value)
            .unwrap()
            .cleanup_timeout(),
        Duration::from_millis(250)
    );
    assert_eq!(
        serde_yaml::from_str::<RunnerConfig>("cleanup_timeout: 12.5")
            .unwrap()
            .cleanup_timeout(),
        Duration::from_millis(12500)
    );
    for invalid in ["0", "-1", ".nan", ".inf", "1e100", "1e-100"] {
        assert!(
            serde_yaml::from_str::<RunnerConfig>(&format!("cleanup_timeout: {invalid}")).is_err()
        );
    }
    for invalid in [Duration::ZERO, Duration::MAX] {
        assert!(
            std::panic::catch_unwind(|| RunnerConfig::builder().cleanup_timeout(invalid)).is_err()
        );
    }
}

#[test]
fn runner_connection_settings_validate_and_round_trip() {
    use std::time::Duration;
    let default = RunnerConfig::default();
    assert_eq!(default.connection_timeout(), None);
    assert_eq!(default.max_connection_attempts(), 3);
    assert!(
        serde_json::to_value(default)
            .unwrap()
            .get("connection_timeout")
            .is_none()
    );
    let runner = RunnerConfig::builder()
        .connection_timeout(Duration::from_millis(1500))
        .build();
    let value = serde_json::to_value(runner).unwrap();
    assert_eq!(value["connection_timeout"], 1.5);
    let restored: RunnerConfig = serde_json::from_value(value).unwrap();
    assert_eq!(
        restored.connection_timeout(),
        Some(Duration::from_millis(1500))
    );
    let yaml: RunnerConfig =
        serde_yaml::from_str("connection_timeout: 0.25\nmax_connection_attempts: 1").unwrap();
    assert_eq!(yaml.connection_timeout(), Some(Duration::from_millis(250)));
    assert_eq!(yaml.max_connection_attempts(), 1);
    for invalid in ["0", "-1", ".nan", ".inf", "1e100", "1e-100"] {
        assert!(
            serde_yaml::from_str::<RunnerConfig>(&format!("connection_timeout: {invalid}"))
                .is_err(),
            "accepted {invalid}"
        );
    }
    assert!(serde_json::from_value::<RunnerConfig>(json!({"max_connection_attempts": 0})).is_err());
    assert_eq!(
        serde_json::from_value::<RunnerConfig>(json!({"connection_timeout": null}))
            .unwrap()
            .connection_timeout(),
        None
    );
    assert!(
        std::panic::catch_unwind(|| RunnerConfig::builder().max_connection_attempts(0)).is_err()
    );
    for invalid in [Duration::ZERO, Duration::MAX] {
        assert!(
            std::panic::catch_unwind(|| RunnerConfig::builder().connection_timeout(invalid))
                .is_err()
        );
    }
}

#[test]
fn runner_task_timeout_rejects_non_positive_seconds() {
    for value in [json!({"task_timeout": 0}), json!({"task_timeout": -1})] {
        assert!(serde_json::from_value::<RunnerConfig>(value).is_err());
    }
}

#[test]
fn invocation_task_timeout_overrides_runner_default() {
    let runner = RunnerConfig::builder()
        .task_timeout(std::time::Duration::from_secs(5))
        .build();
    let options = TaskRunOptions::new(2);
    assert_eq!(
        options.effective_task_timeout(&runner),
        runner.task_timeout()
    );

    let options = options.with_task_timeout(std::time::Duration::from_secs(2));
    assert_eq!(
        options.effective_task_timeout(&runner),
        Some(std::time::Duration::from_secs(2))
    );
    assert_eq!(
        TaskRunOptions::new(2).effective_task_timeout(&RunnerConfig::default()),
        None
    );
}

#[test]
fn runner_config_rejects_old_retry_key() {
    let error = serde_json::from_value::<RunnerConfig>(json!({
        "retry": {"allow": true}
    }))
    .unwrap_err();

    assert!(error.to_string().contains("unknown field `retry`"));
}

#[test]
fn runner_config_builder_sets_max_connection_attempts() {
    let runner = RunnerConfig::builder().max_connection_attempts(9).build();

    assert_eq!(runner.max_connection_attempts(), 9);
}

#[test]
fn runner_config_builder_sets_retry_controls() {
    let runner = RunnerConfig::builder()
        .task_retry(
            TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(5)
                .delay_ms(250)
                .build(),
        )
        .build();

    assert_eq!(runner.task_retry().allow(), Some(true));
    assert_eq!(runner.task_retry().max_attempts(), Some(5));
    assert_eq!(runner.task_retry().delay_ms(), Some(250));
}

#[test]
fn runner_config_preserves_selected_retry_policy_during_normalization() {
    let config = TaskRetryConfig::builder()
        .policy(TaskRetryPolicyKind::Exponential)
        .factor(3)
        .max_delay_ms(60_000)
        .build();
    let built = RunnerConfig::builder().task_retry(config).build();
    assert_eq!(
        built.task_retry().policy(),
        Some(TaskRetryPolicyKind::Exponential)
    );
    assert_eq!(built.task_retry().factor(), Some(3));
    assert_eq!(built.task_retry().max_delay_ms(), Some(60_000));

    let parsed: RunnerConfig = serde_json::from_value(json!({
        "task_retry": {"policy": "exponential", "factor": 3, "max_delay_ms": 60000}
    }))
    .unwrap();
    assert_eq!(
        parsed.task_retry().policy(),
        Some(TaskRetryPolicyKind::Exponential)
    );
    assert_eq!(parsed.task_retry().factor(), Some(3));
}

#[test]
fn runner_config_builder_sets_worker_count() {
    let runner = RunnerConfig::builder().worker_count(4).build();

    assert_eq!(runner.worker_count(), Some(4));
}

#[test]
fn parse_bool_loose_accepts_common_values() {
    assert_eq!(parse_bool_loose("true"), Some(true));
    assert_eq!(parse_bool_loose("TrUe"), Some(true));
    assert_eq!(parse_bool_loose("1"), Some(true));
    assert_eq!(parse_bool_loose("yes"), Some(true));
    assert_eq!(parse_bool_loose("on"), Some(true));
    assert_eq!(parse_bool_loose("false"), Some(false));
    assert_eq!(parse_bool_loose("0"), Some(false));
    assert_eq!(parse_bool_loose("no"), Some(false));
    assert_eq!(parse_bool_loose("off"), Some(false));
    assert_eq!(parse_bool_loose("maybe"), None);
}

#[test]
fn deserialize_bool_loose_from_string_and_bool() {
    #[derive(serde::Deserialize)]
    struct T {
        #[serde(deserialize_with = "deserialize_bool_loose")]
        v: bool,
    }

    let t: T = serde_json::from_str(r#"{ "v": "yes" }"#).unwrap();
    assert!(t.v);
    let t: T = serde_json::from_str(r#"{ "v": false }"#).unwrap();
    assert!(!t.v);
}

#[test]
fn deserialize_bool_loose_rejects_invalid_string() {
    #[derive(serde::Deserialize, Debug)]
    struct T {
        #[serde(deserialize_with = "deserialize_bool_loose")]
        _v: bool,
    }

    let err = serde_json::from_str::<T>(r#"{ "_v": "maybe" }"#).unwrap_err();
    assert!(err.to_string().contains("invalid boolean value"));
}

#[test]
fn raise_on_error_uses_env_and_fallbacks() {
    with_env_var(ENV_RAISE_ON_ERROR, Some("true"), || {
        assert!(raise_on_error());
    });
    with_env_var(ENV_RAISE_ON_ERROR, Some("not_a_bool"), || {
        assert!(!raise_on_error());
    });
    with_env_var(ENV_RAISE_ON_ERROR, None, || {
        assert!(!raise_on_error());
    });
}

#[test]
fn get_log_to_console_default_parses_env() {
    with_env_var(ENV_LOG_TO_CONSOLE, Some("yes"), || {
        assert!(get_log_to_console_default());
    });
    with_env_var(ENV_LOG_TO_CONSOLE, Some("no"), || {
        assert!(!get_log_to_console_default());
    });
}

#[test]
fn env_string_defaults_respect_env_and_fallbacks() {
    with_env_var(ENV_INVENTORY_PLUGIN, Some("CustomInv"), || {
        assert_eq!(get_inventory_plugin_config(), "CustomInv");
    });
    with_env_var(ENV_INVENTORY_PLUGIN, None, || {
        assert_eq!(get_inventory_plugin_config(), "FileInventoryPlugin");
    });

    with_env_var(ENV_RUNNER_PLUGIN, Some("CustomRunner"), || {
        assert_eq!(get_runner_plugin_default(), "CustomRunner");
    });
    with_env_var(ENV_RUNNER_PLUGIN, None, || {
        assert_eq!(get_runner_plugin_default(), "threaded");
    });

    with_env_var(ENV_LOG_LEVEL, Some("debug"), || {
        assert_eq!(get_log_level_default(), "debug");
    });
    with_env_var(ENV_LOG_LEVEL, None, || {
        assert_eq!(get_log_level_default(), "info");
    });
}

#[test]
fn get_default_log_file_prefers_env() {
    with_env_var(ENV_LOG_FILE, Some("/tmp/genja-test.log"), || {
        assert_eq!(get_default_log_file(), "/tmp/genja-test.log");
    });
}

#[test]
fn get_default_log_file_uses_cwd_when_env_missing() {
    let _guard = lock_env();
    let prev = env::var(ENV_LOG_FILE).ok();
    remove_env_var(ENV_LOG_FILE);

    let tempdir = tempfile::tempdir().unwrap();
    let prev_dir = env::current_dir().unwrap();
    env::set_current_dir(tempdir.path()).unwrap();

    let expected = env::current_dir().unwrap().join("genja.log");
    assert_eq!(
        get_default_log_file(),
        expected.to_string_lossy().to_string()
    );

    env::set_current_dir(prev_dir).unwrap();
    match prev {
        Some(v) => set_env_var(ENV_LOG_FILE, &v),
        None => remove_env_var(ENV_LOG_FILE),
    }
}

#[test]
fn settings_from_file_errors_when_missing() {
    let tempdir = tempfile::tempdir().unwrap();
    let missing = tempdir.path().join("missing.yaml");
    let err = super::Settings::from_file(missing.to_string_lossy().as_ref()).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("not found"));
}

#[test]
fn settings_from_file_errors_on_unsupported_extension() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.txt");
    std::fs::write(&file_path, "{}").unwrap();
    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();
    assert!(matches!(
        err,
        crate::ConfigLoadError::UnsupportedFormat { .. }
    ));
}

#[test]
fn settings_from_file_errors_on_invalid_json() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.json");
    std::fs::write(&file_path, "{ not valid json").unwrap();
    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();
    assert!(!err.to_string().is_empty());
}

#[test]
fn settings_from_file_errors_on_unknown_top_level_field() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
loging:
  level: debug
"#,
    )
    .unwrap();

    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();

    assert!(matches!(err, crate::ConfigLoadError::Deserialize { .. }));
    assert!(err.to_string().contains("unknown settings field"));
    assert!(err.to_string().contains("field: `loging`"));
    assert!(err.to_string().contains("did you mean `logging`?"));
    assert!(err.to_string().contains("loging"));
}

#[test]
fn settings_from_file_errors_on_unknown_nested_field() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
runner:
  worker_counts: 4
"#,
    )
    .unwrap();

    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();

    assert!(matches!(err, crate::ConfigLoadError::Deserialize { .. }));
    assert!(err.to_string().contains("unknown settings field"));
    assert!(err.to_string().contains("section: `runner`"));
    assert!(err.to_string().contains("field: `worker_counts`"));
    assert!(err.to_string().contains("expected fields:"));
    assert!(err.to_string().contains("did you mean `worker_count`?"));
    assert!(err.to_string().contains("worker_counts"));
}

#[test]
fn settings_from_file_errors_on_unknown_retry_field() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
runner:
  task_retry:
    max_attempt_count: 3
"#,
    )
    .unwrap();

    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();

    assert!(matches!(err, crate::ConfigLoadError::Deserialize { .. }));
    assert!(err.to_string().contains("unknown settings field"));
    assert!(err.to_string().contains("section: `runner.task_retry`"));
    assert!(err.to_string().contains("field: `max_attempt_count`"));
    assert!(err.to_string().contains("did you mean `max_attempts`?"));
    assert!(err.to_string().contains("max_attempt_count"));
}

#[test]
fn settings_from_file_rejects_old_runner_retry_key() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(&file_path, "runner:\n  retry:\n    allow: true\n").unwrap();

    let error = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();

    assert!(error.to_string().contains("section: `runner`"));
    assert!(error.to_string().contains("field: `retry`"));
}

#[test]
fn settings_from_file_unknown_field_message_falls_back_when_no_close_match() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
inventory:
  named: FileInventoryPlugin
"#,
    )
    .unwrap();

    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();

    assert!(matches!(err, crate::ConfigLoadError::Deserialize { .. }));
    assert!(err.to_string().contains("unknown settings field"));
    assert!(err.to_string().contains("section: `inventory`"));
    assert!(err.to_string().contains("field: `named`"));
    assert!(err.to_string().contains("suggestion: remove this field"));
    assert!(!err.to_string().contains("did you mean"));
}

#[test]
fn settings_from_file_keeps_plugin_option_maps_free_form() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
  transform_function_options:
    custom_flag: true
    nested:
      mode: strict
runner:
  options:
    queue: fast
    nested:
      priority: 10
"#,
    )
    .unwrap();

    let settings = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap();

    assert_eq!(
        settings
            .inventory()
            .transform_function_options()
            .and_then(|options| options.get("custom_flag"))
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        settings.runner().options(),
        &json!({
            "queue": "fast",
            "nested": {
                "priority": 10
            }
        })
    );
}

#[test]
fn settings_from_file_uses_defaults_for_empty_file() {
    let _guard = lock_env();
    let keys = [
        ENV_RAISE_ON_ERROR,
        ENV_INVENTORY_PLUGIN,
        ENV_RUNNER_PLUGIN,
        ENV_LOG_LEVEL,
        ENV_LOG_FILE,
        ENV_LOG_TO_CONSOLE,
    ];

    let prev: Vec<(String, Option<String>)> = keys
        .iter()
        .map(|key| (key.to_string(), env::var(key).ok()))
        .collect();

    for key in keys {
        remove_env_var(key);
    }

    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(&file_path, "{}").unwrap();
    let settings = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap();

    assert!(!settings.core().raise_on_error());
    assert_eq!(settings.inventory().plugin(), "FileInventoryPlugin");
    assert_eq!(settings.runner().plugin(), "threaded");
    assert_eq!(settings.logging().level(), "info");
    assert!(settings.logging().enabled());

    for (key, val) in prev {
        match val {
            Some(v) => set_env_var(&key, &v),
            None => remove_env_var(&key),
        }
    }
}

#[test]
fn settings_from_file_defaults_missing_inventory_fields() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    std::fs::write(
        &file_path,
        r#"
inventory:
  plugin: CustomInventoryPlugin
"#,
    )
    .unwrap();

    let settings = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap();

    assert_eq!(settings.inventory().plugin(), "CustomInventoryPlugin");
    assert!(settings.inventory().options().hosts_file().is_none());
    assert!(settings.inventory().options().groups_file().is_none());
    assert!(settings.inventory().options().defaults_file().is_none());
    assert!(settings.inventory().transform_function().is_none());
    assert!(settings.inventory().transform_function_options().is_none());
}

#[test]
fn settings_from_file_loads_populated_yaml() {
    let ssh_context = write_temp_ssh_config("Host example\n  HostName example.com\n");
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    let yaml = format!(
        r#"
core:
  raise_on_error: "yes"
inventory:
  plugin: "CustomInventoryPlugin"
  options:
    hosts_file: "./inventory/hosts.yaml"
    groups_file: "./inventory/groups.yaml"
    defaults_file: "./inventory/defaults.yaml"
  transform_function: "normalize_inventory"
  transform_function_options:
    mode: "strict"
    retries: 2
ssh:
  config_file: '{}'
runner:
  plugin: "serial"
  options:
    queue: "fast"
  worker_count: 6
  max_task_depth: 5
  max_connection_attempts: 7
  task_retry:
    allow: true
    max_attempts: 4
    delay_ms: 250
logging:
  enabled: "no"
  level: "debug"
  log_file: "./custom.log"
  to_console: "yes"
  file_size: 2048
  max_file_count: 4
"#,
        yaml_single_quoted(ssh_context.filename.to_string_lossy().as_ref())
    );
    std::fs::write(&file_path, yaml).unwrap();

    let settings = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap();

    assert!(settings.core().raise_on_error());
    assert_eq!(settings.inventory().plugin(), "CustomInventoryPlugin");
    assert_eq!(
        settings.inventory().options().hosts_file(),
        Some("./inventory/hosts.yaml")
    );
    assert_eq!(
        settings.inventory().options().groups_file(),
        Some("./inventory/groups.yaml")
    );
    assert_eq!(
        settings.inventory().options().defaults_file(),
        Some("./inventory/defaults.yaml")
    );
    assert_eq!(
        settings.inventory().transform_function(),
        Some("normalize_inventory")
    );
    assert_eq!(
        settings
            .inventory()
            .transform_function_options()
            .and_then(|options| options.get("mode"))
            .and_then(|value| value.as_str()),
        Some("strict")
    );
    assert_eq!(
        settings
            .inventory()
            .transform_function_options()
            .and_then(|options| options.get("retries"))
            .and_then(|value| value.as_u64()),
        Some(2)
    );
    assert_eq!(
        settings.ssh().config_file(),
        Some(ssh_context.filename.to_string_lossy().as_ref())
    );
    assert_eq!(settings.runner().plugin(), "serial");
    assert_eq!(settings.runner().options(), &json!({ "queue": "fast" }));
    assert_eq!(settings.runner().worker_count(), Some(6));
    assert_eq!(settings.runner().max_task_depth(), 5);
    assert_eq!(settings.runner().max_connection_attempts(), 7);
    assert_eq!(settings.runner().task_retry().allow(), Some(true));
    assert_eq!(settings.runner().task_retry().max_attempts(), Some(4));
    assert_eq!(settings.runner().task_retry().delay_ms(), Some(250));
    assert!(!settings.logging().enabled());
    assert_eq!(settings.logging().level(), "debug");
    assert_eq!(settings.logging().log_file(), "./custom.log");
    assert!(settings.logging().to_console());
    assert_eq!(settings.logging().file_size(), 2048);
    assert_eq!(settings.logging().max_file_count(), 4);
}

#[test]
fn settings_from_file_errors_on_invalid_ssh_config() {
    let ssh_context = write_temp_ssh_config("Contents that are not valid ssh config contents\n");
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("config.yaml");
    let yaml = format!(
        r#"
ssh:
  config_file: '{}'
"#,
        yaml_single_quoted(ssh_context.filename.to_string_lossy().as_ref())
    );
    std::fs::write(&file_path, yaml).unwrap();

    let err = super::Settings::from_file(file_path.to_string_lossy().as_ref()).unwrap_err();
    assert!(matches!(
        err,
        crate::ConfigLoadError::SshConfig(crate::SshConfigError::ParseFailed { .. })
    ));
}

#[test]
fn settings_validate_checks_ssh_config() {
    let ssh_context = write_temp_ssh_config("Contents that are not valid ssh config contents\n");
    let settings = super::Settings::builder()
        .ssh(
            SSHConfig::builder()
                .config_file(ssh_context.filename.to_string_lossy().as_ref())
                .build(),
        )
        .build();

    let err = settings.validate().unwrap_err();
    assert!(matches!(err, crate::SshConfigError::ParseFailed { .. }));
}

#[test]
fn settings_validate_accepts_missing_ssh_config() {
    let settings = super::Settings::default();

    assert!(settings.validate().is_ok());
}

#[test]
fn inventory_loads_empty_files() {
    let tempdir = tempfile::tempdir().unwrap();
    let hosts_path = tempdir.path().join("hosts.json");
    let groups_path = tempdir.path().join("groups.json");
    let defaults_path = tempdir.path().join("defaults.json");
    std::fs::write(&hosts_path, "{}").unwrap();
    std::fs::write(&groups_path, "{}").unwrap();
    std::fs::write(&defaults_path, "{}").unwrap();

    let options = super::OptionsConfig::builder()
        .hosts_file(hosts_path.to_string_lossy().as_ref())
        .groups_file(groups_path.to_string_lossy().as_ref())
        .defaults_file(defaults_path.to_string_lossy().as_ref())
        .build();
    let config = super::InventoryConfig::builder().options(options).build();

    let (hosts, groups, defaults) = config.load_inventory_files().unwrap();
    assert!(hosts.is_empty());
    assert!(groups.unwrap().is_empty());
    assert!(defaults.unwrap().is_empty());
}

#[test]
fn inventory_load_errors_on_missing_file() {
    let tempdir = tempfile::tempdir().unwrap();
    let missing = tempdir.path().join("missing.json");
    let options = super::OptionsConfig::builder()
        .hosts_file(missing.to_string_lossy().as_ref())
        .build();
    let config = super::InventoryConfig::builder().options(options).build();
    let err = config.load_inventory_files().unwrap_err();
    assert!(matches!(
        err,
        crate::InventoryLoadError::Read {
            kind: crate::InventoryFileKind::Hosts,
            ..
        }
    ));
}

#[test]
fn inventory_load_errors_on_unsupported_extension() {
    let tempdir = tempfile::tempdir().unwrap();
    let file_path = tempdir.path().join("hosts.txt");
    std::fs::write(&file_path, "{}").unwrap();
    let options = super::OptionsConfig::builder()
        .hosts_file(file_path.to_string_lossy().as_ref())
        .build();
    let config = super::InventoryConfig::builder().options(options).build();
    let err = config.load_inventory_files().unwrap_err();
    assert!(matches!(
        err,
        crate::InventoryLoadError::UnsupportedFormat {
            kind: crate::InventoryFileKind::Hosts,
            ..
        }
    ));
}
