use super::env_defaults::{
    get_runner_max_connection_attempts_default, get_runner_max_task_depth_default,
    get_runner_options_default, get_runner_plugin_default, get_runner_retry_allow_default,
    get_runner_retry_delay_ms_default, get_runner_retry_max_attempts_default,
};
use crate::task::TaskRetryConfig;
use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Task runner configuration.
///
/// The plugin name defaults from `GENJA_RUNNER_PLUGIN`. `worker_count`,
/// `max_task_depth`, and `max_connection_attempts` control built-in runner
/// behavior. `task_retry` carries runner-level task retry defaults and `options`
/// carries plugin-specific JSON for custom runners. `task_timeout` is an optional
/// per-task, per-host limit in seconds. `connection_timeout` bounds each initial
/// opening attempt on managed connection paths, excluding shared access waits.
/// `cleanup_timeout` bounds cumulative cleanup observation per task-host, with a
/// five-second default. It does not guarantee clean connection termination.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerConfig {
    plugin: String,
    options: serde_json::Value,
    worker_count: Option<usize>,
    max_task_depth: usize,
    #[serde(deserialize_with = "deserialize_connection_attempts")]
    max_connection_attempts: usize,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_connection_timeout"
    )]
    connection_timeout: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_cleanup_timeout"
    )]
    cleanup_timeout: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_task_timeout"
    )]
    task_timeout: Option<f64>,
    #[serde(
        default = "default_retry_config",
        deserialize_with = "deserialize_retry_config"
    )]
    task_retry: TaskRetryConfig,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            plugin: get_runner_plugin_default(),
            options: get_runner_options_default(),
            worker_count: None,
            max_task_depth: get_runner_max_task_depth_default(),
            max_connection_attempts: get_runner_max_connection_attempts_default(),
            connection_timeout: None,
            cleanup_timeout: None,
            task_timeout: None,
            task_retry: default_retry_config(),
        }
    }
}

impl RunnerConfig {
    pub fn builder() -> RunnerConfigBuilder {
        RunnerConfigBuilder::default()
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn options(&self) -> &serde_json::Value {
        &self.options
    }

    pub fn worker_count(&self) -> Option<usize> {
        self.worker_count
    }

    pub fn max_task_depth(&self) -> usize {
        self.max_task_depth
    }

    /// Return the total initial connection attempt limit, including the first.
    ///
    /// Managed connections retry transient failures after confirmed cleanup.
    pub fn max_connection_attempts(&self) -> usize {
        self.max_connection_attempts
    }

    /// Return the configured per-connection-attempt timeout.
    ///
    /// Managed opening excludes shared access waits and live cache reuse.
    pub fn connection_timeout(&self) -> Option<Duration> {
        self.connection_timeout.map(Duration::from_secs_f64)
    }

    /// Maximum cumulative cleanup observation per task-host; defaults to five seconds.
    ///
    /// Tune cautiously for backend cleanup latency. This bounds observation, not
    /// termination: expiry can leave local work active and the host unavailable.
    pub fn cleanup_timeout(&self) -> Duration {
        self.cleanup_timeout
            .map(Duration::from_secs_f64)
            .unwrap_or(crate::inventory::ConnectionCleanupBudget::DEFAULT_LIMIT)
    }

    /// Return the optional per-task, per-host timeout for async tasks.
    ///
    /// Blocking tasks ignore this default.
    pub fn task_timeout(&self) -> Option<Duration> {
        self.task_timeout.map(Duration::from_secs_f64)
    }

    /// Return normalized default task retry settings for this runner.
    pub fn task_retry(&self) -> &TaskRetryConfig {
        &self.task_retry
    }

    pub(crate) fn retry_allow(&self) -> bool {
        self.task_retry
            .allow()
            .unwrap_or_else(get_runner_retry_allow_default)
    }

    pub(crate) fn retry_max_attempts(&self) -> usize {
        self.task_retry
            .max_attempts()
            .unwrap_or_else(get_runner_retry_max_attempts_default)
    }

    pub(crate) fn retry_delay_ms(&self) -> u64 {
        self.task_retry
            .delay_ms()
            .unwrap_or_else(get_runner_retry_delay_ms_default)
    }
}

/// Builder for `RunnerConfig`.
#[derive(Default)]
pub struct RunnerConfigBuilder {
    plugin: Option<String>,
    options: Option<serde_json::Value>,
    worker_count: Option<usize>,
    max_task_depth: Option<usize>,
    max_connection_attempts: Option<usize>,
    connection_timeout: Option<Duration>,
    cleanup_timeout: Option<Duration>,
    task_timeout: Option<Duration>,
    task_retry: Option<TaskRetryConfig>,
}

impl RunnerConfigBuilder {
    pub fn plugin(mut self, plugin: impl Into<String>) -> Self {
        self.plugin = Some(plugin.into());
        self
    }

    pub fn options(mut self, options: serde_json::Value) -> Self {
        self.options = Some(options);
        self
    }

    pub fn worker_count(mut self, worker_count: usize) -> Self {
        self.worker_count = Some(worker_count);
        self
    }

    pub fn max_task_depth(mut self, max_task_depth: usize) -> Self {
        self.max_task_depth = Some(max_task_depth);
        self
    }

    /// Set the total initial connection attempt limit, including the first.
    ///
    /// # Panics
    /// Panics when the limit is zero.
    pub fn max_connection_attempts(mut self, max_connection_attempts: usize) -> Self {
        assert!(
            max_connection_attempts > 0,
            "max_connection_attempts must be greater than zero"
        );
        self.max_connection_attempts = Some(max_connection_attempts);
        self
    }

