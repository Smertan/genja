//! Plugin type system and trait definitions for the plugin manager.
//!
//! This module defines the core plugin architecture used throughout the Genja plugin system.
//! It provides trait definitions for different plugin types, type aliases for common patterns,
//! and the `Plugins` enum for working with heterogeneous plugin collections.
//!
//! # Overview
//!
//! The plugin system is built around a hierarchy of traits that define different plugin
//! capabilities:
//!
//! ```text
//! ┌───────────────────────────────────────────────────────────────┐
//! │                        Plugin (Base)                          │
//! │                   - name() -> String                          │
//! │                   - group() -> String                         │
//! └───────────────────────────┬───────────────────────────────────┘
//!                             │
//!           ┌─────────────────┼─────────────────┬─────────────────┬─────────────────┬─────────────────┐
//!           │                 │                 │                 │                 │                 │
//!           ▼                 ▼                 ▼                 ▼                 ▼                 ▼    
//! ┌─────────────────┐┌─────────────────┐┌─────────────────┐┌─────────────────┐┌─────────────────┐┌─────────────────┐
//! │PluginConnection ││PluginInventory  ││AsyncPluginInv.  ││  PluginRunner   ││PluginTransform  ││PluginProcessor  │
//! │                 ││                 ││                 ││                 ││    Function     ││                 │
//! │ - create()      ││ - load()        ││ - load_async()  ││ - run_task()    ││ - transform_    ││ - processor()   │
//! │ - open()        ││                 ││                 ││ - run_tasks()   ││   function()    ││                 │
//! │ - close()       ││                 ││                 ││                 ││                 ││                 │
//! │ - is_alive()    ││                 ││                 ││                 ││                 ││                 │
//! └─────────────────┘└─────────────────┘└─────────────────┘└─────────────────┘└─────────────────┘└─────────────────┘
//! ```
//!
//! # Plugin Types
//!
//! ## Base Plugin Trait
//!
//! All plugins must implement the [`Plugin`] trait, which provides:
//! - A unique name for identification
//! - A group classification for organizational purposes
//!
//! ## Specialized Plugin Traits
//!
//! ### [`PluginConnection`]
//! Manages device connections with lifecycle hooks for establishing and tearing down
//! sessions. Used for protocols like SSH, Telnet, NETCONF, etc.
//!
//! **Key Methods:**
//! - `create()` - Create new connection instances per host
//! - `open()` - Establish connection with resolved parameters
//! - `close()` - Tear down connection and cleanup resources
//! - `is_alive()` - Check connection health status
//!
//! ### [`PluginInventory`]
//! Loads and prepares inventory data from various sources. Overrides default
//! inventory loading behavior.
//!
//! **Key Methods:**
//! - `load()` - Load inventory from source (files, APIs, databases, etc.)
//!
//! ### [`AsyncPluginInventory`]
//! Loads and prepares inventory data asynchronously for remote sources such as
//! HTTP APIs, databases, or service-discovery systems.
//!
//! **Key Methods:**
//! - `load_async()` - Load inventory from an async source
//!
//! ### [`PluginRunner`]
//! Executes tasks against sets of hosts. Provides different execution strategies
//! (sequential, parallel, etc.).
//!
//! **Key Methods:**
//! - `run_task()` - Execute a single task
//! - `run_tasks()` - Execute an ordered list of root task trees
//!
//! ### [`PluginTransformFunction`]
//! Provides inventory transformation functions for normalizing or modifying
//! inventory data during loading.
//!
//! **Key Methods:**
//! - `transform_function()` - Returns the transform function implementation
//!
//! ### [`PluginProcessor`]
//! Provides task-result lifecycle hooks. Processor plugins are registered by
//! name, and tasks opt into them by listing processor names on the task or with
//! `#[genja_task(processors = ["name"])]` when using the task authoring macro.
//!
//! **Key Methods:**
//! - `processor()` - Returns the task processor implementation
//!
//! # Type Aliases
//!
//! The module provides several type aliases for common patterns:
//!
//! - [`PathString`] - Filesystem path to a plugin library
//! - [`GroupOrName`] - Plugin name or group identifier
//! - [`PluginName`] - Display name for plugin identification
//! - [`PluginResult`] - Result type for plugin loading operations
//! - [`PluginCreate`] - Factory function signature for plugin creation
//!
//! # The Plugins Enum
//!
//! The [`Plugins`] enum provides a heterogeneous container for different plugin types,
//! allowing them to be stored in a single collection:
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::Plugins;
//!
//! // Store different plugin types in a single vector
//! let plugins: Vec<Plugins> = vec![
//!     // Plugins::Connection(Box::new(ssh_plugin)),
//!     // Plugins::Inventory(Box::new(file_plugin)),
//!     // Plugins::AsyncInventory(Box::new(remote_inventory_plugin)),
//!     // Plugins::Processor(Box::new(audit_processor_plugin)),
//!     // Plugins::Runner(Box::new(threaded_runner)),
//! ];
//! ```
//!
//! # Plugin Metadata
//!
//! ## PluginEntry
//!
//! The [`PluginEntry`] enum represents plugin configuration in metadata:
//!
//! ```toml
//! # Individual plugin
//! [package.metadata.plugins]
//! ssh_plugin = "/path/to/libssh_plugin.so"
//!
//! # Grouped plugins
//! [package.metadata.plugins.connection]
//! ssh = "/path/to/libssh.so"
//! telnet = "/path/to/libtelnet.so"
//!
//! # Grouped by plugin type
//! [package.metadata.plugins.processor]
//! audit = "/path/to/libaudit_processor.so"
//! ```
//!
//! ## PluginInfo
//!
//! The [`PluginInfo`] struct combines a plugin instance with its optional group:
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::PluginInfo;
//!
//! // let info = PluginInfo {
//! //     plugin: Box::new(my_plugin),
//! //     group: Some("network".to_string()),
//! // };
//! ```
//!
//! # Usage Examples
//!
//! ## Implementing a Connection Plugin
//!
//! ```rust
//! use async_trait::async_trait;
//! use genja_plugin_manager::plugin_types::{Plugin, PluginConnection};
//! use genja_core::inventory::{ConnectionKey, ResolvedConnectionParams};
//!
//! #[derive(Debug)]
//! struct SshPlugin {
//!     key: ConnectionKey,
//!     connected: bool,
//! }
//!
//! impl Plugin for SshPlugin {
//!     fn name(&self) -> String {
//!         "ssh".to_string()
//!     }
//! }
//!
//! #[async_trait]
//! impl PluginConnection for SshPlugin {
//!     fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
//!         Box::new(SshPlugin {
//!             key: key.clone(),
//!             connected: false,
//!         })
//!     }
//!
//!     async fn open(&mut self, params: &ResolvedConnectionParams) -> Result<(), genja_core::inventory::ConnectionOpenError> {
//!         // Establish SSH connection
//!         let _ = params;
//!         self.connected = true;
//!         Ok(())
//!     }
//!
//!     fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
//!         // Clean up SSH connection
//!         self.connected = false;
//!         Ok(self.key.clone())
//!     }
//!
//!     fn is_alive(&self) -> bool {
//!         self.connected
//!     }
//! }
//! ```
//!
//! ## Implementing an Inventory Plugin
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::{Plugin, PluginInventory};
//! use genja_plugin_manager::PluginManager;
//! use genja_core::{Settings, InventoryLoadError};
//! use genja_core::inventory::Inventory;
//!
//! #[derive(Debug)]
//! struct DatabaseInventoryPlugin;
//!
//! impl Plugin for DatabaseInventoryPlugin {
//!     fn name(&self) -> String {
//!         "database_inventory".to_string()
//!     }
//! }
//!
//! impl PluginInventory for DatabaseInventoryPlugin {
//!     fn load(
//!         &self,
//!         settings: &Settings,
//!         plugins: &PluginManager,
//!     ) -> Result<Inventory, InventoryLoadError> {
//!         // Load inventory from database
//!         // let inventory = fetch_from_database(settings)?;
//!         // Ok(inventory)
//!         unimplemented!()
//!     }
//! }
//! ```
//!
//! ## Implementing an Async Inventory Plugin
//!
//! ```rust
//! use async_trait::async_trait;
//! use genja_plugin_manager::plugin_types::{AsyncPluginInventory, Plugin};
//! use genja_plugin_manager::PluginManager;
//! use genja_core::{InventoryLoadError, Settings};
//! use genja_core::inventory::Inventory;
//!
//! #[derive(Debug)]
//! struct RemoteInventoryPlugin;
//!
//! impl Plugin for RemoteInventoryPlugin {
//!     fn name(&self) -> String {
//!         "remote_inventory".to_string()
//!     }
//! }
//!
//! #[async_trait]
//! impl AsyncPluginInventory for RemoteInventoryPlugin {
//!     async fn load_async(
//!         &self,
//!         settings: &Settings,
//!         plugins: &PluginManager,
//!     ) -> Result<Inventory, InventoryLoadError> {
//!         let _ = (settings, plugins);
//!         Ok(Inventory::builder().build())
//!     }
//! }
//! ```
//!
//! ## Implementing a Runner Plugin
//!
//! ```rust
//! use async_trait::async_trait;
//! use genja_plugin_manager::plugin_types::{Plugin, PluginRunner};
//! use genja_core::inventory::Hosts;
//! use genja_core::settings::RunnerConfig;
//! use genja_core::task::{TaskDefinition, TaskResults, TaskRunOptions};
//!
//! #[derive(Debug)]
//! struct ExampleSequentialRunner;
//!
//! impl Plugin for ExampleSequentialRunner {
//!     fn name(&self) -> String {
//!         // This is a custom plugin example. The built-in Genja runner name is `serial`.
//!         "example_sequential".to_string()
//!     }
//! }
//!
//! #[async_trait]
//! impl PluginRunner for ExampleSequentialRunner {
//!     async fn run_task(
//!         &self,
//!         task: &TaskDefinition,
//!         hosts: &Hosts,
//!         connection_resolver: Option<std::sync::Arc<dyn genja_core::task::TaskConnectionResolver>>,
//!         runner_config: &RunnerConfig,
//!         run_options: TaskRunOptions,
//!     ) -> Result<TaskResults, genja_core::GenjaError> {
//!         // Execute task sequentially on each host
//!         let _ = (task, hosts, connection_resolver, runner_config, run_options);
//!         Ok(TaskResults::new("example_sequential"))
//!     }
//!
//!     // `run_tasks(...)` has a default implementation that preserves task order
//!     // and delegates each root task tree to `run_task(...)`. Override it only when
//!     // the runner needs custom batching behavior.
//! }
//! ```
//!
//! ## Implementing a Processor Plugin
//!
//! ```rust
//! use genja_core::task::{
//!     HostTaskResult, TaskProcessor, TaskProcessorContext, TaskResults,
//! };
//! use genja_plugin_manager::plugin_types::{Plugin, PluginProcessor};
//! use std::sync::Arc;
//!
//! #[derive(Debug)]
//! struct AuditProcessorPlugin;
//!
//! impl Plugin for AuditProcessorPlugin {
//!     fn name(&self) -> String {
//!         "audit".to_string()
//!     }
//! }
//!
//! impl PluginProcessor for AuditProcessorPlugin {
//!     fn processor(&self) -> Arc<dyn TaskProcessor> {
//!         Arc::new(AuditProcessor)
//!     }
//! }
//!
//! struct AuditProcessor;
//!
//! impl TaskProcessor for AuditProcessor {
//!     fn on_task_finish(
//!         &self,
//!         context: &TaskProcessorContext,
//!         results: &mut TaskResults,
//!     ) -> Result<(), genja_core::GenjaError> {
//!         let _ = (context, results);
//!         Ok(())
//!     }
//!
//!     fn on_instance_finish(
//!         &self,
//!         context: &TaskProcessorContext,
//!         result: &mut HostTaskResult,
//!     ) -> Result<(), genja_core::GenjaError> {
//!         let _ = (context, result);
//!         Ok(())
//!     }
//! }
//! ```
//!
//! ## Implementing a Transform Function Plugin
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::{Plugin, PluginTransformFunction};
//! use genja_core::inventory::{TransformFunction, Host, BaseBuilderHost};
//!
//! #[derive(Debug)]
//! struct NormalizeHostnamePlugin;
//!
//! impl Plugin for NormalizeHostnamePlugin {
//!     fn name(&self) -> String {
//!         "normalize_hostname".to_string()
//!     }
//! }
//!
//! impl PluginTransformFunction for NormalizeHostnamePlugin {
//!     fn transform_function(&self) -> TransformFunction {
//!         TransformFunction::new(|host: &Host, _options| {
//!             // Normalize hostname to lowercase
//!             if let Some(hostname) = host.hostname() {
//!                 host.to_builder().hostname(hostname.to_lowercase()).build()
//!             } else {
//!                 host.clone()
//!             }
//!         })
//!     }
//! }
//! ```
//!
//! ## Working with the Plugins Enum
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::Plugins;
//!
//! fn process_plugin(plugin: &Plugins) {
//!     match plugin {
//!         Plugins::Connection(conn) => {
//!             println!("Connection plugin: {}", conn.name());
//!         }
//!         Plugins::Inventory(inv) => {
//!             println!("Inventory plugin: {}", inv.name());
//!         }
//!         Plugins::AsyncInventory(inv) => {
//!             println!("Async inventory plugin: {}", inv.name());
//!         }
//!         Plugins::Processor(processor) => {
//!             println!("Processor plugin: {}", processor.name());
//!         }
//!         Plugins::Runner(runner) => {
//!             println!("Runner plugin: {}", runner.name());
//!         }
//!         Plugins::TransformFunction(tf) => {
//!             println!("Transform function plugin: {}", tf.name());
//!         }
//!     }
//! }
//! ```
//!
//! # Plugin Factory Functions
//!
//! Plugins are created through factory functions exported from dynamic libraries:
//!
//! ```rust
//! use genja_plugin_manager::plugin_types::Plugins;
//!
//! #[unsafe(no_mangle)]
//! pub fn create_plugins() -> Vec<Plugins> {
//!     vec![
//!         // Plugins::Connection(Box::new(SshPlugin::new())),
//!         // Plugins::Processor(Box::new(AuditProcessorPlugin)),
//!         // Plugins::Runner(Box::new(SequentialRunner)),
//!     ]
//! }
//!

