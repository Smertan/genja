use super::env_defaults::{deserialize_bool_loose, raise_on_error};
use serde::{Deserialize, Serialize, Serializer};
use std::time::{Duration, Instant};

/// Core runtime behavior settings.
///
/// `raise_on_error` defaults from `GENJA_CORE_RAISE_ON_ERROR` and accepts the
/// same loose boolean forms used elsewhere in the settings module.
/// A positive idle timeout enables managed expiry after final usage release.
/// An optional idle count limit evicts the oldest idle instances independently
/// of time-based expiry. High-level finalization closes eligible sessions unless
/// cross-run reuse explicitly retains them.
/// Explicit runtime shutdown uses a separate positive `shutdown_timeout`,
/// defaulting to 30 seconds for its total observation interval.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(try_from = "CoreConfigInput")]
pub struct CoreConfig {
    raise_on_error: bool,
    #[serde(serialize_with = "serialize_shutdown_timeout")]
    shutdown_timeout: Duration,
    #[serde(serialize_with = "serialize_idle_timeout")]
    connection_idle_timeout: Option<Duration>,
    max_idle_connections: Option<usize>,
    reuse_connections_across_runs: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreConfigInput {
    #[serde(default = "default_shutdown_seconds")]
    shutdown_timeout: serde_json::Value,
    #[serde(
        default = "raise_on_error",
        deserialize_with = "deserialize_bool_loose"
    )]
    raise_on_error: bool,
    // Preserve scalar types through config's deserializer, which otherwise coerces
    // strings, floats, and booleans for typed numeric fields.
    #[serde(default)]
    connection_idle_timeout: Option<serde_json::Value>,
    #[serde(default)]
    max_idle_connections: Option<serde_json::Value>,
    #[serde(default = "false_value")]
    reuse_connections_across_runs: serde_json::Value,
}

fn false_value() -> serde_json::Value {
    serde_json::Value::Bool(false)
}

fn default_shutdown_seconds() -> serde_json::Value {
    serde_json::json!(30)
}

fn serialize_shutdown_timeout<S: Serializer>(
    timeout: &Duration,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    timeout.as_secs_f64().serialize(serializer)
}

fn valid_idle_timeout(duration: Duration) -> bool {
    !duration.is_zero() && Instant::now().checked_add(duration).is_some()
}

fn serialize_idle_timeout<S: Serializer>(
    timeout: &Option<Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    timeout
        .map(|duration| duration.as_secs_f64())
        .serialize(serializer)
}

impl TryFrom<CoreConfigInput> for CoreConfig {
    type Error = &'static str;

    fn try_from(input: CoreConfigInput) -> Result<Self, Self::Error> {
        let error =
            "shutdown_timeout must be positive finite seconds representable by the runtime clock";
        let seconds = input.shutdown_timeout.as_f64().ok_or(error)?;
        let shutdown_timeout = Duration::try_from_secs_f64(seconds).map_err(|_| error)?;
        if !valid_idle_timeout(shutdown_timeout) {
            return Err(error);
        }
        let connection_idle_timeout = input
            .connection_idle_timeout
            .map(|value| {
                let error = concat!(
                    "connection_idle_timeout must be positive finite seconds ",
                    "representable by the runtime clock"
                );
                let seconds = value.as_f64().ok_or(error)?;
                let duration = Duration::try_from_secs_f64(seconds).map_err(|_| error)?;
                if !seconds.is_finite() || !valid_idle_timeout(duration) {
                    return Err(error);
                }
                Ok(duration)
            })
            .transpose()?;
        let max_idle_connections = input
            .max_idle_connections
            .map(|value| {
                let error =
                    "max_idle_connections must be a nonnegative integer representable as usize";
                let count = value.as_u64().ok_or(error)?;
                usize::try_from(count).map_err(|_| error)
            })
            .transpose()?;
        let reuse_connections_across_runs = input
            .reuse_connections_across_runs
            .as_bool()
            .ok_or("reuse_connections_across_runs must be a boolean")?;
        if reuse_connections_across_runs && connection_idle_timeout.is_none() {
            return Err(
                "reuse_connections_across_runs requires a positive connection_idle_timeout",
            );
        }
        Ok(Self {
            raise_on_error: input.raise_on_error,
            shutdown_timeout,
            connection_idle_timeout,
            max_idle_connections,
            reuse_connections_across_runs,
        })
    }
}

