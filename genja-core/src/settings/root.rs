use super::{CoreConfig, InventoryConfig, LoggingConfig, RunnerConfig, SSHConfig};
use crate::{ConfigLoadError, SshConfigError};
use config::{Value, ValueKind};
use serde::{Deserialize, Serialize};

/// Top-level Genja configuration.
///
/// Missing sections deserialize to their defaults.
#[derive(Deserialize, Serialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    core: CoreConfig,
    inventory: InventoryConfig,
    ssh: SSHConfig,
    runner: RunnerConfig,
    logging: LoggingConfig,
}

impl Settings {
    /// Loads settings from a `.json`, `.yaml`, or `.yml` file.
    ///
    /// Missing fields fall back to defaults. If an SSH config path is configured,
    /// it is validated after deserialization.
    pub fn from_file(file_path: &str) -> Result<Self, ConfigLoadError> {
        let is_json = if file_path.ends_with(".json") {
            true
        } else if file_path.ends_with(".yaml") || file_path.ends_with(".yml") {
            false
        } else {
            return Err(ConfigLoadError::UnsupportedFormat {
                path: file_path.to_string(),
            });
        };
        let contents = std::fs::read_to_string(file_path).map_err(|err| ConfigLoadError::Read {
            path: file_path.to_string(),
            message: if err.kind() == std::io::ErrorKind::NotFound {
                format!("settings file not found: {err}")
            } else {
                err.to_string()
            },
        })?;
        // Preserve unsigned integers instead of converting large counts to floats.
        let config =
            parse_document(&contents, is_json).map_err(|message| ConfigLoadError::Read {
                path: file_path.to_string(),
                message,
            })?;
        let parsed_config: Settings =
            config
                .try_deserialize()
                .map_err(|err| ConfigLoadError::Deserialize {
                    path: file_path.to_string(),
                    message: err.to_string(),
                })?;

        parsed_config
            .validate()
            .map_err(ConfigLoadError::SshConfig)?;
        Ok(parsed_config)
    }

    /// Validates settings that require external checks.
    ///
    /// Currently this validates `ssh.config_file` when configured. Validation is
    /// explicit so programmatic settings construction remains pure data
    /// construction, while callers can run the same checks used by
    /// [`Settings::from_file`].
    pub fn validate(&self) -> Result<(), SshConfigError> {
        self.ssh.validate()
    }

    pub fn core(&self) -> &CoreConfig {
        &self.core
    }

    pub fn inventory(&self) -> &InventoryConfig {
        &self.inventory
    }

    pub fn ssh(&self) -> &SSHConfig {
        &self.ssh
    }

    pub fn runner(&self) -> &RunnerConfig {
        &self.runner
    }

    pub fn logging(&self) -> &LoggingConfig {
        &self.logging
    }
}

/// Parses JSON (`is_json = true`) or YAML settings into a `config::Value` tree.
///
/// Requires a mapping at the document root. Empty or comment-only YAML produces
/// an empty mapping so settings deserialize to their defaults; multiple YAML
/// documents are rejected. JSON is converted to a YAML value tree to share the
/// recursive conversion in [`document_value`] without losing unsigned integers.
/// Field-specific settings validation happens during later deserialization.
///
/// Returns an error for invalid syntax, multiple documents, an invalid root, or
/// a value that cannot be converted by [`document_value`].
fn parse_document(contents: &str, is_json: bool) -> Result<Value, String> {
    let document = if is_json {
        let document: serde_json::Value =
            serde_json::from_str(contents).map_err(|error| error.to_string())?;
        serde_yaml::to_value(document).map_err(|error| error.to_string())?
    } else {
        if contents.lines().all(|line| {
            let line = line.trim();
            line.is_empty() || line.starts_with('#')
        }) {
            return Ok(Value::new(None, ValueKind::Table(Default::default())));
        }
        let mut documents = serde_yaml::Deserializer::from_str(contents);
        let Some(document) = documents.next() else {
            return Ok(Value::new(None, ValueKind::Table(Default::default())));
        };
        let document =
            serde_yaml::Value::deserialize(document).map_err(|error| error.to_string())?;
        if documents.next().is_some() {
            return Err("settings must contain a single YAML document".to_string());
        }
        document
    };
    if !document.is_mapping() {
        return Err("settings root must be a mapping".to_string());
    }
    document_value(document)
}

/// Recursively converts a parsed document tree into `config::Value`.
///
/// Scalars are converted directly, preserving signed integers, unsigned integers,
/// and floats as distinct numeric types. Sequences call this function for each
/// element, mappings call it for each nested value, and tagged YAML values call
/// it for their underlying value. Scalars terminate each recursive branch.
///
/// Mapping keys become strings; string, numeric, and boolean keys are accepted.
/// Returns an error for unsupported keys or numeric values, propagating errors
/// from nested collections to the caller. Settings-field validation is separate.
fn document_value(document: serde_yaml::Value) -> Result<Value, String> {
    use serde_yaml::Value as Yaml;
    let kind = match document {
        Yaml::Null => ValueKind::Nil,
        Yaml::Bool(value) => ValueKind::Boolean(value),
        Yaml::Number(value) => {
            if let Some(value) = value.as_i64() {
                ValueKind::I64(value)
            } else if let Some(value) = value.as_u64() {
                ValueKind::U64(value)
            } else {
                ValueKind::Float(value.as_f64().ok_or("invalid numeric setting")?)
            }
        }
        Yaml::String(value) => ValueKind::String(value),
        Yaml::Sequence(values) => ValueKind::Array(
            values
                .into_iter()
                .map(document_value)
                .collect::<Result<_, _>>()?,
        ),
        Yaml::Mapping(values) => ValueKind::Table(
            values
                .into_iter()
                .map(|(key, value)| {
                    let key = match key {
                        Yaml::String(key) => key,
                        Yaml::Number(key) => key.to_string(),
                        Yaml::Bool(key) => key.to_string(),
                        _ => {
                            return Err(
                                "setting names must be scalar strings, numbers, or booleans"
                                    .to_string(),
                            );
                        }
                    };
                    Ok((key, document_value(value)?))
                })
                .collect::<Result<_, String>>()?,
        ),
        Yaml::Tagged(value) => return document_value(value.value),
    };
    Ok(Value::new(None, kind))
}

impl Settings {
    pub fn builder() -> SettingsBuilder {
        SettingsBuilder::default()
    }
}

/// Builder for `Settings`.
#[derive(Default)]
pub struct SettingsBuilder {
    core: Option<CoreConfig>,
    inventory: Option<InventoryConfig>,
    ssh: Option<SSHConfig>,
    runner: Option<RunnerConfig>,
    logging: Option<LoggingConfig>,
}

impl SettingsBuilder {
    pub fn core(mut self, core: CoreConfig) -> Self {
        self.core = Some(core);
        self
    }

    pub fn inventory(mut self, inventory: InventoryConfig) -> Self {
        self.inventory = Some(inventory);
        self
    }

    pub fn ssh(mut self, ssh: SSHConfig) -> Self {
        self.ssh = Some(ssh);
        self
    }

    pub fn runner(mut self, runner: RunnerConfig) -> Self {
        self.runner = Some(runner);
        self
    }

    pub fn logging(mut self, logging: LoggingConfig) -> Self {
        self.logging = Some(logging);
        self
    }

    pub fn build(self) -> Settings {
        Settings {
            core: self.core.unwrap_or_default(),
            inventory: self.inventory.unwrap_or_default(),
            ssh: self.ssh.unwrap_or_default(),
            runner: self.runner.unwrap_or_default(),
            logging: self.logging.unwrap_or_default(),
        }
    }
}