use async_trait::async_trait;
use libloading::Library;
use serde::Deserialize;
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::fmt::Debug;

use crate::PluginManager;
use genja_core::inventory::{
    ConnectionKey, Hosts, Inventory, ResolvedConnectionParams, TransformFunction,
};
use genja_core::settings::RunnerConfig;
use genja_core::task::{
    TaskConnectionResolver, TaskDefinition, TaskProcessor, TaskResults, TaskRunOptions, Tasks,
};
use genja_core::{InventoryLoadError, Settings};
use std::sync::Arc;
/// Filesystem path to a plugin or plugin metadata entry.
pub type PathString = String;
/// Shared alias for a group name or plugin name key.
pub type GroupOrName = String;
/// Display name used to identify a plugin in the registry.
pub type PluginName = String;
/// Result of loading a plugin library and its exported plugin instances.
pub type PluginResult = Result<(Library, Vec<Box<dyn Plugin>>), Box<dyn std::error::Error>>;
/// Signature for a plugin factory function exported by dynamic libraries.
pub type PluginCreate = unsafe fn() -> Vec<Box<dyn Plugin>>;

/// Signature for a plugin factory function exported by dynamic libraries.
pub type PluginCreatePlugins = unsafe fn() -> Vec<Plugins>;
/// Result of loading a plugin library and its exported plugin instances.
pub type PluginResultPlugins = Result<(Library, Vec<Plugins>), Box<dyn std::error::Error>>;