impl Default for CoreConfig {
    fn default() -> Self {
        CoreConfig {
            raise_on_error: raise_on_error(),
            shutdown_timeout: Duration::from_secs(30),
            connection_idle_timeout: None,
            max_idle_connections: None,
            reuse_connections_across_runs: false,
        }
    }
}

impl CoreConfig {
    /// Total observation interval for explicit high-level shutdown; defaults to 30 seconds.
    /// This is independent of the runner's ordinary end-of-run cleanup timeout.
    pub fn shutdown_timeout(&self) -> Duration {
        self.shutdown_timeout
    }

    /// Create a builder with disabled idle expiry and no idle count limit.
    pub fn builder() -> CoreConfigBuilder {
        CoreConfigBuilder::default()
    }

    /// Whether task execution is configured to raise when errors occur.
    pub fn raise_on_error(&self) -> bool {
        self.raise_on_error
    }

    /// Configured idle expiry interval; `None` disables expiry and zero is invalid.
    /// Positive values enable managed idle expiry independently of idle capacity.
    pub fn connection_idle_timeout(&self) -> Option<Duration> {
        self.connection_idle_timeout
    }

    /// Configured idle count limit; `None` is unlimited and `Some(0)` retains none.
    /// The oldest idle instances are retired when this limit is exceeded.
    /// Active usage is excluded; zero requests closure after final usage release.
    pub fn max_idle_connections(&self) -> Option<usize> {
        self.max_idle_connections
    }

    /// Whether retention after a run is requested; requires positive idle expiry.
    /// High-level finalization retains eligible unused sessions when enabled.
    pub fn reuse_connections_across_runs(&self) -> bool {
        self.reuse_connections_across_runs
    }
}

/// Builder for `CoreConfig`.
#[derive(Default)]
pub struct CoreConfigBuilder {
    raise_on_error: Option<bool>,
    shutdown_timeout: Option<Duration>,
    connection_idle_timeout: Option<Duration>,
    max_idle_connections: Option<usize>,
    reuse_connections_across_runs: bool,
}

impl CoreConfigBuilder {
    /// Set the total explicit shutdown observation interval.
    ///
    /// # Panics
    /// Panics for zero or a duration unrepresentable by the runtime clock.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        assert!(
            valid_idle_timeout(timeout),
            "shutdown_timeout must be positive and representable by the runtime clock"
        );
        self.shutdown_timeout = Some(timeout);
        self
    }

    /// Configure whether task execution should raise when errors occur.
    pub fn raise_on_error(mut self, raise_on_error: bool) -> Self {
        self.raise_on_error = Some(raise_on_error);
        self
    }

    /// Store the idle expiry interval, or `None` to disable expiry.
    ///
    /// # Panics
    /// Panics for zero or a duration unrepresentable by the runtime clock.
    pub fn connection_idle_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        let timeout = timeout.into();
        assert!(
            timeout.is_none_or(valid_idle_timeout),
            "connection_idle_timeout must be positive and representable by the runtime clock"
        );
        self.connection_idle_timeout = timeout;
        self
    }

    /// Store an independent idle count limit; `None` is unlimited and zero retains none.
    pub fn max_idle_connections(mut self, maximum: impl Into<Option<usize>>) -> Self {
        self.max_idle_connections = maximum.into();
        self
    }

    /// Request retention beyond a run. `build` requires a positive idle timeout.
    pub fn reuse_connections_across_runs(mut self, reuse: bool) -> Self {
        self.reuse_connections_across_runs = reuse;
        self
    }

    /// Build validated core settings.
    ///
    /// # Panics
    /// Panics when cross-run retention is requested without a positive idle timeout.
    pub fn build(self) -> CoreConfig {
        assert!(
            !self.reuse_connections_across_runs || self.connection_idle_timeout.is_some(),
            "reuse_connections_across_runs requires a positive connection_idle_timeout"
        );
        CoreConfig {
            raise_on_error: self.raise_on_error.unwrap_or_else(raise_on_error),
            shutdown_timeout: self.shutdown_timeout.unwrap_or(Duration::from_secs(30)),
            connection_idle_timeout: self.connection_idle_timeout,
            max_idle_connections: self.max_idle_connections,
            reuse_connections_across_runs: self.reuse_connections_across_runs,
        }
    }
}