    /// Set a timeout for each managed initial connection opening attempt.
    ///
    /// # Panics
    /// Panics for zero or a duration that cannot be represented by the runtime clock.
    pub fn connection_timeout(mut self, timeout: Duration) -> Self {
        assert!(
            valid_connection_timeout(timeout.as_secs_f64()),
            "connection_timeout must be positive and representable by the runtime clock"
        );
        self.connection_timeout = Some(timeout);
        self
    }

    /// Set the optional per-task, per-host timeout.
    ///
    /// This is separate from cleanup observation.
    pub fn task_timeout(mut self, task_timeout: Duration) -> Self {
        assert!(
            !task_timeout.is_zero(),
            "task_timeout must be greater than zero"
        );
        self.task_timeout = Some(task_timeout);
        self
    }

    /// Set cumulative cleanup observation time per task-host.
    ///
    /// Change cautiously: longer values allow slow cleanup more observation time;
    /// shorter values return sooner but may leave completion unconfirmed. Neither
    /// value guarantees clean termination or permits unsafe connection reuse.
    ///
    /// # Panics
    /// Panics for zero or a duration unrepresentable by the runtime clock.
    pub fn cleanup_timeout(mut self, timeout: Duration) -> Self {
        assert!(
            valid_connection_timeout(timeout.as_secs_f64()),
            "cleanup_timeout must be positive and representable by the runtime clock"
        );
        self.cleanup_timeout = Some(timeout);
        self
    }

    /// Set default task retry settings for this runner.
    pub fn task_retry(mut self, task_retry: TaskRetryConfig) -> Self {
        self.task_retry = Some(normalize_retry_config(task_retry));
        self
    }

    pub fn build(self) -> RunnerConfig {
        RunnerConfig {
            plugin: self.plugin.unwrap_or_else(get_runner_plugin_default),
            options: self.options.unwrap_or_else(get_runner_options_default),
            worker_count: self.worker_count,
            max_task_depth: self
                .max_task_depth
                .unwrap_or_else(get_runner_max_task_depth_default),
            max_connection_attempts: self
                .max_connection_attempts
                .unwrap_or_else(get_runner_max_connection_attempts_default),
            task_timeout: self.task_timeout.map(|timeout| timeout.as_secs_f64()),
            connection_timeout: self.connection_timeout.map(|timeout| timeout.as_secs_f64()),
            cleanup_timeout: self.cleanup_timeout.map(|timeout| timeout.as_secs_f64()),
            task_retry: self.task_retry.unwrap_or_else(default_retry_config),
        }
    }
}

fn default_retry_config() -> TaskRetryConfig {
    TaskRetryConfig::builder()
        .allow(get_runner_retry_allow_default())
        .max_attempts(get_runner_retry_max_attempts_default())
        .delay_ms(get_runner_retry_delay_ms_default())
        .build()
}

fn normalize_retry_config(retry: TaskRetryConfig) -> TaskRetryConfig {
    let mut builder = TaskRetryConfig::builder()
        .allow(retry.allow().unwrap_or_else(get_runner_retry_allow_default))
        .max_attempts(
            retry
                .max_attempts()
                .unwrap_or_else(get_runner_retry_max_attempts_default),
        )
        .delay_ms(
            retry
                .delay_ms()
                .unwrap_or_else(get_runner_retry_delay_ms_default),
        );
    if let Some(policy) = retry.policy() {
        builder = builder.policy(policy);
    }
    if let Some(factor) = retry.factor() {
        builder = builder.factor(factor);
    }
    if let Some(max_delay_ms) = retry.max_delay_ms() {
        builder = builder.max_delay_ms(max_delay_ms);
    }
    builder.build()
}

fn deserialize_retry_config<'de, D>(deserializer: D) -> Result<TaskRetryConfig, D::Error>
where
    D: Deserializer<'de>,
{
    TaskRetryConfig::deserialize(deserializer).map(normalize_retry_config)
}

fn deserialize_task_timeout<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let timeout = Option::<f64>::deserialize(deserializer)?;
    if timeout.is_some_and(|seconds| {
        !seconds.is_finite()
            || seconds <= 0.0
            || seconds >= u64::MAX as f64
            || Duration::from_secs_f64(seconds).is_zero()
    }) {
        return Err(serde::de::Error::custom(
            "task_timeout must be a positive finite number of seconds",
        ));
    }
    Ok(timeout)
}

fn valid_connection_timeout(seconds: f64) -> bool {
    seconds.is_finite()
        && seconds > 0.0
        && Duration::try_from_secs_f64(seconds).is_ok_and(|duration| {
            !duration.is_zero() && std::time::Instant::now().checked_add(duration).is_some()
        })
}

fn deserialize_connection_timeout<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    let timeout = Option::<f64>::deserialize(deserializer)?;
    if timeout.is_some_and(|seconds| !valid_connection_timeout(seconds)) {
        return Err(serde::de::Error::custom(
            "connection_timeout must be positive finite seconds representable by the runtime clock",
        ));
    }
    Ok(timeout)
}

fn deserialize_connection_attempts<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    let attempts = usize::deserialize(deserializer)?;
    if attempts == 0 {
        return Err(serde::de::Error::custom(
            "max_connection_attempts must be greater than zero",
        ));
    }
    Ok(attempts)
}

fn deserialize_cleanup_timeout<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    let timeout = Option::<f64>::deserialize(deserializer)?;
    if timeout.is_some_and(|seconds| !valid_connection_timeout(seconds)) {
        return Err(serde::de::Error::custom(
            "cleanup_timeout must be positive finite seconds representable by the runtime clock",
        ));
    }
    Ok(timeout)
}