/// Plugin entry in metadata, either a single path or a named group of paths.
#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum PluginEntry {
    Individual(PathString),
    Group(HashMap<String, PathString>),
}

/// Information about a loaded plugin, including the plugin itself and its group.
pub struct PluginInfo {
    pub plugin: Box<dyn Plugin>,
    pub group: Option<String>,
}

/// Base plugin interface implemented by all plugins.
///
/// Provides a name and an optional group label.
pub trait Plugin: Send + Sync + Any {
    /// The name of the plugin. This is used to identify the plugin.
    fn name(&self) -> String;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("BasePlugin")
    }
}

/// Loads or prepares inventory data for the system.
///
/// Inventory plugins override the default inventory loading behavior provided
/// by the settings module. They provide the source of host data consumed by
/// runners and transforms. Implementations should be safe to call from multiple
/// threads and should avoid mutating shared state without synchronization.
pub trait PluginInventory: Plugin {
    /// Load and return inventory data for the system.
    fn load(
        &self,
        settings: &Settings,
        plugins: &PluginManager,
    ) -> Result<Inventory, InventoryLoadError>;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("InventoryPlugin")
    }
}

/// Loads or prepares inventory data for the system asynchronously.
///
/// Async inventory plugins are intended for remote inventory sources such as
/// HTTP APIs, databases, or service-discovery systems. The runtime can prefer
/// them from async construction paths while keeping synchronous inventory
/// plugins available for file-based and blocking implementations.
#[async_trait]
pub trait AsyncPluginInventory: Plugin {
    /// Load and return inventory data for the system.
    async fn load_async(
        &self,
        settings: &Settings,
        plugins: &PluginManager,
    ) -> Result<Inventory, InventoryLoadError>;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("InventoryPlugin")
    }
}

impl Debug for dyn Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {{ name: {} }}", Plugin::group(self), self.name())
    }
}

impl Debug for dyn PluginInventory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            PluginInventory::group(self),
            self.name()
        )
    }
}

impl Debug for dyn AsyncPluginInventory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            AsyncPluginInventory::group(self),
            self.name()
        )
    }
}

impl Debug for dyn PluginConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            PluginConnection::group(self),
            self.name()
        )
    }
}

/// Executes tasks against a set of hosts.
///
/// Runner plugins provide task execution for a given inventory and task list.
/// Implementers should be safe to call from multiple threads and should avoid
/// mutating shared state without synchronization.
#[async_trait]
pub trait PluginRunner: Plugin {
    /// Whether this runner executes custom task retry policies attached to
    /// [`TaskDefinition`] values.
    ///
    /// The default is `false`. Return `true` when the runner delegates task
    /// execution to the core `TaskDefinition` start path or otherwise applies
    /// its selected policy while retaining the runtime retry safety checks.
    fn supports_custom_task_retry_policy(&self) -> bool {
        false
    }

    /// Run a single task against the provided hosts.
    async fn run_task(
        &self,
        task: &TaskDefinition,
        hosts: &Hosts,
        connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
        runner_config: &RunnerConfig,
        run_options: TaskRunOptions,
    ) -> Result<TaskResults, genja_core::GenjaError>;

    /// Run all tasks in the provided task list against the provided hosts.
    ///
    /// The default implementation preserves the order of `tasks`, executing each
    /// root task tree by delegating to [`Self::run_task`]. Runners can override this
    /// when they need custom batching behavior.
    ///
    /// Genja calls this method only when both the task-list failure and timeout
    /// controls are `Continue`. Otherwise, Genja calls [`Self::run_task`] once per
    /// root so it can update host eligibility between roots.
    async fn run_tasks(
        &self,
        tasks: &Tasks,
        hosts: &Hosts,
        connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
        runner_config: &RunnerConfig,
        run_options: TaskRunOptions,
    ) -> Result<Vec<TaskResults>, genja_core::GenjaError> {
        let mut results = Vec::with_capacity(tasks.len());
        for task in tasks.iter() {
            let result = self
                .run_task(
                    task,
                    hosts,
                    connection_resolver.clone(),
                    runner_config,
                    run_options,
                )
                .await;
            match result {
                Ok(result) => results.push(result),
                Err(error) => {
                    return Err(genja_core::GenjaError::with_partial_task_results(
                        results, error,
                    ));
                }
            }
        }
        Ok(results)
    }

    /// Returns the group name
    fn group(&self) -> String {
        String::from("RunnerPlugin")
    }
}

impl Debug for dyn PluginRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            PluginRunner::group(self),
            self.name()
        )
    }
}

/// Provides an inventory transform function.
///
/// Transform-function plugins supply a `TransformFunction` used to modify or
/// normalize inventory data during loading.
pub trait PluginTransformFunction: Plugin {
    /// Returns a transform function instance for inventory processing.
    fn transform_function(&self) -> TransformFunction;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("TransformFunctionPlugin")
    }
}

impl Debug for dyn PluginTransformFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            PluginTransformFunction::group(self),
            self.name()
        )
    }
}

/// Provides task-result processing hooks.
///
/// Processor plugins are registered by name and made available before runner
/// execution. Each task selects the processor names it wants. Sub-tasks select
/// their own processors, which keeps deeply nested task behavior explicit.
pub trait PluginProcessor: Plugin {
    /// Returns the processor implementation used during task execution.
    fn processor(&self) -> Arc<dyn TaskProcessor>;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("ProcessorPlugin")
    }
}

impl Debug for dyn PluginProcessor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {{ name: {} }}",
            PluginProcessor::group(self),
            self.name()
        )
    }
}

/// Manages device connections for plugins that need an explicit session.
///
/// Connection plugins provide lifecycle hooks for establishing and tearing down
/// connections and expose a connection operation for downstream use.
#[async_trait]
pub trait PluginConnection: Plugin {
    /// Create a new per-host connection instance.
    fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection>;

    /// Open a connection to a device, preserving backend failure classification.
    ///
    /// Use `ConnectionOpenError::from(message)` when eligibility is unknown.
    /// Classification alone does not establish safe cancellation or cleanup.
    async fn open(
        &mut self,
        params: &ResolvedConnectionParams,
    ) -> Result<(), genja_core::inventory::ConnectionOpenError>;

    async fn execute_command(&mut self, _command: &str) -> Result<String, String> {
        Err("connection plugin does not implement execute_command".to_string())
    }

    /// Close this instance or return a diagnostic without claiming successful cleanup.
    ///
    /// Omit credentials from errors. Success confirms local cleanup only, not that
    /// remote operations stopped. Rebuild dynamic plugins when this trait changes.
    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError>;

    /// Returns `true` if the connection is alive.
    fn is_alive(&self) -> bool;

    /// Returns the group name
    fn group(&self) -> String {
        String::from("ConnectionPlugin")
    }
}

/// Heterogeneous container for supported plugin trait objects.
///
/// Each variant wraps a boxed trait object that implements a specific plugin
/// interface.
#[derive(Debug)]
pub enum Plugins {
    Connection(Box<dyn PluginConnection>),
    Inventory(Box<dyn PluginInventory>),
    AsyncInventory(Box<dyn AsyncPluginInventory>),
    Processor(Box<dyn PluginProcessor>),
    Runner(Box<dyn PluginRunner>),
    TransformFunction(Box<dyn PluginTransformFunction>),
}

impl Plugins {
    /// Return the plugin's declared name.
    pub fn name(&self) -> String {
        match self {
            Plugins::Connection(connection) => connection.name(),
            Plugins::Inventory(inventory) => inventory.name(),
            Plugins::AsyncInventory(inventory) => inventory.name(),
            Plugins::Processor(processor) => processor.name(),
            Plugins::Runner(runner) => runner.name(),
            Plugins::TransformFunction(transform) => transform.name(),
        }
    }

    /// Return the logical group name for this plugin variant.
    pub fn group_name(&self) -> String {
        match self {
            Plugins::Connection(_) => String::from("Connection"),
            Plugins::Inventory(_) => String::from("Inventory"),
            Plugins::AsyncInventory(_) => String::from("Inventory"),
            Plugins::Processor(_) => String::from("Processor"),
            Plugins::Runner(_) => String::from("Runner"),
            Plugins::TransformFunction(_) => String::from("TransformFunction"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genja_core::inventory::{
        ConnectionKey, Host, Hosts, ResolvedConnectionParams, TransformFunction,
    };
    use genja_core::task::{
        HostTaskResult, Task, TaskError, TaskExecutionMode, TaskInfo, TaskRuntimeContext,
        TaskSuccess,
    };
    use serde_json::{Value, json};
    use std::future::Future;
    use tokio::runtime::Builder;

    #[derive(Debug)]
    struct DummyPlugin {
        name: &'static str,
    }

    impl DummyPlugin {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl Plugin for DummyPlugin {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    #[derive(Debug)]
    struct DummyInventory {
        name: &'static str,
    }

    impl DummyInventory {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl Plugin for DummyInventory {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    impl PluginInventory for DummyInventory {
        fn load(
            &self,
            _settings: &Settings,
            _plugins: &PluginManager,
        ) -> Result<Inventory, InventoryLoadError> {
            Ok(Inventory::builder().build())
        }
    }

    #[derive(Debug)]
    struct DummyAsyncInventory {
        name: &'static str,
    }

    impl DummyAsyncInventory {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl Plugin for DummyAsyncInventory {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    #[async_trait]
    impl AsyncPluginInventory for DummyAsyncInventory {
        async fn load_async(
            &self,
            _settings: &Settings,
            _plugins: &PluginManager,
        ) -> Result<Inventory, InventoryLoadError> {
            Ok(Inventory::builder().build())
        }
    }

    #[derive(Debug)]
    struct DummyRunner {
        name: &'static str,
    }

    impl DummyRunner {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl Plugin for DummyRunner {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    #[async_trait]
    impl PluginRunner for DummyRunner {
        async fn run_task(
            &self,
            task: &TaskDefinition,
            _hosts: &Hosts,
            _connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
            _runner_config: &RunnerConfig,
            _run_options: TaskRunOptions,
        ) -> Result<TaskResults, genja_core::GenjaError> {
            Ok(TaskResults::new(task.name()))
        }
    }

    struct DummyTask {
        name: &'static str,
    }

    impl TaskInfo for DummyTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for DummyTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    fn run_async<F: Future>(future: F) -> F::Output {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(future)
    }

    #[derive(Debug)]
    struct DummyTransform {
        name: &'static str,
    }

    impl DummyTransform {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl Plugin for DummyTransform {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    impl PluginTransformFunction for DummyTransform {
        fn transform_function(&self) -> TransformFunction {
            TransformFunction::new(|host, _| host.clone())
        }
    }

    #[derive(Debug)]
    struct DummyConnection {
        name: &'static str,
        key: ConnectionKey,
        alive: bool,
    }

    impl DummyConnection {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                key: ConnectionKey::new("host1", "dummy"),
                alive: false,
            }
        }
    }

    impl Plugin for DummyConnection {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for DummyConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            Box::new(Self {
                name: self.name,
                key: key.clone(),
                alive: false,
            })
        }

        async fn open(
            &mut self,
            _params: &ResolvedConnectionParams,
        ) -> Result<(), genja_core::inventory::ConnectionOpenError> {
            self.alive = true;
            Ok(())
        }

        fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
            self.alive = false;
            Ok(self.key.clone())
        }

        fn is_alive(&self) -> bool {
            self.alive
        }
    }

    #[test]
    fn plugin_entry_deserializes_individual_and_group() {
        let individual: PluginEntry = serde_json::from_value(json!("path/to/lib.so")).unwrap();
        match individual {
            PluginEntry::Individual(path) => assert_eq!(path, "path/to/lib.so"),
            PluginEntry::Group(_) => panic!("expected individual plugin entry"),
        }

        let grouped: PluginEntry = serde_json::from_value(json!({
            "ssh": "path/to/libssh.so",
            "telnet": "path/to/libtelnet.so"
        }))
        .unwrap();

        match grouped {
            PluginEntry::Group(map) => {
                assert_eq!(map.get("ssh"), Some(&"path/to/libssh.so".to_string()));
                assert_eq!(map.get("telnet"), Some(&"path/to/libtelnet.so".to_string()));
            }
            PluginEntry::Individual(_) => panic!("expected grouped plugin entry"),
        }
    }

    #[test]
    fn plugins_name_and_group_name_match_variants() {
        let connection = Plugins::Connection(Box::new(DummyConnection::new("conn")));
        let inventory = Plugins::Inventory(Box::new(DummyInventory::new("inv")));
        let async_inventory = Plugins::AsyncInventory(Box::new(DummyAsyncInventory::new("ainv")));
        let runner = Plugins::Runner(Box::new(DummyRunner::new("run")));
        let transform = Plugins::TransformFunction(Box::new(DummyTransform::new("tf")));

        assert_eq!(connection.name(), "conn");
        assert_eq!(connection.group_name(), "Connection");

        assert_eq!(inventory.name(), "inv");
        assert_eq!(inventory.group_name(), "Inventory");

        assert_eq!(async_inventory.name(), "ainv");
        assert_eq!(async_inventory.group_name(), "Inventory");

        assert_eq!(runner.name(), "run");
        assert_eq!(runner.group_name(), "Runner");

        assert_eq!(transform.name(), "tf");
        assert_eq!(transform.group_name(), "TransformFunction");
    }

    #[test]
    fn debug_impls_include_group_and_name() {
        let base = DummyPlugin::new("base");
        let inventory = DummyInventory::new("inv");
        let runner = DummyRunner::new("run");
        let transform = DummyTransform::new("tf");
        let connection = DummyConnection::new("conn");

        let base_dbg = format!("{:?}", &base as &dyn Plugin);
        let inventory_dbg = format!("{:?}", &inventory as &dyn PluginInventory);
        let runner_dbg = format!("{:?}", &runner as &dyn PluginRunner);
        let transform_dbg = format!("{:?}", &transform as &dyn PluginTransformFunction);
        let connection_dbg = format!("{:?}", &connection as &dyn PluginConnection);

        assert_eq!(base_dbg, "BasePlugin { name: base }");
        assert_eq!(inventory_dbg, "InventoryPlugin { name: inv }");
        assert_eq!(runner_dbg, "RunnerPlugin { name: run }");
        assert_eq!(transform_dbg, "TransformFunctionPlugin { name: tf }");
        assert_eq!(connection_dbg, "ConnectionPlugin { name: conn }");
    }

    #[test]
    fn runner_default_run_tasks_delegates_to_run_task_in_task_order() {
        let runner = DummyRunner::new("run");
        let mut tasks = Tasks::new();
        tasks.add_task(DummyTask { name: "first" });
        tasks.add_task(DummyTask { name: "second" });

        let results = run_async(runner.run_tasks(
            &tasks,
            &Hosts::new(),
            None,
            &RunnerConfig::default(),
            TaskRunOptions::new(0),
        ))
        .expect("default run_tasks should execute");

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].task_name(), "first");
        assert_eq!(results[1].task_name(), "second");
    }

    #[test]
    fn plugin_info_holds_group_and_plugin() {
        let info = PluginInfo {
            plugin: Box::new(DummyPlugin::new("example")),
            group: Some("network".to_string()),
        };

        assert_eq!(info.plugin.name(), "example");
        assert_eq!(info.group.as_deref(), Some("network"));
    }

    #[test]
    fn plugin_entry_rejects_invalid_shapes() {
        let bad_individual: Result<PluginEntry, _> = serde_json::from_value(serde_json::json!(123));
        assert!(bad_individual.is_err());

        let bad_group: Result<PluginEntry, _> = serde_json::from_value(serde_json::json!({
            "ssh": 123,
            "telnet": false
        }));
        assert!(bad_group.is_err());
    }
}
