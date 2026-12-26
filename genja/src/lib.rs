//! # Genja
//!
//! The main runtime composition layer for the Genja network automation framework.
//!
//! This crate provides the [`Genja`] type, which orchestrates inventory management,
//! plugin loading, and task execution. It serves as the primary entry point for
//! building and running network automation workflows.
//! [`Genja::shutdown`] and [`Genja::shutdown_async`] stop admission across shared
//! views and return a bounded observation of manager cleanup and pending work.
//!
//! ## Quick Start
//!
//! ```no_run
//! use genja::Genja;
//! use genja_core::Settings;
//!
//! // Load settings and inventory from a settings file
//! let genja = Genja::from_settings_file("config.yaml")?;
//!
//! // Or load inventory from programmatic settings
//! let settings = Settings::from_file("config.yaml")?;
//! let genja = Genja::from_settings(settings)?;
//!
//! // Or provide inventory explicitly and use settings for runtime options
//! let settings = Settings::from_file("config.yaml")?;
//! let inventory = genja_core::inventory::Inventory::builder()
//!     .hosts(genja_core::inventory::Hosts::new())
//!     .build();
//!
//! let genja = Genja::builder(inventory)
//!     .with_settings(settings)
//!     .build()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## Optional CLI Support
//!
//! Enable the `genja-cli` Cargo feature to access CLI helpers through
//! `genja::cli`. This feature is disabled by default. A project-specific binary
//! must link its task registrations and call `genja::cli::run_main()` to expose
//! discovery commands. Enabling the feature does not install an executable.
//! Configured Python task modules are discovered through `genja-py` in the
//! selected Python environment when `[tool.genja.tasks]` is present.
//!
//! The optional `genja-tui` feature also enables CLI support and exposes the
//! terminal task browser through `genja::cli::tui`. It is disabled by default. Browser
//! state, descriptor loading, keyboard navigation, task table rendering, and the
//! full-screen `run_tui` runner are available. Project-local binaries can call
//! `genja::cli::tui::run_main()` after linking their task crate.
//!
//! ## Architecture
//!
//! - **Inventory**: Manages hosts, groups, and defaults
//! - **Plugins**: Extensible plugin system for inventory sources and task runners
//! - **Settings**: Configuration loaded from files or environment variables
//!
//! ## Plugin Runtime Layout
//!
//! Built-in plugins are always available. Dynamic plugins are loaded from a
//! `plugins` directory beside the running executable. A typical build output
//! layout looks like:
//!
//! ```text
//! target/
//!   debug/
//!     your_app
//!     plugins/
//!       libyour_plugin.so
//! ```
//!
//! When using `genja_plugin_manager::build_support::copy_plugins_from_manifest()`
//! from an end-user application's `build.rs`, plugin artifacts declared in that
//! application's `[package.metadata.plugins]` are copied into this
//! profile-specific `plugins` directory automatically.
//!
//! See [`Genja`] for the main API and [`GenjaBuilder`] for construction patterns.

pub use ::async_trait::async_trait;
/// CLI helpers for project-local task registries, enabled by the `genja-cli` feature.
///
/// The `genja-tui` feature also enables this export and the `cli::tui` browser.
///
/// Link your task crate or declare your task modules in the binary before
/// delegating to this entry point; Rust discovery sees linked registrations.
/// Python tasks declared in `[tool.genja.tasks]` are imported through the
/// selected Python interpreter when discovery runs.
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     genja::cli::run_main()
/// }
/// ```
///
/// With `genja-tui`, a project-local TUI binary can use the same linked task
/// registrations through the TUI helper:
///
/// ```no_run
/// # #[cfg(feature = "genja-tui")]
/// fn main() -> std::process::ExitCode {
///     genja::cli::tui::run_main()
/// }
/// # #[cfg(not(feature = "genja-tui"))]
/// # fn main() -> std::process::ExitCode { std::process::ExitCode::SUCCESS }
/// ```
#[cfg(feature = "genja-cli")]
pub use genja_cli as cli;
pub use genja_core;
pub use genja_core::GenjaError;
pub use genja_core::inventory::ConnectionShutdownReport;
use genja_core::inventory::{
    Connection, ConnectionHandle, ConnectionKey, ConnectionLease, ConnectionRun, Host, Hosts,
    Inventory, ResolvedConnectionParams,
};
use genja_core::settings::RunnerConfig;
use genja_core::task::{
    HostTaskResult, Task, TaskConnectionResolver, TaskDefinition, TaskFailureKind, TaskInfo,
    TaskProcessorResolver, TaskResults, TaskResultsSummary, TaskRetryPolicy, Tasks,
};
pub use genja_core::task::{ResultOutcome, ResultScope, RunError, RunResults};
pub use genja_core::task::{SubtaskContinuation, TaskRunOptions};
pub use genja_core::task::{TaskListFailureControl, TaskListRunOptions, TaskListTimeoutControl};
use genja_core::{ConfigLoadError, NatString, Settings};
pub use genja_core_derive::genja_task;
pub use genja_plugin_manager;
use genja_plugin_manager::PluginManager;
use genja_plugin_manager::connection_factory::build_connection_factory;
use genja_plugin_manager::plugin_types::{PluginRunner, Plugins};
use log::info;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::runtime::Builder;

// GenjaError is re-exported from genja-core.

mod filter;

/// Runtime composition layer for `Genja`.
///
/// This type owns the runtime inventory, settings, and plugin manager used to
/// execute tasks. It provides methods to load plugins, load inventory, and run
/// operations against the configured environment.
///
/// # Fields
///
/// * `inventory` - Optional runtime inventory. Set by `load_inventory(...)`.
/// * `unavailable_hosts` - Shared timeout cleanup guards for this runtime and its views.
/// * `host_ids` - Cached host identifiers derived from the loaded inventory.
/// * `settings` - Active settings used by the runtime.
/// * `plugins` - Plugin manager responsible for plugin discovery and execution.
/// * `plugins_loaded` - Tracks whether plugins have been loaded.
///
/// # Examples
///
/// Create an instance from a settings file:
///
/// ```
/// # use genja::Genja;
/// # let filename = format!("genja_settings_{}.yml", std::process::id());
/// # let path = std::env::temp_dir().join(filename);
/// # std::fs::write(&path, "").unwrap();
/// let genja = Genja::from_settings_file(path.to_str().unwrap());
/// assert!(genja.is_ok());
/// ```
#[derive(Debug, Clone)]
pub struct Genja {
    inventory: Option<Arc<Inventory>>,
    unavailable_hosts: Arc<StdMutex<HashMap<String, usize>>>,
    host_ids: Arc<Vec<NatString>>,
    settings: Arc<Settings>,
    plugins: Arc<PluginManager>,
    plugins_loaded: bool,
}

pub mod plugins;

/// Own finalization separately from resolver/lease clones, including caller drop.
struct RunFinalizer {
    pool: genja_core::inventory::ManagedConnectionPool,
    run: ConnectionRun,
    timeout: Duration,
}

impl RunFinalizer {
    fn new(inventory: &Inventory, run: ConnectionRun, timeout: Duration) -> Self {
        Self {
            pool: inventory.managed_connections().clone(),
            run,
            timeout,
        }
    }

    async fn finish(
        &self,
        mut task_results: Vec<TaskResults>,
        error: Option<GenjaError>,
    ) -> Result<RunResults, GenjaError> {
        let error = error.map(|error| {
            let (partial, original) = error.into_partial_task_results();
            task_results.extend(partial);
            original
        });
        let mut cleanup = self
            .pool
            .request_run_finalization(&self.run, self.timeout)
            .wait()
            .await;
        for root in &task_results {
            append_initial_cleanup(root, &mut cleanup);
        }
        log_run_cleanup(&cleanup);
        let results = RunResults::new(task_results, cleanup);
        if error.is_some() || !results.cleanup().is_successful() {
            Err(GenjaError::Run(Box::new(RunError::new(results, error))))
        } else {
            Ok(results)
        }
    }
}

/// Log one observed invocation snapshot, without resolved parameters or backend text.
fn log_run_cleanup(report: &genja_core::inventory::RunCleanupReport) {
    use genja_core::inventory::RunCleanupDisposition;
    let summary = report.summary();
    info!(target: "genja::cleanup",
        "finished run cleanup: run_id={} total={} closed={} failed={} unconfirmed={} deferred={} shared={} retained={} elapsed_seconds={:.6}",
        summary.run_id, summary.total, summary.closed, summary.failed,
        summary.unconfirmed, summary.deferred, summary.shared, summary.retained,
        summary.elapsed_seconds);
    for entry in &report.entries {
        let diagnostic = match entry.disposition {
            RunCleanupDisposition::Failed => "backend_close_failed",
            RunCleanupDisposition::Unconfirmed => "local_cleanup_unconfirmed",
            RunCleanupDisposition::Deferred => "active_usage_pending",
            RunCleanupDisposition::Shared => "another_run_owns_connection",
            RunCleanupDisposition::Retained => "cross_run_retention",
            RunCleanupDisposition::Closed => continue,
        };
        let reason = entry.close.as_ref().map(|close| close.reason);
        let state = entry.close.as_ref().map(|close| close.state);
        if matches!(
            entry.disposition,
            RunCleanupDisposition::Shared | RunCleanupDisposition::Retained
        ) {
            log::debug!(target: "genja::cleanup",
                "run cleanup detail: run_id={} host={:?} plugin={:?} generation={:?} disposition={:?} diagnostic={diagnostic}",
                report.run_id, entry.hostname, entry.plugin_name, entry.generation, entry.disposition);
        } else {
            log::warn!(target: "genja::cleanup",
                "run cleanup incomplete: run_id={} host={:?} plugin={:?} generation={:?} disposition={:?} reason={reason:?} state={state:?} diagnostic={diagnostic}",
                report.run_id, entry.hostname, entry.plugin_name, entry.generation, entry.disposition);
        }
    }
}

/// Failed/recovered initial attempts can close before a managed generation exists.
/// Preserve their already-observed evidence without granting another task budget.
fn append_initial_cleanup(
    root: &TaskResults,
    report: &mut genja_core::inventory::RunCleanupReport,
) {
    use genja_core::inventory::{ConnectionCloseState, RunCleanupDisposition, RunCleanupEntry};
    for (_, host) in root.hosts().iter() {
        if let Some(close) = host
            .execution_metadata()
            .connection()
            .and_then(|connection| connection.cleanup.as_ref())
            .and_then(|cleanup| cleanup.close.as_ref())
            .filter(|close| {
                close.generation.is_none() && close.state != ConnectionCloseState::NotRequired
            })
        {
            let disposition = if close.local_termination_confirmed() {
                RunCleanupDisposition::Closed
            } else if close.state == ConnectionCloseState::Failed {
                RunCleanupDisposition::Failed
            } else if close.deferred_active_use {
                RunCleanupDisposition::Deferred
            } else {
                RunCleanupDisposition::Unconfirmed
            };
            report.entries.push(RunCleanupEntry {
                hostname: close.hostname.clone(),
                plugin_name: close.plugin_name.clone(),
                generation: None,
                disposition,
                close: Some(close.clone()),
            });
        }
    }
    for (_, child) in root.sub_tasks().iter() {
        append_initial_cleanup(child, report);
    }
}

impl Drop for RunFinalizer {
    fn drop(&mut self) {
        // Starts no backend work on this thread and never waits for completion.
        self.pool.request_run_finalization(&self.run, self.timeout);
    }
}

#[derive(Debug, Clone)]
struct RuntimeTaskConnectionResolver {
    inventory: Arc<Inventory>,
    unavailable_hosts: Arc<StdMutex<HashMap<String, usize>>>,
    run: ConnectionRun,
}

impl RuntimeTaskConnectionResolver {
    /// Create a resolver backed by the runtime inventory.
    ///
    /// The resolver uses the inventory for both connection parameter resolution and
    /// access to the shared connection manager cache.
    fn new(
        inventory: Arc<Inventory>,
        unavailable_hosts: Arc<StdMutex<HashMap<String, usize>>>,
    ) -> Result<Self, GenjaError> {
        let run = inventory
            .managed_connections()
            .begin_run()
            .map_err(|error| GenjaError::ConnectionSetup(Box::new(error)))?;
        Ok(Self {
            inventory,
            unavailable_hosts,
            run,
        })
    }

    /// Resolve the task's connection key and current inventory parameters.
    ///
    /// Both normal connection opening and post-change connection replacement use this
    /// helper so replacement re-reads the host's resolved connection parameters before
    /// creating the new connection instance.
    fn task_connection_key_and_params(
        &self,
        task: &dyn Task,
        hostname: &str,
    ) -> Result<Option<(ConnectionKey, ResolvedConnectionParams)>, GenjaError> {
        let Some(key) = task.get_connection_key(hostname) else {
            return Ok(None);
        };

        let params = self
            .inventory
            .resolve_connection_params(hostname, &key.plugin_name)
            .ok_or_else(|| {
                GenjaError::Message(format!(
                    "failed to resolve connection params for host '{}' using plugin '{}'",
                    hostname, key.plugin_name
                ))
            })?;

        Ok(Some((key, params)))
    }
}

#[async_trait]
impl TaskConnectionResolver for RuntimeTaskConnectionResolver {
    fn admit_task_execution(
        &self,
        task: &dyn Task,
        hostname: &str,
    ) -> Result<
        Option<genja_core::inventory::ConnectionTaskGuard>,
        genja_core::inventory::ConnectionOpenError,
    > {
        self.inventory
            .managed_connections()
            .admit_task(task.name(), hostname)
            .map(Some)
    }

    fn shutdown_requested(&self) -> bool {
        self.inventory.managed_connections().is_shutting_down()
    }

    async fn wait_for_shutdown(&self) {
        self.inventory
            .managed_connections()
            .wait_for_admission_stop()
            .await;
    }

    async fn resolve_task_connection_lease(
        &self,
        task: &dyn Task,
        hostname: &str,
        options: &genja_core::inventory::ConnectionOpenOptions,
    ) -> Result<Option<ConnectionLease>, genja_core::inventory::ConnectionOpenError> {
        use genja_core::inventory::{ConnectionFailureKind, ConnectionOpenError};
        let Some((key, params)) = self
            .task_connection_key_and_params(task, hostname)
            .map_err(|error| {
                ConnectionOpenError::new(ConnectionFailureKind::Permanent, error.to_string())
            })?
        else {
            return Ok(None);
        };
        let result = self
            .inventory
            .managed_connections()
            .acquire(&key, &params, options, &self.run)
            .await;
        if result
            .as_ref()
            .is_err_and(|error| !error.local_termination_confirmed())
        {
            self.mark_host_unavailable_after_timeout(hostname);
        }
        result
    }

    async fn replace_task_connection_lease(
        &self,
        task: &dyn Task,
        hostname: &str,
        previous: Option<&ConnectionHandle>,
    ) -> Result<Option<ConnectionLease>, GenjaError> {
        if self.host_unavailable_after_timeout(hostname) {
            return Err(GenjaError::Message(
                "connection cleanup is unconfirmed for this host".into(),
            ));
        }
        let Some((key, params)) = self.task_connection_key_and_params(task, hostname)? else {
            return Ok(None);
        };
        let result = self
            .inventory
            .managed_connections()
            .replace(&key, &params, &self.run, previous)
            .await;
        if result
            .as_ref()
            .is_err_and(|error| !error.local_termination_confirmed())
        {
            self.mark_host_unavailable_after_timeout(hostname);
        }
        result.map_err(|error| GenjaError::ConnectionSetup(Box::new(error)))
    }

    fn request_task_connection_close_handle(
        &self,
        _task: &dyn Task,
        _hostname: &str,
        connection: Option<ConnectionHandle>,
    ) -> Option<genja_core::inventory::ConnectionCloseHandle> {
        Some(
            self.inventory
                .managed_connections()
                .request_close(connection?),
        )
    }

    async fn resolve_task_connection(
        &self,
        task: &dyn Task,
        hostname: &str,
        options: &genja_core::inventory::ConnectionOpenOptions,
    ) -> Result<
        Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
        genja_core::inventory::ConnectionOpenError,
    > {
        use genja_core::inventory::{ConnectionFailureKind, ConnectionOpenError};
        let Some((key, params)) = self
            .task_connection_key_and_params(task, hostname)
            .map_err(|error| {
                ConnectionOpenError::new(ConnectionFailureKind::Permanent, error.to_string())
            })?
        else {
            return Ok(None);
        };
        let result = self
            .inventory
            .connections()
            .open_connection_with_options(&key, &params, options)
            .await;
        if result
            .as_ref()
            .is_err_and(|error| !error.local_termination_confirmed())
        {
            self.mark_host_unavailable_after_timeout(hostname);
        }
        result
    }

    /// Replace the task connection through the inventory connection manager.
    ///
    /// This path is used by session verification after a changed task result. It
    /// delegates cache eviction, old-connection close, new instance creation, and
    /// authentication to `ConnectionManager::replace_connection`.
    async fn replace_task_connection(
        &self,
        task: &dyn Task,
        hostname: &str,
    ) -> Result<Option<Arc<tokio::sync::Mutex<dyn Connection>>>, GenjaError> {
        let Some((key, params)) = self.task_connection_key_and_params(task, hostname)? else {
            return Ok(None);
        };

        self.inventory
            .connections()
            .replace_connection(&key, &params)
            .await
            .map_err(GenjaError::Message)
    }

    fn request_task_connection_close(
        &self,
        task: &dyn Task,
        hostname: &str,
        connection: Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
    ) -> Option<genja_core::inventory::ConnectionCloseHandle> {
        let key = task.get_connection_key(hostname)?;
        let connection = connection?;
        let inventory = Arc::clone(&self.inventory);
        let worker = genja_core::inventory::ConnectionCloseOperation::new(
            &key,
            None,
            genja_core::inventory::ConnectionCloseReason::TaskTimeout,
        );
        worker.request();
        let handle = worker.handle();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                inventory
                    .connections()
                    .close_connection_if_current(&key, &connection)
            }));
            match result {
                Ok(Ok(true)) => worker.complete(Ok(())),
                Ok(Err(error)) => worker.complete(Err(error)),
                Ok(Ok(false)) => {
                    worker.unconfirmed("expected connection instance was absent during close")
                }
                Err(_) => worker
                    .unconfirmed("connection close worker panicked; local cleanup is unconfirmed"),
            }
        });
        Some(handle)
    }

    fn host_unavailable_after_timeout(&self, hostname: &str) -> bool {
        self.unavailable_hosts
            .lock()
            .is_ok_and(|hosts| hosts.contains_key(hostname))
    }

    fn mark_host_unavailable_after_timeout(&self, hostname: &str) {
        if let Ok(mut hosts) = self.unavailable_hosts.lock() {
            *hosts.entry(hostname.to_owned()).or_default() += 1;
        }
    }

    fn clear_host_unavailable_after_timeout(&self, hostname: &str) {
        if let Ok(mut hosts) = self.unavailable_hosts.lock() {
            if let Some(count) = hosts.get_mut(hostname) {
                *count -= 1;
                if *count == 0 {
                    hosts.remove(hostname);
                }
            }
        }
    }
}

impl Genja {
    /// Returns a builder that requires an inventory up front.
    ///
    /// # Examples
    ///
    /// ```
    /// # use genja::Genja;
    /// # use genja_core::Settings;
    /// # use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost};
    /// let mut hosts = Hosts::new();
    /// hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
    /// let inventory = Inventory::builder().hosts(hosts).build();
    ///
    /// let genja = Genja::builder(inventory)
    ///     .with_settings(Settings::default())
    ///     .build()?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn builder(inventory: Inventory) -> GenjaBuilder {
        GenjaBuilder::new(inventory)
    }

    pub fn new() -> Self {
        Self {
            inventory: None,
            unavailable_hosts: Arc::new(StdMutex::new(HashMap::new())),
            host_ids: Arc::new(Vec::new()),
            settings: Arc::new(Settings::default()),
            plugins: Arc::new(crate::plugins::built_in_plugin_manager()),
            plugins_loaded: true,
        }
    }

    /// Creates a `Genja` instance from an existing `Inventory`.
    ///
    /// Initializes default settings and the built-in plugin manager, and derives
    /// the host ID cache from the provided inventory.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts};
    ///
    /// let inventory = Inventory::builder()
    ///     .hosts(Hosts::new())
    ///     .build();
    ///
    /// let genja = Genja::from_inventory(inventory);
    /// assert!(genja.inventory().is_ok());
    /// ```
    pub fn from_inventory(inventory: Inventory) -> Self {
        let host_ids = inventory.hosts().keys().cloned().collect();
        Self {
            inventory: Some(Arc::new(inventory)),
            unavailable_hosts: Arc::new(StdMutex::new(HashMap::new())),
            host_ids: Arc::new(host_ids),
            settings: Arc::new(Settings::default()),
            plugins: Arc::new(crate::plugins::built_in_plugin_manager()),
            plugins_loaded: true,
        }
    }

    /// Creates a `Genja` instance from a settings file path.
    ///
    /// Loads settings, initializes plugins, and loads inventory based on the
    /// settings file. This is equivalent to calling [`Settings::from_file`],
    /// then [`Genja::new`], [`set_settings`](Self::set_settings), and the
    /// internal plugin and inventory loading steps.
    ///
    /// For more control over the construction process, use [`Genja::builder`]
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::ConfigLoad)` if the settings file cannot be read
    /// or parsed.
    ///
    /// Returns `Err(GenjaError::PluginLoad)` if plugin discovery or dynamic plugin
    /// loading fails.
    ///
    /// Returns inventory-related errors from loading the configured inventory plugin,
    /// including `GenjaError::InventoryLoad`, `GenjaError::PluginNotFound`, and
    /// `GenjaError::NotInventoryPlugin`.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    ///
    /// let filename = format!("genja_settings_{}.yml", std::process::id());
    /// let path = std::env::temp_dir().join(filename);
    /// std::fs::write(&path, "").unwrap();
    ///
    /// let genja = Genja::from_settings_file(path.to_str().unwrap());
    /// assert!(genja.is_ok());
    /// ```
    pub fn from_settings_file(settings_file_path: &str) -> Result<Self, GenjaError> {
        let settings = Settings::from_file(settings_file_path).map_err(GenjaError::from)?;
        Self::from_validated_settings(settings)
    }

    /// Creates a `Genja` instance from an already constructed settings object.
    ///
    /// Validates the supplied settings, initializes plugins, and loads inventory
    /// using the inventory plugin configured by `settings.inventory()`. This is
    /// the programmatic equivalent of [`Self::from_settings_file`].
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::ConfigLoad)` if settings validation fails.
    ///
    /// Returns `Err(GenjaError::PluginLoad)` if plugin discovery or dynamic plugin
    /// loading fails.
    ///
    /// Returns inventory-related errors from loading the configured inventory plugin,
    /// including `GenjaError::InventoryLoad`, `GenjaError::PluginNotFound`, and
    /// `GenjaError::NotInventoryPlugin`.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::Settings;
    ///
    /// let genja = Genja::from_settings(Settings::default());
    /// assert!(genja.is_ok());
    /// ```
    pub fn from_settings(settings: Settings) -> Result<Self, GenjaError> {
        settings
            .validate()
            .map_err(|err| GenjaError::ConfigLoad(ConfigLoadError::SshConfig(err)))?;
        Self::from_validated_settings(settings)
    }

    /// Creates a `Genja` instance from an already constructed settings object using async inventory loading.
    ///
    /// Validates the supplied settings, initializes plugins, and loads inventory
    /// using the async inventory plugin configured by `settings.inventory()`. This
    /// is the strict async programmatic equivalent of [`Self::from_settings`].
    ///
    /// This constructor does not fall back to synchronous inventory plugins. If
    /// the configured inventory plugin is sync-only, runtime construction fails with
    /// `GenjaError::SyncInventoryPluginRequiresSyncConstruction`.
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::ConfigLoad)` if settings validation fails.
    ///
    /// Returns `Err(GenjaError::PluginLoad)` if plugin discovery or dynamic plugin
    /// loading fails.
    ///
    /// Returns inventory-related errors from loading the configured async inventory
    /// plugin, including `GenjaError::InventoryLoad`, `GenjaError::PluginNotFound`,
    /// `GenjaError::NotInventoryPlugin`, and
    /// `GenjaError::SyncInventoryPluginRequiresSyncConstruction`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use genja::Genja;
    /// use genja_core::settings::InventoryConfig;
    /// use genja_core::Settings;
    ///
    /// # async fn build_runtime() -> Result<(), Box<dyn std::error::Error>> {
    /// let settings = Settings::builder()
    ///     .inventory(
    ///         InventoryConfig::builder()
    ///             .plugin("api_inventory")
    ///             .build(),
    ///     )
    ///     .build();
    ///
    /// let genja = Genja::from_settings_async(settings).await?;
    /// assert!(genja.inventory_loaded());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn from_settings_async(settings: Settings) -> Result<Self, GenjaError> {
        settings
            .validate()
            .map_err(|err| GenjaError::ConfigLoad(ConfigLoadError::SshConfig(err)))?;
        Self::from_validated_settings_async(settings).await
    }

    fn from_validated_settings(settings: Settings) -> Result<Self, GenjaError> {
        let mut genja = Self::new();
        genja.set_settings(settings);
        genja.load_plugins()?;
        genja.load_inventory_from_settings()?;
        genja.configure_connection_retention()?;
        Ok(genja)
    }

    async fn from_validated_settings_async(settings: Settings) -> Result<Self, GenjaError> {
        let mut genja = Self::new();
        genja.set_settings(settings);
        genja.load_plugins()?;
        genja.load_inventory_from_settings_async_strict().await?;
        genja.configure_connection_retention()?;
        Ok(genja)
    }

    /// Creates a `Genja` instance from a settings file path using async inventory loading.
    ///
    /// This follows the same flow as [`Self::from_settings_file`], but requires
    /// the selected inventory plugin to be registered as an async inventory
    /// plugin. If the configured inventory plugin, or default
    /// `FileInventoryPlugin`, is sync-only, runtime construction fails with
    /// `GenjaError::SyncInventoryPluginRequiresSyncConstruction`.
    pub async fn from_settings_file_async(settings_file_path: &str) -> Result<Self, GenjaError> {
        let settings = Settings::from_file(settings_file_path).map_err(GenjaError::from)?;
        let mut genja = Self::new();
        genja.set_settings(settings);
        genja.load_plugins()?;
        genja.load_inventory_from_settings_async_strict().await?;
        genja.configure_connection_retention()?;
        Ok(genja)
    }

    /// Loads inventory using the plugin specified in settings.
    ///
    /// Attempts to load inventory through the configured inventory plugin. Falls
    /// back to `FileInventoryPlugin` if no plugin is specified in settings.
    ///
    /// # Errors
    ///
    /// - `GenjaError::PluginsNotLoaded` - Plugins have not been loaded yet
    /// - `GenjaError::NotInventoryPlugin` - Named plugin exists but is not an inventory plugin
    /// - `GenjaError::PluginNotFound` - No matching plugin found
    /// - `GenjaError::InventoryLoad` - Inventory loading failed
    fn load_inventory_from_settings(&mut self) -> Result<(), GenjaError> {
        self.ensure_plugins_loaded()?;
        let plugin_name = self.settings.inventory().plugin();

        if let Some(plugin) = self.plugins.get_inventory_plugin(plugin_name) {
            let inventory = plugin
                .load(&self.settings, &self.plugins)
                .map_err(GenjaError::from)?;
            self.load_inventory(inventory);
            return Ok(());
        }

        if self
            .plugins
            .get_async_inventory_plugin(plugin_name)
            .is_some()
        {
            return Err(GenjaError::AsyncInventoryPluginRequiresAsyncConstruction(
                plugin_name.to_string(),
            ));
        }

        if self.plugins.get_plugin(plugin_name).is_some() {
            return Err(GenjaError::NotInventoryPlugin(plugin_name.to_string()));
        }

        Err(GenjaError::PluginNotFound(plugin_name.to_string()))
    }

    /// Loads inventory from settings using only async inventory plugins.
    ///
    /// This helper enforces the strict async contract used by
    /// [`Self::from_settings_async`]. It rejects sync-only inventory plugins with
    /// `GenjaError::SyncInventoryPluginRequiresSyncConstruction` instead of
    /// falling back to synchronous loading.
    async fn load_inventory_from_settings_async_strict(&mut self) -> Result<(), GenjaError> {
        self.ensure_plugins_loaded()?;
        let plugin_name = self.settings.inventory().plugin();

        if let Some(plugin) = self.plugins.get_async_inventory_plugin(plugin_name) {
            let inventory = plugin
                .load_async(&self.settings, &self.plugins)
                .await
                .map_err(GenjaError::from)?;
            self.load_inventory(inventory);
            return Ok(());
        }

        if self.plugins.get_inventory_plugin(plugin_name).is_some() {
            return Err(GenjaError::SyncInventoryPluginRequiresSyncConstruction(
                plugin_name.to_string(),
            ));
        }

        if self.plugins.get_plugin(plugin_name).is_some() {
            return Err(GenjaError::NotInventoryPlugin(plugin_name.to_string()));
        }

        Err(GenjaError::PluginNotFound(plugin_name.to_string()))
    }

    /// Loads plugins from the executable-relative plugin directory.
    ///
    /// Built-in plugins are always registered first. Then any dynamic plugin
    /// libraries found in a sibling `plugins` directory next to the current
    /// executable are loaded and registered.
    fn load_plugins(&mut self) -> Result<(), GenjaError> {
        let plugin_dir =
            current_plugin_directory().map_err(|err| GenjaError::PluginLoad(err.to_string()))?;
        let manager = crate::plugins::built_in_plugin_manager()
            .load_plugins_from_directory(&plugin_dir)
            .map_err(|err| GenjaError::PluginLoad(err.to_string()))?;
        self.plugins = Arc::new(manager);
        self.plugins_loaded = true;
        Ok(())
    }

    /// Loads an `Inventory` into the runtime and caches host identifiers.
    ///
    /// This replaces any previously loaded inventory, wires the inventory's
    /// connection factory from the current plugin manager, and updates the internal
    /// host ID cache used by runtime operations.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts};
    ///
    /// let inventory = Inventory::builder()
    ///     .hosts(Hosts::new())
    ///     .build();
    ///
    /// let mut genja = Genja::new();
    /// genja.load_inventory(inventory);
    /// ```
    pub fn load_inventory(&mut self, inventory: Inventory) {
        let factory = build_connection_factory(Arc::clone(&self.plugins));
        inventory.connections().set_connection_factory(factory);
        let host_ids = inventory.hosts().keys().cloned().collect();
        self.inventory = Some(Arc::new(inventory));
        self.unavailable_hosts = Arc::new(StdMutex::new(HashMap::new()));
        self.host_ids = Arc::new(host_ids);
    }

    /// Returns `true` if plugins have been loaded for this instance.
    pub fn plugins_loaded(&self) -> bool {
        self.plugins_loaded
    }

    /// Returns `true` if inventory has been loaded into this instance.
    pub fn inventory_loaded(&self) -> bool {
        self.inventory.is_some()
    }

    /// Returns the current settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Stop new work and observe manager-wide shutdown using `core.shutdown_timeout`.
    ///
    /// Filtered views and clones share this operation. The returned report includes
    /// unfinished work and unsuccessful closure without converting them into an error.
    /// Repeated calls return the first operation's immutable report.
    /// Use [`Self::shutdown_async`] inside a Tokio runtime.
    pub fn shutdown(&self) -> Result<ConnectionShutdownReport, GenjaError> {
        self.shutdown_with_timeout(self.settings.core().shutdown_timeout())
    }

    /// Observe shutdown with a positive total interval overriding the configured default.
    /// The first shutdown request fixes the deadline; later overrides do not extend it.
    /// Returns an error for invalid intervals, missing inventory, or observer setup failure.
    /// Calling this from an active Tokio runtime returns an error; use the async variant.
    pub fn shutdown_with_timeout(
        &self,
        timeout: Duration,
    ) -> Result<ConnectionShutdownReport, GenjaError> {
        ensure_sync_execution_outside_tokio(
            "shutdown_with_timeout()",
            "shutdown_with_timeout_async()",
        )?;
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| {
                GenjaError::Message(format!("failed to build async runtime: {error}"))
            })?;
        let report = runtime.block_on(self.shutdown_with_timeout_async(timeout));
        runtime.shutdown_timeout(Duration::ZERO);
        report
    }

    /// Asynchronously observe manager-wide shutdown using `core.shutdown_timeout`.
    /// Dropping this waiter does not cancel an already-started shutdown operation.
    /// Inspect [`ConnectionShutdownReport::is_successful`] for local completion.
    pub async fn shutdown_async(&self) -> Result<ConnectionShutdownReport, GenjaError> {
        self.shutdown_with_timeout_async(self.settings.core().shutdown_timeout())
            .await
    }

    /// Asynchronously observe shutdown with a positive total interval override.
    ///
    /// The first request stops admission and fixes one deadline for draining admitted
    /// work and observing closure. Pending work remains protected after the interval.
    /// Repeated calls observe the same frozen report, even after late completion.
    /// Invalid intervals and failures to initialize the observer return an error.
    pub async fn shutdown_with_timeout_async(
        &self,
        timeout: Duration,
    ) -> Result<ConnectionShutdownReport, GenjaError> {
        if timeout.is_zero() || std::time::Instant::now().checked_add(timeout).is_none() {
            return Err(GenjaError::Message(
                "shutdown timeout must be positive and representable by the runtime clock".into(),
            ));
        }
        let shutdown = self
            .inventory()?
            .managed_connections()
            .request_shutdown(timeout)
            .map_err(|error| GenjaError::ConnectionSetup(Box::new(error)))?;
        Ok(shutdown.wait().await)
    }

    /// Returns a reference to the loaded inventory, if available.
    ///
    /// # Errors
    ///
    /// Returns `GenjaError::InventoryNotLoaded` if no inventory has been loaded yet.
    pub fn inventory(&self) -> Result<&Inventory, GenjaError> {
        self.inventory
            .as_deref()
            .ok_or(GenjaError::InventoryNotLoaded)
    }

    /// Replaces the current settings with the provided configuration.
    ///
    /// Retention policy is immutable once bound to the shared manager. A later
    /// invocation rejects conflicting retention settings instead of altering it.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = Arc::new(settings);
    }

    /// Bind the inventory's shared manager before execution or configured construction.
    /// Later settings replacements cannot silently alter another view's policy.
    fn configure_connection_retention(&self) -> Result<(), GenjaError> {
        if let Some(inventory) = &self.inventory {
            inventory
                .managed_connections()
                .configure_retention(self.settings.core())
                .map_err(|error| GenjaError::ConnectionSetup(Box::new(error)))?;
        }
        Ok(())
    }

    /// Returns a new `Genja` with the selected runner plugin activated.
    ///
    /// The named plugin must already be loaded in the current plugin manager and
    /// must be registered as a runner plugin. The returned instance preserves the
    /// current runner options and limits, while changing only the selected runner
    /// plugin name.
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::PluginsNotLoaded)` if plugins are not loaded.
    /// Returns `Err(GenjaError::PluginNotFound)` if no plugin with that name exists.
    /// Returns `Err(GenjaError::NotRunnerPlugin)` if the named plugin is not a runner.
    pub fn with_runner(&self, runner: &str) -> Result<Self, GenjaError> {
        self.ensure_plugins_loaded()?;

        let plugin = self
            .plugins
            .get_plugin(runner)
            .ok_or_else(|| GenjaError::PluginNotFound(runner.to_string()))?;

        if !matches!(plugin, Plugins::Runner(_)) {
            return Err(GenjaError::NotRunnerPlugin(runner.to_string()));
        }

        let mut runner_config = RunnerConfig::builder()
            .plugin(runner)
            .options(self.settings.runner().options().clone())
            .task_retry(*self.settings.runner().task_retry())
            .max_task_depth(self.settings.runner().max_task_depth())
            .max_connection_attempts(self.settings.runner().max_connection_attempts());

        if let Some(worker_count) = self.settings.runner().worker_count() {
            runner_config = runner_config.worker_count(worker_count);
        }

        if let Some(timeout) = self.settings.runner().connection_timeout() {
            runner_config = runner_config.connection_timeout(timeout);
        }
        runner_config = runner_config.cleanup_timeout(self.settings.runner().cleanup_timeout());
        if let Some(timeout) = self.settings.runner().task_timeout() {
            runner_config = runner_config.task_timeout(timeout);
        }

        let runner_config = runner_config.build();

        let settings = Settings::builder()
            .core(self.settings.core().clone())
            .inventory(self.settings.inventory().clone())
            .ssh(self.settings.ssh().clone())
            .runner(runner_config)
            .logging(self.settings.logging().clone())
            .build();

        Ok(Self {
            inventory: self.inventory.clone(),
            unavailable_hosts: Arc::clone(&self.unavailable_hosts),
            host_ids: Arc::clone(&self.host_ids),
            settings: Arc::new(settings),
            plugins: Arc::clone(&self.plugins),
            plugins_loaded: self.plugins_loaded,
        })
    }

    /// Returns a reference to the plugin manager.
    pub fn plugin_manager(&self) -> &PluginManager {
        self.plugins.as_ref()
    }

    /// Guarded access for runner plugins.
    /// Runner plugins are not usable until inventory is loaded.
    pub fn get_runner_plugin(&self, name: &str) -> Result<&dyn PluginRunner, GenjaError> {
        self.ensure_plugins_loaded()?;
        self.ensure_inventory_loaded()?;

        let plugin = self
            .plugins
            .get_plugin(name)
            .ok_or_else(|| GenjaError::PluginNotFound(name.to_string()))?;

        match plugin {
            Plugins::Runner(runner) => Ok(runner.as_ref()),
            _ => Err(GenjaError::NotRunnerPlugin(name.to_string())),
        }
    }

    /// Returns the names of all available runner plugins.
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::PluginsNotLoaded)` if plugins are not loaded.
    /// Returns `Err(GenjaError::InventoryNotLoaded)` if inventory is not loaded.
    pub fn runner_plugin_names(&self) -> Result<Vec<String>, GenjaError> {
        self.ensure_plugins_loaded()?;
        self.ensure_inventory_loaded()?;
        Ok(self
            .plugins
            .get_all_plugin_names_and_groups()
            .into_iter()
            .filter_map(|(name, group)| if group == "Runner" { Some(name) } else { None })
            .collect())
    }

    /// Returns the number of currently selected hosts.
    pub fn host_count(&self) -> usize {
        self.host_ids.len()
    }

    /// Returns the currently selected host IDs.
    ///
    /// This list reflects host-property and result-based filters. To get all
    /// hosts in the inventory (with full host data), use `iter_inventory_hosts`.
    ///
    /// # See Also
    ///
    /// * [`host_count`](Self::host_count) - Get the number of selected hosts
    /// * [`filter_hosts`](Self::filter_hosts) - Filter hosts by predicate
    /// * [`filter_by_result`](Self::filter_by_result) - Filter hosts by recorded outcome
    /// * [`iter_selected_hosts`](Self::iter_selected_hosts) - Get full host objects
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost};
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
    /// hosts.add_host("router2", Host::builder().hostname("10.0.0.2").build());
    ///
    /// let inventory = Inventory::builder().hosts(hosts).build();
    /// let genja = Genja::from_inventory(inventory);
    ///
    /// // All hosts
    /// assert_eq!(genja.host_ids().len(), 2);
    ///
    /// // After filtering
    /// let filtered = genja.filter_hosts(|host| host.hostname() == Some("10.0.0.1"))?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn host_ids(&self) -> &[NatString] {
        &self.host_ids
    }

    /// Returns the currently selected hosts, based on `host_ids`.
    ///
    /// This list reflects any prior host-property or result-based filtering.
    pub fn iter_selected_hosts(&self) -> Result<Vec<Host>, GenjaError> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;

        Ok(self
            .host_ids
            .iter()
            .filter_map(|id| inventory.hosts().get(id))
            .collect())
    }

    /// Returns all hosts in the inventory with their IDs.
    ///
    /// This ignores any selection or filtering applied to `host_ids`.
    pub fn iter_inventory_hosts(&self) -> Result<Vec<(NatString, Host)>, GenjaError> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;
        Ok(inventory
            .hosts()
            .iter()
            .map(|(id, host)| (id.clone(), host))
            .collect())
    }

    /// Returns a new `Genja` with hosts filtered by the provided predicate.
    ///
    /// The resulting instance shares the same inventory, settings, and plugins,
    /// but its host list is restricted to those that match `predicate_fn`.
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::InventoryNotLoaded)` if inventory has not been loaded.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost};
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
    /// hosts.add_host("router2", Host::builder().hostname("10.0.0.2").build());
    ///
    /// let inventory = Inventory::builder().hosts(hosts).build();
    /// let genja = Genja::from_inventory(inventory);
    ///
    /// let filtered = genja.filter_hosts(|host| host.hostname() == Some("10.0.0.1"))?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn filter_hosts(&self, predicate_fn: impl Fn(&Host) -> bool) -> Result<Self, GenjaError> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;

        let host_ids = self
            .host_ids
            .iter()
            .filter_map(|id| {
                inventory.hosts().get(id).and_then(|host| {
                    if predicate_fn(&host) {
                        Some(id.clone())
                    } else {
                        None
                    }
                })
            })
            .collect();

        Ok(Self {
            inventory: Some(Arc::clone(inventory)),
            unavailable_hosts: Arc::clone(&self.unavailable_hosts),
            host_ids: Arc::new(host_ids),
            settings: Arc::clone(&self.settings),
            plugins: Arc::clone(&self.plugins),
            plugins_loaded: self.plugins_loaded,
        })
    }

    /// Returns a new selection matching one recorded outcome in a result tree.
    ///
    /// Choose one root from [`RunResults::task_results`] and pass its tree.
    /// This method does not aggregate separate root trees in a run.
    ///
    /// [`ResultScope::RootOnly`] examines the supplied root; recursive scope
    /// matches any result at the root or in its descendants. Passed matching
    /// includes passes with warnings. Missing results do not imply skipped.
    /// A host may match different outcomes at different nodes.
    ///
    /// Matching host IDs are intersected with this selection and the inventory,
    /// preserving inventory order and excluding unknown IDs. No matches produce
    /// an empty selection. Results from another runtime are matched by ID alone.
    /// The new selection shares inventory, connection cache, settings, plugins,
    /// and admission and unavailable-host state. Neither this selection nor the
    /// results are mutated. Chained filters intersect rather than union matches.
    ///
    /// A timeout failure matches `Failed`; a `timeout_cleanup_unconfirmed` skip
    /// matches `Skipped`. Selection does not confirm cleanup, change eligibility,
    /// or mark a host recovered. Later runs retain all execution safety checks.
    ///
    /// # Errors
    ///
    /// Returns [`GenjaError::InventoryNotLoaded`] if inventory is not loaded.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::{Genja, GenjaError, ResultOutcome, ResultScope};
    /// use genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
    /// use genja_core::task::{HostTaskResult, TaskResults};
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host("router1", Host::builder().build());
    /// let runtime = Genja::from_inventory(Inventory::builder().hosts(hosts).build());
    /// let mut results = TaskResults::new("diagnose");
    /// results.insert_host_result("router1", HostTaskResult::skipped_with_reason("maintenance"));
    /// let selected = runtime.filter_by_result(
    ///     &results, ResultOutcome::Skipped, ResultScope::RootOnly,
    /// )?;
    /// assert_eq!(selected.host_ids().len(), 1);
    /// # Ok::<(), GenjaError>(())
    /// ```
    pub fn filter_by_result(
        &self,
        results: &TaskResults,
        outcome: ResultOutcome,
        scope: ResultScope,
    ) -> Result<Self, GenjaError> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;
        let matches = |result: &HostTaskResult| match outcome {
            ResultOutcome::Failed => result.is_failed(),
            ResultOutcome::Passed => result.is_passed(),
            ResultOutcome::Skipped => result.is_skipped(),
        };
        let mut matched = HashSet::new();
        match scope {
            ResultScope::RootOnly => {
                for (id, result) in results.hosts().iter() {
                    if matches(result) {
                        matched.insert(id.to_string());
                    }
                }
            }
            ResultScope::Recursive => {
                collect_matching_hosts_in_tree(results, &mut matched, &matches);
            }
        }
        let host_ids = self
            .host_ids
            .iter()
            .filter(|id| matched.contains(id.as_str()) && inventory.hosts().get(id).is_some())
            .cloned()
            .collect();
        Ok(Self {
            host_ids: Arc::new(host_ids),
            ..self.clone()
        })
    }

    /// Returns a new `Genja` with hosts filtered by key/path existence.
    ///
    /// The key is searched recursively through fixed host fields and arbitrary
    /// nested `data` values. Plain keys match at any object level; dot paths
    /// such as `data.site.role` match from the root or any nested object.
    ///
    /// A key with a `null` value still counts as existing.
    ///
    /// # Parameters
    ///
    /// * `key` - The key or dot-separated path to search for in host data. Can be a simple
    ///   key name (e.g., `"role"`) which matches at any nesting level, or a dot path
    ///   (e.g., `"data.site.role"`) which matches from the root or any nested object.
    ///
    /// # Returns
    ///
    /// Returns `Ok(Self)` containing a new `Genja` instance with the same inventory,
    /// settings, and plugins, but with `host_ids` filtered to only include hosts where
    /// the specified key exists.
    ///
    /// # Errors
    ///
    /// * `GenjaError::InventoryNotLoaded` - No inventory has been loaded
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost, Data};
    /// use serde_json::json;
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host(
    ///     "router1",
    ///     Host::builder()
    ///         .hostname("10.0.0.1")
    ///         .data(Data::new(json!({"site": {"role": "core"}})))
    ///         .build()
    /// );
    /// hosts.add_host(
    ///     "router2",
    ///     Host::builder()
    ///         .hostname("10.0.0.2")
    ///         .data(Data::new(json!({"rack": "r1"})))
    ///         .build()
    /// );
    ///
    /// let inventory = Inventory::builder().hosts(hosts).build();
    /// let genja = Genja::from_inventory(inventory);
    ///
    /// // Filter by nested key
    /// let filtered = genja.filter_by_key("site")?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    ///
    /// // Filter by dot path
    /// let filtered = genja.filter_by_key("data.site.role")?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn filter_by_key(&self, key: &str) -> Result<Self, GenjaError> {
        let key_filter = filter::KeyFilter::new(key);
        self.filter_hosts(|host| key_filter.matches(host))
    }

    /// Returns a new `Genja` with hosts filtered by a key/path and regex-compatible value.
    ///
    /// The key is searched recursively through fixed host fields and arbitrary
    /// nested `data` values. Plain keys match at any object level; dot paths
    /// such as `data.site.role` match from the root or any nested object.
    ///
    /// # Parameters
    ///
    /// * `key` - The key or dot-separated path to search for in host data. Can be a simple
    ///   key name (e.g., `"role"`) which matches at any nesting level, or a dot path
    ///   (e.g., `"data.site.role"`) which matches from the root or any nested object.
    /// * `value_pattern` - A regex-compatible pattern to match against the value found at
    ///   the specified key. The pattern follows standard regex syntax and is case-sensitive
    ///   unless specified otherwise in the pattern itself.
    ///
    /// # Returns
    ///
    /// Returns `Ok(Self)` containing a new `Genja` instance with the same inventory,
    /// settings, and plugins, but with `host_ids` filtered to only include hosts where
    /// the specified key exists and its value matches the provided pattern.
    ///
    /// # Errors
    ///
    /// * `GenjaError::InventoryNotLoaded` - No inventory has been loaded
    /// * `GenjaError::Message` - Invalid regex pattern in `value_pattern`
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::Genja;
    /// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost, Data};
    /// use serde_json::json;
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host(
    ///     "router1",
    ///     Host::builder()
    ///         .hostname("10.0.0.1")
    ///         .data(Data::new(json!({"site": {"role": "core"}})))
    ///         .build()
    /// );
    /// hosts.add_host(
    ///     "router2",
    ///     Host::builder()
    ///         .hostname("10.0.0.2")
    ///         .data(Data::new(json!({"site": {"role": "edge"}})))
    ///         .build()
    /// );
    ///
    /// let inventory = Inventory::builder().hosts(hosts).build();
    /// let genja = Genja::from_inventory(inventory);
    ///
    /// // Filter by nested key with regex
    /// let filtered = genja.filter_by_key_value("role", "^core$")?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    ///
    /// // Filter by dot path
    /// let filtered = genja.filter_by_key_value("data.site.role", "edge")?;
    /// assert_eq!(filtered.host_ids().len(), 1);
    /// assert_eq!(filtered.host_ids()[0].as_str(), "router2");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn filter_by_key_value(&self, key: &str, value_pattern: &str) -> Result<Self, GenjaError> {
        let value_filter = filter::ValueFilter::new(key, value_pattern)?;
        self.filter_hosts(|host| value_filter.matches(host))
    }

    fn ensure_plugins_loaded(&self) -> Result<(), GenjaError> {
        if self.plugins_loaded {
            Ok(())
        } else {
            Err(GenjaError::PluginsNotLoaded)
        }
    }

    fn ensure_inventory_loaded(&self) -> Result<(), GenjaError> {
        if self.inventory.is_some() {
            Ok(())
        } else {
            Err(GenjaError::InventoryNotLoaded)
        }
    }

    /// Executes a task against the currently selected hosts using the configured runner plugin.
    ///
    /// This method runs the provided task on all hosts that match the current selection
    /// (after any filtering via [`filter_hosts`](Self::filter_hosts)). It uses the runner
    /// plugin specified in the active settings and respects the maximum task depth for
    /// nested sub-tasks.
    ///
    /// The execution flow:
    /// 1. Retrieves the currently selected hosts
    /// 2. Wraps the task in a `TaskDefinition`
    /// 3. Attaches the plugin manager as a processor resolver
    /// 4. Builds a runtime connection resolver from the loaded inventory
    /// 5. Obtains the configured runner plugin
    /// 6. Builds a Tokio runtime and executes the task across all selected hosts
    /// 7. Logs a summary of the results
    ///
    /// # Parameters
    ///
    /// * `task` - The task to execute. Must implement the [`Task`] trait and be `'static`.
    ///   The task will be executed once per selected host.
    /// * `max_depth` - Maximum depth for recursive sub-task execution. A value of `0`
    ///   means only the top-level task will run. Higher values allow nested sub-tasks
    ///   to execute up to the specified depth.
    ///
    /// # Returns
    ///
    /// Returns `Ok(RunResults)` with one root in `task_results()` and one invocation
    /// cleanup report in `cleanup()`. The root contains:
    /// - Individual host results (passed, failed, or skipped)
    /// - Timing information (start time, end time, duration)
    /// - Sub-task results (if `max_depth > 0`)
    /// - Aggregated summary statistics
    ///
    /// # Errors
    ///
    /// * `GenjaError::InventoryNotLoaded` - No inventory has been loaded
    /// * `GenjaError::PluginsNotLoaded` - Plugins have not been loaded
    /// * `GenjaError::PluginNotFound` - The configured runner plugin does not exist
    /// * `GenjaError::NotRunnerPlugin` - The configured plugin is not a runner plugin
    /// * `GenjaError::Message` - The internal async runtime could not be created
    /// * `GenjaError::Run` - Execution or required cleanup failed; inspect its
    ///   collected results, cleanup report, and original execution error.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::{Genja, genja_task};
    /// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost};
    /// use genja_core::task::{
    ///     HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess,
    /// };
    ///
    /// struct MyTask;
    ///
    /// #[genja_task(name = "my-task")]
    /// impl MyTask {
    ///     async fn start_async(
    ///         &self,
    ///         _host: &Host,
    ///         _context: &TaskRuntimeContext,
    ///     ) -> Result<HostTaskResult, TaskError> {
    ///         Ok(HostTaskResult::passed(TaskSuccess::new()))
    ///     }
    /// }
    ///
    /// let mut hosts = Hosts::new();
    /// hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
    /// let inventory = Inventory::builder().hosts(hosts).build();
    /// let genja = Genja::from_inventory(inventory);
    ///
    /// let results = genja.run_task(MyTask, 0)?;
    /// assert_eq!(results.task_results()[0].passed_hosts().len(), 1);
    /// assert!(results.cleanup().is_successful());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn run_task<T: Task + 'static>(
        &self,
        task: T,
        max_depth: usize,
    ) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio("run_task()", "run_task_async()")?;
        self.run_task_with_options(task, TaskRunOptions::new(max_depth))
    }

    /// Executes a task using explicit runtime options.
    ///
    /// Use this when the invocation needs controls beyond the required maximum
    /// depth argument accepted by [`Self::run_task`], such as dry-run mode.
    pub fn run_task_with_options<T: Task + 'static>(
        &self,
        task: T,
        run_options: TaskRunOptions,
    ) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio(
            "run_task_with_options()",
            "run_task_with_options_async()",
        )?;
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| GenjaError::Message(format!("failed to build async runtime: {err}")))?;
        let result = runtime.block_on(self.run_task_with_options_async(task, run_options));
        runtime.shutdown_timeout(Duration::ZERO);
        result
    }

    /// Executes a task against the currently selected hosts using the configured runner plugin.
    ///
    /// This is the async counterpart to [`Self::run_task`]. Use it when Genja is called
    /// from an existing Tokio runtime or when task execution should compose with other
    /// async application work.
    pub async fn run_task_async<T: Task + 'static>(
        &self,
        task: T,
        max_depth: usize,
    ) -> Result<RunResults, GenjaError> {
        self.run_task_with_options_async(task, TaskRunOptions::new(max_depth))
            .await
    }

    /// Executes a task asynchronously using explicit runtime options.
    ///
    /// Use this when the invocation needs controls beyond the required maximum
    /// depth argument accepted by [`Self::run_task_async`], such as dry-run mode.
    pub async fn run_task_with_options_async<T: Task + 'static>(
        &self,
        task: T,
        run_options: TaskRunOptions,
    ) -> Result<RunResults, GenjaError> {
        self.run_task_definition_async(TaskDefinition::new(task), run_options)
            .await
    }

    /// Runs a single task tree with a custom Rust retry policy.
    ///
    /// The policy supplies the algorithm to the root and its subtasks, except
    /// where a subtask explicitly selects a built-in policy. Each task still
    /// controls whether retries are allowed and how many attempts are permitted.
    pub fn run_task_with_retry_policy<T, P>(
        &self,
        task: T,
        max_depth: usize,
        policy: P,
    ) -> Result<RunResults, GenjaError>
    where
        T: Task + 'static,
        P: TaskRetryPolicy + 'static,
    {
        ensure_sync_execution_outside_tokio(
            "run_task_with_retry_policy()",
            "run_task_with_retry_policy_async()",
        )?;
        self.run_task_with_retry_policy_and_options(task, TaskRunOptions::new(max_depth), policy)
    }

    /// Runs a single task tree with a custom retry policy and runtime options.
    ///
    /// Use `run_options` for controls such as dry-run mode. The policy supplies
    /// the retry algorithm while each task keeps its own retry authorization,
    /// attempt limit, and base delay.
    pub fn run_task_with_retry_policy_and_options<T, P>(
        &self,
        task: T,
        run_options: TaskRunOptions,
        policy: P,
    ) -> Result<RunResults, GenjaError>
    where
        T: Task + 'static,
        P: TaskRetryPolicy + 'static,
    {
        ensure_sync_execution_outside_tokio(
            "run_task_with_retry_policy_and_options()",
            "run_task_with_retry_policy_and_options_async()",
        )?;
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| GenjaError::Message(format!("failed to build async runtime: {err}")))?;
        let result = runtime.block_on(self.run_task_with_retry_policy_and_options_async(
            task,
            run_options,
            policy,
        ));
        runtime.shutdown_timeout(Duration::ZERO);
        result
    }

    /// Asynchronously runs a single task tree with a custom Rust retry policy.
    ///
    /// The policy supplies the algorithm to the root and its subtasks, except
    /// where a subtask explicitly selects a built-in policy.
    pub async fn run_task_with_retry_policy_async<T, P>(
        &self,
        task: T,
        max_depth: usize,
        policy: P,
    ) -> Result<RunResults, GenjaError>
    where
        T: Task + 'static,
        P: TaskRetryPolicy + 'static,
    {
        self.run_task_with_retry_policy_and_options_async(
            task,
            TaskRunOptions::new(max_depth),
            policy,
        )
        .await
    }

    /// Asynchronously runs a single task tree with a custom retry policy and
    /// runtime options, including dry-run mode.
    pub async fn run_task_with_retry_policy_and_options_async<T, P>(
        &self,
        task: T,
        run_options: TaskRunOptions,
        policy: P,
    ) -> Result<RunResults, GenjaError>
    where
        T: Task + 'static,
        P: TaskRetryPolicy + 'static,
    {
        self.run_task_definition_async(
            TaskDefinition::new(task).with_retry_policy(policy),
            run_options,
        )
        .await
    }

    async fn run_task_definition_async(
        &self,
        task_definition: TaskDefinition,
        run_options: TaskRunOptions,
    ) -> Result<RunResults, GenjaError> {
        self.configure_connection_retention()?;
        let max_depth = run_options.max_depth();
        let hosts = self.selected_hosts()?;
        let host_count = hosts.len();
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;
        let processor_resolver: Arc<dyn TaskProcessorResolver> = self.plugins.clone();
        let resolver = RuntimeTaskConnectionResolver::new(
            Arc::clone(inventory),
            Arc::clone(&self.unavailable_hosts),
        )?;
        let finalizer = RunFinalizer::new(
            inventory,
            resolver.run.clone(),
            self.settings.runner().cleanup_timeout(),
        );
        let connection_resolver: Arc<dyn TaskConnectionResolver> = Arc::new(resolver);
        let task_definition = task_definition.with_processor_resolver(processor_resolver);
        let runner_name = self.settings.runner().plugin();
        info!(
            "executing task '{}' with runner='{}' selected_hosts={} max_depth={}",
            task_definition.name(),
            runner_name,
            host_count,
            max_depth
        );
        info!(
            "starting task '{}' for {} host(s)",
            task_definition.name(),
            host_count
        );
        let runner = self.get_runner_plugin(runner_name)?;
        if task_definition.uses_custom_retry_policy() && !runner.supports_custom_task_retry_policy()
        {
            return Err(GenjaError::Message(format!(
                "runner '{runner_name}' does not support custom task retry policies"
            )));
        }
        let results = runner
            .run_task(
                &task_definition,
                &hosts,
                Some(connection_resolver),
                self.settings.runner(),
                run_options,
            )
            .await;
        match results {
            Ok(result) => {
                log_task_summary(&result.task_summary(), host_count, 0);
                finalizer.finish(vec![result], None).await
            }
            Err(error) => finalizer.finish(Vec::new(), Some(error)).await,
        }
    }

    /// Executes an ordered list of root task trees using the configured runner plugin.
    ///
    /// Each root task may have nested sub-tasks. `RunResults::task_results()`
    /// preserves root order and may be empty. `RunResults::cleanup()` contains
    /// one invocation report. Execution or cleanup errors preserve these through
    /// `GenjaError::Run`; individual failed host outcomes stay in the task trees.
    pub fn run_tasks(&self, tasks: Tasks, max_depth: usize) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio("run_tasks()", "run_tasks_async()")?;
        self.run_tasks_with_options(tasks, TaskRunOptions::new(max_depth))
    }

    /// Executes an ordered list of root task trees using explicit runtime options.
    ///
    /// Use this when the invocation needs controls beyond the required maximum
    /// depth argument accepted by [`Self::run_tasks`], such as dry-run mode.
    pub fn run_tasks_with_options(
        &self,
        tasks: Tasks,
        run_options: impl Into<TaskListRunOptions>,
    ) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio(
            "run_tasks_with_options()",
            "run_tasks_with_options_async()",
        )?;
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| GenjaError::Message(format!("failed to build async runtime: {err}")))?;
        let result = runtime.block_on(self.run_tasks_with_options_async(tasks, run_options));
        runtime.shutdown_timeout(Duration::ZERO);
        result
    }

    /// Executes an ordered list of root task trees using the configured runner plugin.
    ///
    /// This is the async counterpart to [`Self::run_tasks`]. Use it when Genja is called
    /// from an existing Tokio runtime or when task execution should compose with other
    /// async application work.
    pub async fn run_tasks_async(
        &self,
        tasks: Tasks,
        max_depth: usize,
    ) -> Result<RunResults, GenjaError> {
        self.run_tasks_with_options_async(tasks, TaskRunOptions::new(max_depth))
            .await
    }

    /// Runs a task list with a custom fallback retry policy.
    ///
    /// Each root may have its own policy through
    /// [`Tasks::add_task_with_retry_policy`]. An explicit built-in selection on
    /// a root or subtask also takes precedence over this fallback. Retry
    /// authorization and attempt counts remain independent for each task.
    pub fn run_tasks_with_retry_policy<P: TaskRetryPolicy + 'static>(
        &self,
        tasks: Tasks,
        max_depth: usize,
        policy: P,
    ) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio(
            "run_tasks_with_retry_policy()",
            "run_tasks_with_retry_policy_async()",
        )?;
        self.run_tasks_with_retry_policy_and_options(tasks, TaskRunOptions::new(max_depth), policy)
    }

    /// Runs a task list with a custom fallback retry policy and runtime options.
    ///
    /// Use `run_options` for controls such as dry-run mode. A policy attached
    /// to a root or an explicit built-in selection takes precedence over this
    /// fallback.
    pub fn run_tasks_with_retry_policy_and_options<P: TaskRetryPolicy + 'static>(
        &self,
        tasks: Tasks,
        run_options: impl Into<TaskListRunOptions>,
        policy: P,
    ) -> Result<RunResults, GenjaError> {
        ensure_sync_execution_outside_tokio(
            "run_tasks_with_retry_policy_and_options()",
            "run_tasks_with_retry_policy_and_options_async()",
        )?;
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| GenjaError::Message(format!("failed to build async runtime: {err}")))?;
        let result = runtime.block_on(self.run_tasks_with_retry_policy_and_options_async(
            tasks,
            run_options,
            policy,
        ));
        runtime.shutdown_timeout(Duration::ZERO);
        result
    }

    /// Asynchronously runs a task list with a custom fallback retry policy.
    ///
    /// A policy attached directly to a root or an explicit built-in selection
    /// takes precedence. Subtasks inherit the root's resolved algorithm unless
    /// they select a built-in policy themselves.
    pub async fn run_tasks_with_retry_policy_async<P: TaskRetryPolicy + 'static>(
        &self,
        tasks: Tasks,
        max_depth: usize,
        policy: P,
    ) -> Result<RunResults, GenjaError> {
        self.run_tasks_with_retry_policy_and_options_async(
            tasks,
            TaskRunOptions::new(max_depth),
            policy,
        )
        .await
    }

    /// Asynchronously runs a task list with a custom fallback retry policy
    /// and runtime options, including dry-run mode.
    pub async fn run_tasks_with_retry_policy_and_options_async<P: TaskRetryPolicy + 'static>(
        &self,
        mut tasks: Tasks,
        run_options: impl Into<TaskListRunOptions>,
        policy: P,
    ) -> Result<RunResults, GenjaError> {
        let shared_policy: Arc<dyn TaskRetryPolicy> = Arc::new(policy);
        for task in tasks.iter_mut() {
            *task = task
                .clone()
                .with_retry_policy_fallback(Arc::clone(&shared_policy));
        }
        self.run_tasks_with_options_async(tasks, run_options).await
    }

    /// Executes an ordered list of root task trees asynchronously using explicit runtime options.
    ///
    /// Use this when the invocation needs controls beyond the required maximum
    /// depth argument accepted by [`Self::run_tasks_async`], such as dry-run mode.
    pub async fn run_tasks_with_options_async(
        &self,
        mut tasks: Tasks,
        list_options: impl Into<TaskListRunOptions>,
    ) -> Result<RunResults, GenjaError> {
        self.configure_connection_retention()?;
        let list_options = list_options.into();
        let run_options = list_options.task_options();
        let max_depth = run_options.max_depth();
        let hosts = self.selected_hosts()?;
        let host_count = hosts.len();
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;
        let processor_resolver: Arc<dyn TaskProcessorResolver> = self.plugins.clone();
        let runtime_connection_resolver = RuntimeTaskConnectionResolver::new(
            Arc::clone(inventory),
            Arc::clone(&self.unavailable_hosts),
        )?;
        let finalizer = RunFinalizer::new(
            inventory,
            runtime_connection_resolver.run.clone(),
            self.settings.runner().cleanup_timeout(),
        );
        let connection_resolver: Arc<dyn TaskConnectionResolver> =
            Arc::new(runtime_connection_resolver.clone());
        for task_definition in tasks.iter_mut() {
            *task_definition = task_definition
                .clone()
                .with_processor_resolver(processor_resolver.clone());
        }

        let runner_name = self.settings.runner().plugin();
        let task_names = tasks
            .iter()
            .map(|task| task.name())
            .collect::<Vec<_>>()
            .join(", ");
        info!(
            "executing {} task(s) with runner='{}' selected_hosts={} max_depth={} tasks=[{}]",
            tasks.len(),
            runner_name,
            host_count,
            max_depth,
            task_names
        );
        let runner = self.get_runner_plugin(runner_name)?;
        if tasks.iter().any(TaskDefinition::uses_custom_retry_policy)
            && !runner.supports_custom_task_retry_policy()
        {
            return Err(GenjaError::Message(format!(
                "runner '{runner_name}' does not support custom task retry policies"
            )));
        }
        let mut results = Vec::with_capacity(tasks.len());
        let execution = async {
            match (
                list_options.failure_control(),
                list_options.timeout_control(),
            ) {
                (TaskListFailureControl::Continue, TaskListTimeoutControl::Continue) => runner
                    .run_tasks(
                        &tasks,
                        &hosts,
                        Some(connection_resolver),
                        self.settings.runner(),
                        run_options,
                    )
                    .await
                    .map(|roots| results.extend(roots))?,
                _ => {
                    let mut failed_hosts = HashSet::new();
                    let mut timed_out_hosts = HashSet::new();
                    for task in tasks.iter() {
                        let mut available = Hosts::new();
                        let mut skipped = Vec::new();
                        for (host_id, host) in hosts.iter() {
                            let hostname = host_id.as_str();
                            let skip_reason = if runtime_connection_resolver
                                .host_unavailable_after_timeout(hostname)
                            {
                                Some("timeout_cleanup_unconfirmed")
                            } else if !task.is_recovery_root() && timed_out_hosts.contains(hostname)
                            {
                                Some("a previous task's deadline expired on this host")
                            } else if !task.is_recovery_root() && failed_hosts.contains(hostname) {
                                Some("previous_task_tree_failed")
                            } else {
                                None
                            };
                            if let Some(reason) = skip_reason {
                                skipped.push((hostname, reason));
                            } else {
                                available.add_host(hostname, host.clone());
                            }
                        }
                        let mut task_results = runner
                            .run_task(
                                task,
                                &available,
                                Some(Arc::clone(&connection_resolver)),
                                self.settings.runner(),
                                run_options,
                            )
                            .await?;
                        if list_options.timeout_control()
                            == TaskListTimeoutControl::SkipRemainingForHost
                        {
                            collect_deadline_expired_hosts(&task_results, &mut timed_out_hosts);
                        }
                        if list_options.failure_control()
                            == TaskListFailureControl::SkipRemainingForHost
                        {
                            collect_matching_hosts_in_tree(
                                &task_results,
                                &mut failed_hosts,
                                &HostTaskResult::is_failed,
                            );
                        }
                        if task.is_recovery_root() {
                            for (host_id, _) in available.iter() {
                                if task_tree_passed_on_host(&task_results, host_id.as_str()) {
                                    failed_hosts.remove(host_id.as_str());
                                    timed_out_hosts.remove(host_id.as_str());
                                }
                            }
                        }
                        for (hostname, reason) in skipped {
                            task_results.insert_host_result(
                                hostname,
                                HostTaskResult::skipped_with_reason(reason),
                            );
                        }
                        results.push(task_results);
                    }
                }
            }
            Ok::<(), GenjaError>(())
        }
        .await;
        for result in &results {
            let summary = result.task_summary();
            log_task_summary(&summary, host_count, 0);
        }
        finalizer.finish(results, execution.err()).await
    }
}

fn collect_deadline_expired_hosts(results: &TaskResults, blocked: &mut HashSet<String>) {
    collect_matching_hosts_in_tree(results, blocked, &|host_result| {
        host_result.failure().is_some_and(|failure| {
            matches!(failure.kind(), TaskFailureKind::Timeout)
                && failure
                    .details()
                    .and_then(|details| details.get("deadline_expired"))
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
        })
    });
}

/// Collect hosts whose finalized root or descendant result matches a policy.
fn collect_matching_hosts_in_tree(
    results: &TaskResults,
    matched: &mut HashSet<String>,
    matches: &impl Fn(&HostTaskResult) -> bool,
) {
    for (host_id, host_result) in results.hosts().iter() {
        if matches(host_result) {
            matched.insert(host_id.as_str().to_string());
        }
    }
    for (_, subtask) in results.sub_tasks().iter() {
        collect_matching_hosts_in_tree(subtask, matched, matches);
    }
}

/// Return whether a host passed at every node of a completed root task tree.
fn task_tree_passed_on_host(results: &TaskResults, hostname: &str) -> bool {
    results
        .host_result(hostname)
        .is_some_and(HostTaskResult::is_passed)
        && results
            .sub_tasks()
            .iter()
            .all(|(_, child)| task_tree_passed_on_host(child, hostname))
}

fn current_plugin_directory() -> Result<PathBuf, std::io::Error> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| std::io::Error::other("executable has no parent directory"))?;
    Ok(directory.join("plugins"))
}

fn ensure_sync_execution_outside_tokio(sync_api: &str, async_api: &str) -> Result<(), GenjaError> {
    if tokio::runtime::Handle::try_current().is_ok() {
        let message = format!(
            "{sync_api} cannot be called from an active Tokio runtime; use {async_api} instead"
        );
        log::error!("{message}");
        return Err(GenjaError::Message(message));
    }

    Ok(())
}

fn log_task_summary(summary: &TaskResultsSummary, host_count: usize, depth: usize) {
    let hosts = summary.hosts();
    let prefix = if depth == 0 {
        String::new()
    } else {
        format!("{}↳ ", "  ".repeat(depth - 1))
    };
    let duration_ms = summary.duration_ms().unwrap_or(0);
    let duration = summary
        .duration_display()
        .unwrap_or_else(|| "unknown".to_string());

    info!(
        "{}finished task '{}' for {} host(s): passed={}, failed={}, skipped={} duration_ms={} duration={}",
        prefix,
        summary.task_name(),
        host_count,
        hosts.passed(),
        hosts.failed(),
        hosts.skipped(),
        duration_ms,
        duration
    );

    for (_, sub_summary) in summary.sub_tasks().iter() {
        log_task_summary(sub_summary, hosts.total(), depth + 1);
    }
}

impl Genja {
    fn selected_hosts(&self) -> Result<Hosts, GenjaError> {
        let inventory = self
            .inventory
            .as_ref()
            .ok_or(GenjaError::InventoryNotLoaded)?;
        let mut hosts = Hosts::new();

        for host_id in self.host_ids.iter() {
            let host = inventory
                .hosts()
                .get(host_id)
                .ok_or_else(|| GenjaError::Message(format!("host '{host_id}' not found")))?;
            hosts.add_host(host_id.as_str(), host.clone());
        }

        Ok(hosts)
    }
}

impl Default for Genja {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Genja, GenjaError, RuntimeTaskConnectionResolver, SubtaskContinuation,
        TaskListFailureControl, TaskListRunOptions, TaskListTimeoutControl, TaskRunOptions,
        collect_matching_hosts_in_tree, genja_task,
    };
    use crate::{ResultOutcome, ResultScope};
    use async_trait::async_trait;
    use genja_core::Settings;
    use genja_core::inventory::{
        BaseBuilderHost, Connection, ConnectionKey, Data, Host, Hosts, Inventory,
        ResolvedConnectionParams,
    };
    use genja_core::settings::{InventoryConfig, OptionsConfig, RunnerConfig, SSHConfig};
    use genja_core::task::{
        BlockingTaskRuntimeContext, HostTaskResult, Task, TaskConnectionResolver, TaskDefinition,
        TaskError, TaskExecutionMode, TaskFailure, TaskFailureKind, TaskInfo, TaskProcessor,
        TaskProcessorContext, TaskResults, TaskRuntimeContext, TaskSuccess, Tasks,
    };
    use genja_core::task::{
        TaskRetryConfig, TaskRetryContext, TaskRetryDecision, TaskRetryPolicy, TaskRetryPolicyKind,
    };
    use genja_plugin_manager::PluginManager;
    use genja_plugin_manager::plugin_types::{
        AsyncPluginInventory, Plugin, PluginConnection, PluginProcessor, PluginRunner, Plugins,
    };
    use serde_json::{Value, json};
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TestTask {
        name: String,
    }

    struct RunnerWithoutCustomRetry;

    impl Plugin for RunnerWithoutCustomRetry {
        fn name(&self) -> String {
            "no-custom-retry".to_string()
        }
    }

    #[async_trait]
    impl PluginRunner for RunnerWithoutCustomRetry {
        async fn run_task(
            &self,
            _task: &TaskDefinition,
            _hosts: &Hosts,
            _connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
            _runner_config: &RunnerConfig,
            _run_options: TaskRunOptions,
        ) -> Result<genja_core::task::TaskResults, GenjaError> {
            panic!("unsupported runner must be rejected before execution")
        }
    }

    struct FinalOutcomeFailureProcessor;

    impl Plugin for FinalOutcomeFailureProcessor {
        fn name(&self) -> String {
            "final-outcome-failure".to_string()
        }
    }

    impl PluginProcessor for FinalOutcomeFailureProcessor {
        fn processor(&self) -> Arc<dyn TaskProcessor> {
            Arc::new(Self)
        }
    }

    impl TaskProcessor for FinalOutcomeFailureProcessor {
        fn on_task_finish(
            &self,
            _context: &TaskProcessorContext,
            results: &mut TaskResults,
        ) -> Result<(), GenjaError> {
            results.insert_host_result(
                "router1",
                HostTaskResult::failed(TaskFailure::new(std::io::Error::other(
                    "processor rejected final result",
                ))),
            );
            Ok(())
        }
    }

    struct BatchTrackingRunner {
        task_calls: Arc<AtomicUsize>,
        batch_calls: Arc<AtomicUsize>,
    }

    impl Plugin for BatchTrackingRunner {
        fn name(&self) -> String {
            "batch-tracking".to_string()
        }
    }

    #[async_trait]
    impl PluginRunner for BatchTrackingRunner {
        async fn run_task(
            &self,
            task: &TaskDefinition,
            hosts: &Hosts,
            _connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
            _runner_config: &RunnerConfig,
            _run_options: TaskRunOptions,
        ) -> Result<TaskResults, GenjaError> {
            self.task_calls.fetch_add(1, Ordering::SeqCst);
            let mut results = TaskResults::new(task.name());
            for (host_id, _) in hosts.iter() {
                let result = if task.name() == "first" && host_id.as_str() == "router1" {
                    HostTaskResult::failed(TaskFailure::new(std::io::Error::other(
                        "first root failed",
                    )))
                } else {
                    HostTaskResult::passed(TaskSuccess::new())
                };
                results.insert_host_result(host_id.as_str(), result);
            }
            Ok(results)
        }

        async fn run_tasks(
            &self,
            tasks: &Tasks,
            hosts: &Hosts,
            connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
            runner_config: &RunnerConfig,
            run_options: TaskRunOptions,
        ) -> Result<Vec<TaskResults>, GenjaError> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            let mut results = Vec::with_capacity(tasks.len());
            for task in tasks.iter() {
                results.push(
                    self.run_task(
                        task,
                        hosts,
                        connection_resolver.clone(),
                        runner_config,
                        run_options,
                    )
                    .await?,
                );
            }
            Ok(results)
        }
    }

    #[derive(Debug)]
    struct TestAsyncInventoryPlugin;

    impl Plugin for TestAsyncInventoryPlugin {
        fn name(&self) -> String {
            "async_inventory".to_string()
        }
    }

    #[async_trait]
    impl AsyncPluginInventory for TestAsyncInventoryPlugin {
        async fn load_async(
            &self,
            _settings: &Settings,
            _plugins: &genja_plugin_manager::PluginManager,
        ) -> Result<Inventory, genja_core::InventoryLoadError> {
            let mut hosts = Hosts::new();
            hosts.add_host(
                "router1",
                Host::builder().hostname("10.0.0.1").platform("ios").build(),
            );
            Ok(Inventory::builder().hosts(hosts).build())
        }
    }

    impl TaskInfo for TestTask {
        fn name(&self) -> &str {
            &self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for TestTask {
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

    struct TimedChild;

    #[genja_task(name = "timed-child", task_timeout = 0.5)]
    impl TimedChild {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }
    }

    struct TimedParent;

    #[genja_task(name = "timed-parent", task_timeout = 5)]
    impl TimedParent {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            vec![Arc::new(TimedChild)]
        }
    }

    struct FailedTask;

    impl TaskInfo for FailedTask {
        fn name(&self) -> &str {
            "failed-task"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for FailedTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::failed(genja_core::task::TaskFailure::new(
                std::io::Error::other("boom"),
            )))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    struct FailRouterOneTask;

    impl TaskInfo for FailRouterOneTask {
        fn name(&self) -> &str {
            "fail-router-one"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for FailRouterOneTask {
        async fn start_async(
            &self,
            host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            if host.hostname() == Some("10.0.0.1") {
                Ok(HostTaskResult::failed(TaskFailure::new(
                    std::io::Error::other("router one failed"),
                )))
            } else {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            }
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    struct SkippedTask;

    struct FlakyRetryTask {
        attempts: Arc<AtomicUsize>,
        succeed_on_attempt: usize,
    }

    struct RetryTreeTask {
        name: &'static str,
        retry_config: Option<TaskRetryConfig>,
        sub_tasks: Vec<Arc<dyn Task>>,
        attempts: Arc<Mutex<HashMap<(&'static str, String), usize>>>,
    }

    struct TestCustomRetryPolicy {
        retry: bool,
        calls: Arc<AtomicUsize>,
    }

    impl TaskRetryPolicy for TestCustomRetryPolicy {
        fn decide(&self, context: &TaskRetryContext<'_>) -> TaskRetryDecision {
            assert!(context.completed_attempts() >= 1);
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.retry {
                TaskRetryDecision::RetryAfter(Duration::ZERO)
            } else {
                TaskRetryDecision::Stop
            }
        }
    }

    impl TaskInfo for RetryTreeTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }

        fn retry_config(&self) -> Option<&TaskRetryConfig> {
            self.retry_config.as_ref()
        }
    }

    #[async_trait]
    impl Task for RetryTreeTask {
        async fn start_async(
            &self,
            host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let hostname = host.hostname().expect("test host should have a hostname");
            let mut attempts = self
                .attempts
                .lock()
                .expect("attempt lock should not be poisoned");
            let count = attempts
                .entry((self.name, hostname.to_string()))
                .and_modify(|count| *count += 1)
                .or_insert(1);
            assert_eq!(*count, context.current_attempt());
            let succeed_on = match (self.name, hostname) {
                ("root-a", "10.0.0.1") => 3,
                ("root-a", "10.0.0.2") => 2,
                ("child", _) => 2,
                ("root-b", _) => 2,
                _ => unreachable!("unexpected task or host"),
            };
            if *count < succeed_on {
                Ok(HostTaskResult::failed(
                    TaskFailure::new(std::io::Error::other("temporary failure"))
                        .with_retryable(true),
                ))
            } else {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            }
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            self.sub_tasks.clone()
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for SkippedTask {
        fn name(&self) -> &str {
            "skipped-task"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for SkippedTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::skipped_with_reason("filtered"))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for FlakyRetryTask {
        fn name(&self) -> &str {
            "flaky-retry-task"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for FlakyRetryTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt < self.succeed_on_attempt {
                return Ok(HostTaskResult::failed(
                    TaskFailure::new(std::io::Error::other("temporary failure"))
                        .with_retryable(true),
                ));
            }

            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary("recovered after retry"),
            ))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    struct ChildTask;

    impl TaskInfo for ChildTask {
        fn name(&self) -> &str {
            "child-task"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for ChildTask {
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

    struct ParentTask;

    struct RecordingTask {
        name: &'static str,
        sub_tasks: Vec<Arc<dyn Task>>,
        order: Arc<Mutex<Vec<&'static str>>>,
    }

    #[derive(Debug)]
    struct TestConnectionPlugin;

    #[derive(Debug)]
    struct TestRuntimeConnection {
        key: ConnectionKey,
        alive: bool,
    }

    #[derive(Debug)]
    struct SessionVerificationConnectionPlugin {
        key: Option<ConnectionKey>,
        open_counts: Arc<Mutex<HashMap<String, usize>>>,
        close_count: Arc<AtomicUsize>,
        fail_replacement_for_host: Option<&'static str>,
        alive: bool,
    }

    struct ConnectionAwareTask {
        saw_connection: Arc<AtomicBool>,
    }

    struct RuntimeSessionVerificationTask {
        start_calls: Arc<AtomicUsize>,
    }

    struct UnsupportedDryRunTask {
        start_calls: Arc<AtomicUsize>,
    }

    struct AsyncDryRunRuntimeTask {
        start_calls: Arc<AtomicUsize>,
        dry_run_calls: Arc<AtomicUsize>,
        saw_dry_run_context: Arc<AtomicBool>,
    }

    struct BlockingDryRunRuntimeTask {
        start_calls: Arc<AtomicUsize>,
        dry_run_calls: Arc<AtomicUsize>,
        saw_dry_run_context: Arc<AtomicBool>,
    }

    struct DryRunConnectionAwareTask {
        start_calls: Arc<AtomicUsize>,
        saw_connection: Arc<AtomicBool>,
        saw_dry_run_context: Arc<AtomicBool>,
    }

    struct FlakyDryRunTask {
        attempts: Arc<AtomicUsize>,
    }

    struct BlockingSuccessTask;

    struct SlowBlockingTask {
        started: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
        release: Arc<std::sync::Barrier>,
    }

    struct DerivedProcessorTask;

    struct DerivedAttributeProcessorTask;

    #[genja_task(name = "attribute", processors = ["audit", "metrics"])]
    impl DerivedAttributeProcessorTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }
    }

    impl TaskInfo for ParentTask {
        fn name(&self) -> &str {
            "parent-task"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            None
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for ParentTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            vec![Arc::new(ChildTask)]
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl RecordingTask {
        fn leaf(name: &'static str, order: Arc<Mutex<Vec<&'static str>>>) -> Self {
            Self {
                name,
                sub_tasks: Vec::new(),
                order,
            }
        }

        fn parent(
            name: &'static str,
            sub_tasks: Vec<Arc<dyn Task>>,
            order: Arc<Mutex<Vec<&'static str>>>,
        ) -> Self {
            Self {
                name,
                sub_tasks,
                order,
            }
        }
    }

    impl TaskInfo for RecordingTask {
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
    impl Task for RecordingTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.order
                .lock()
                .expect("order mutex should not be poisoned")
                .push(self.name);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            self.sub_tasks.clone()
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl Plugin for TestConnectionPlugin {
        fn name(&self) -> String {
            "test".to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for TestConnectionPlugin {
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            Box::new(TestRuntimeConnection {
                key: key.clone(),
                alive: false,
            })
        }

        async fn open(
            &mut self,
            _params: &ResolvedConnectionParams,
        ) -> Result<(), genja_core::inventory::ConnectionOpenError> {
            Err("factory should not be opened directly".into())
        }

        fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
            Ok(ConnectionKey::new("", "test"))
        }

        fn is_alive(&self) -> bool {
            false
        }
    }

    impl Plugin for TestRuntimeConnection {
        fn name(&self) -> String {
            "test".to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for TestRuntimeConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            Box::new(Self {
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

    #[async_trait]
    impl Connection for TestRuntimeConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
            Box::new(Self {
                key: key.clone(),
                alive: false,
            })
        }

        fn is_alive(&self) -> bool {
            self.alive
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
    }

    impl Plugin for SessionVerificationConnectionPlugin {
        fn name(&self) -> String {
            "session-test".to_string()
        }
    }

    #[async_trait]
    impl PluginConnection for SessionVerificationConnectionPlugin {
        fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
            Box::new(Self {
                key: Some(key.clone()),
                open_counts: Arc::clone(&self.open_counts),
                close_count: Arc::clone(&self.close_count),
                fail_replacement_for_host: self.fail_replacement_for_host,
                alive: false,
            })
        }

        async fn open(
            &mut self,
            _params: &ResolvedConnectionParams,
        ) -> Result<(), genja_core::inventory::ConnectionOpenError> {
            let key = self.key.as_ref().expect("connection key should be set");
            let mut open_counts = self
                .open_counts
                .lock()
                .expect("open counts lock should not be poisoned");
            let count = open_counts.entry(key.hostname.clone()).or_default();
            *count += 1;
            if Some(key.hostname.as_str()) == self.fail_replacement_for_host && *count > 1 {
                return Err("replacement session failed".into());
            }
            self.alive = true;
            Ok(())
        }

        fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
            self.alive = false;
            self.close_count.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .key
                .clone()
                .unwrap_or_else(|| ConnectionKey::new("", "session-test")))
        }

        fn is_alive(&self) -> bool {
            self.alive
        }
    }

    impl TaskInfo for ConnectionAwareTask {
        fn name(&self) -> &str {
            "connection-aware"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("test")
        }
    }

    #[async_trait]
    impl Task for ConnectionAwareTask {
        async fn start_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let alive = if let Some(connection) = context.connection() {
                let guard = connection.lock().await.map_err(TaskError::new)?;
                guard.is_alive()
            } else {
                false
            };
            self.saw_connection.store(alive, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_changed(alive),
            ))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[genja_task(
        name = "runtime-session-verification",
        connection_plugin_name = "session-test",
        session_verification(max_attempts = 1)
    )]
    impl RuntimeSessionVerificationTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("changed"),
            ))
        }
    }

    impl TaskInfo for UnsupportedDryRunTask {
        fn name(&self) -> &str {
            "unsupported-dry-run"
        }
    }

    #[async_trait]
    impl Task for UnsupportedDryRunTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[genja_task(name = "async-dry-run-runtime", supports_dry_run = true)]
    impl AsyncDryRunRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary("started"),
            ))
        }

        async fn dry_run_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.dry_run_calls.fetch_add(1, Ordering::SeqCst);
            self.saw_dry_run_context
                .store(context.dry_run(), Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("planned"),
            ))
        }
    }

    #[genja_task(name = "blocking-dry-run-runtime", supports_dry_run = true)]
    impl BlockingDryRunRuntimeTask {
        fn start(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary("started"),
            ))
        }

        fn dry_run(
            &self,
            _host: &Host,
            context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.dry_run_calls.fetch_add(1, Ordering::SeqCst);
            self.saw_dry_run_context
                .store(context.dry_run(), Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("planned"),
            ))
        }
    }

    #[genja_task(
        name = "dry-run-connection-aware",
        connection_plugin_name = "test",
        supports_dry_run = true
    )]
    impl DryRunConnectionAwareTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        async fn dry_run_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.saw_dry_run_context
                .store(context.dry_run(), Ordering::SeqCst);
            let alive = if let Some(connection) = context.connection() {
                let guard = connection.lock().await.map_err(TaskError::new)?;
                guard.is_alive()
            } else {
                false
            };
            self.saw_connection.store(alive, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_changed(alive),
            ))
        }
    }

    #[genja_task(
        name = "flaky-dry-run",
        supports_dry_run = true,
        retry(allow = true, max_attempts = 3)
    )]
    impl FlakyDryRunTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary("started"),
            ))
        }

        async fn dry_run_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt == 1 {
                return Ok(HostTaskResult::failed(
                    TaskFailure::new(std::io::Error::other("temporary dry-run failure"))
                        .with_retryable(true),
                ));
            }

            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_summary("dry-run recovered"),
            ))
        }
    }

    #[genja_task(name = "derived")]
    impl DerivedProcessorTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }
    }

    impl TaskInfo for BlockingSuccessTask {
        fn name(&self) -> &str {
            "blocking-success"
        }
    }

    impl Task for BlockingSuccessTask {
        fn start(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Blocking
        }
    }

    impl TaskInfo for SlowBlockingTask {
        fn name(&self) -> &str {
            "slow-blocking"
        }
    }

    impl Task for SlowBlockingTask {
        fn start(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.started.store(true, Ordering::SeqCst);
            self.release.wait();
            self.finished.store(true, Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Blocking
        }
    }

    fn test_inventory() -> Inventory {
        let mut hosts = Hosts::new();
        hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
        hosts.add_host("router2", Host::builder().hostname("10.0.0.2").build());

        Inventory::builder().hosts(hosts).build()
    }

    fn single_host_inventory() -> Inventory {
        let mut hosts = Hosts::new();
        hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());

        Inventory::builder().hosts(hosts).build()
    }

    fn session_verification_plugin_manager(
        open_counts: Arc<Mutex<HashMap<String, usize>>>,
        close_count: Arc<AtomicUsize>,
        fail_replacement_for_host: Option<&'static str>,
    ) -> PluginManager {
        let mut plugin_manager = PluginManager::new();
        plugin_manager.register_plugin(Plugins::Connection(Box::new(
            SessionVerificationConnectionPlugin {
                key: None,
                open_counts,
                close_count,
                fail_replacement_for_host,
                alive: false,
            },
        )));
        plugin_manager
    }

    fn genja_with_session_verification_connection(
        runner_plugin: &str,
        open_counts: Arc<Mutex<HashMap<String, usize>>>,
        close_count: Arc<AtomicUsize>,
        fail_replacement_for_host: Option<&'static str>,
    ) -> Genja {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .plugin(runner_plugin)
                    .worker_count(2)
                    .build(),
            )
            .build();

        Genja::builder(test_inventory())
            .with_settings(settings)
            .with_plugin_manager(session_verification_plugin_manager(
                open_counts,
                close_count,
                fail_replacement_for_host,
            ))
            .build()
            .expect("genja should build with session verification connection plugin")
    }

    fn test_inventory_with_data() -> Inventory {
        let mut hosts = Hosts::new();
        hosts.add_host(
            "router1",
            Host::builder()
                .hostname("10.0.0.1")
                .platform("ios-xe")
                .data(Data::new(json!({
                    "site": {
                        "name": "lab-a",
                        "role": "core"
                    },
                    "metadata": {
                        "owner": null
                    },
                    "enabled": true,
                    "priority": 10
                })))
                .build(),
        );
        hosts.add_host(
            "router2",
            Host::builder()
                .hostname("10.0.0.2")
                .platform("junos")
                .data(Data::new(json!({
                    "site": {
                        "name": "lab-b",
                        "role": "edge"
                    },
                    "rack": "r1"
                })))
                .build(),
        );
        hosts.add_host(
            "router3",
            Host::builder()
                .hostname("10.0.0.3")
                .platform("linux")
                .data(Data::new(json!({
                    "rack": "r2"
                })))
                .build(),
        );

        Inventory::builder().hosts(hosts).build()
    }

    fn test_inventory_with_nested_array_data() -> Inventory {
        let mut hosts = Hosts::new();
        hosts.add_host(
            "router1",
            Host::builder()
                .data(Data::new(json!({
                    "site": {
                        "devices": [
                            {"role": "core"},
                            {"role": "edge"}
                        ]
                    }
                })))
                .build(),
        );

        Inventory::builder().hosts(hosts).build()
    }

    fn temp_test_dir(name: &str) -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after unix epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "genja-runtime-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp test dir should be created");
        dir
    }

    #[test]
    fn task_timeout_metadata_is_independent_for_parent_and_child() {
        let parent = TaskDefinition::new(TimedParent);
        assert_eq!(parent.task_timeout(), Some(Duration::from_secs(5)));
        let child = parent
            .as_task()
            .sub_tasks()
            .pop()
            .expect("child task exists");
        assert_eq!(child.task_timeout(), Some(Duration::from_millis(500)));
    }

    #[test]
    fn run_executes_task_for_each_selected_host() {
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task(
                TestTask {
                    name: "test-task".to_string(),
                },
                0,
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("task should execute for all hosts");

        assert_eq!(results.task_name(), "test-task");
        assert_eq!(results.passed_hosts().len(), 2);
        assert!(results.host_result("router1").is_some());
        assert!(results.host_result("router2").is_some());
    }

    #[test]
    fn derive_task_exposes_processor_names() {
        let task = TaskDefinition::new(DerivedProcessorTask)
            .with_processor("audit")
            .with_processors(["metrics"]);
        let no_processors = DerivedProcessorTask;
        let attribute_task = DerivedAttributeProcessorTask;

        assert_eq!(task.processor_names(), vec!["audit", "metrics"]);
        assert_eq!(attribute_task.processor_names(), ["audit", "metrics"]);
        assert!(no_processors.processor_names().is_empty());
    }

    #[test]
    fn run_respects_filtered_hosts() {
        let genja = Genja::from_inventory(test_inventory());
        let filtered = genja
            .filter_hosts(|host| host.hostname() == Some("10.0.0.1"))
            .expect("host filtering should succeed");

        let results = filtered
            .run_task(
                TestTask {
                    name: "filtered-task".to_string(),
                },
                0,
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("task should execute for selected hosts");

        assert_eq!(results.passed_hosts().len(), 1);
        assert!(results.host_result("router1").is_some());
        assert!(results.host_result("router2").is_none());
    }

    #[test]
    fn filter_by_result_matches_outcomes_at_explicit_scopes() {
        let runtime = Genja::from_inventory(test_inventory());
        let mut root = TaskResults::new("root");
        root.insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
        root.insert_host_result(
            "router2",
            HostTaskResult::skipped_with_reason("maintenance"),
        );
        let mut child = TaskResults::new("child");
        child.insert_host_result(
            "router2",
            HostTaskResult::passed_with_warnings(TaskSuccess::new()),
        );
        let mut grandchild = TaskResults::new("grandchild");
        for id in ["router1", "unknown"] {
            grandchild.insert_host_result(
                id,
                HostTaskResult::failed(TaskFailure::new(std::io::Error::other("failed"))),
            );
        }
        grandchild.insert_host_result("router2", HostTaskResult::skipped_with_reason("nested"));
        child.insert_sub_task("grandchild", grandchild);
        root.insert_sub_task("child", child);
        let before = serde_json::to_value(&root).unwrap();

        for (outcome, scope, expected) in [
            (ResultOutcome::Failed, ResultScope::RootOnly, vec![]),
            (
                ResultOutcome::Failed,
                ResultScope::Recursive,
                vec!["router1"],
            ),
            (
                ResultOutcome::Passed,
                ResultScope::RootOnly,
                vec!["router1"],
            ),
            (
                ResultOutcome::Passed,
                ResultScope::Recursive,
                vec!["router1", "router2"],
            ),
            (
                ResultOutcome::Skipped,
                ResultScope::RootOnly,
                vec!["router2"],
            ),
            (
                ResultOutcome::Skipped,
                ResultScope::Recursive,
                vec!["router2"],
            ),
        ] {
            let selected = runtime.filter_by_result(&root, outcome, scope).unwrap();
            let ids: Vec<_> = selected.host_ids().iter().map(|id| id.as_str()).collect();
            assert_eq!(ids, expected, "{outcome:?}, {scope:?}");
        }
        assert_eq!(serde_json::to_value(&root).unwrap(), before);
        assert_eq!(runtime.host_ids().len(), 2);

        let filtered = runtime
            .filter_hosts(|h| h.hostname() == Some("10.0.0.2"))
            .unwrap();
        assert!(
            filtered
                .filter_by_result(&root, ResultOutcome::Failed, ResultScope::Recursive)
                .unwrap()
                .host_ids()
                .is_empty()
        );
        assert!(
            runtime
                .filter_by_result(
                    &TaskResults::new("empty"),
                    ResultOutcome::Skipped,
                    ResultScope::Recursive
                )
                .unwrap()
                .host_ids()
                .is_empty()
        );
        let empty = runtime.filter_hosts(|_| false).unwrap();
        assert!(
            empty
                .filter_by_result(&root, ResultOutcome::Passed, ResultScope::Recursive)
                .unwrap()
                .host_ids()
                .is_empty()
        );
        assert!(matches!(
            Genja::new().filter_by_result(&root, ResultOutcome::Failed, ResultScope::RootOnly),
            Err(GenjaError::InventoryNotLoaded)
        ));
    }

    #[test]
    fn filter_by_result_root_failures_can_run_a_later_task() {
        let runtime = Genja::from_inventory(test_inventory());
        let mut root = TaskResults::new("root");
        root.insert_host_result(
            "router2",
            HostTaskResult::failed(
                TaskFailure::new(std::io::Error::other("deadline expired"))
                    .with_kind(TaskFailureKind::Timeout),
            ),
        );
        let selected = runtime
            .filter_by_result(&root, ResultOutcome::Failed, ResultScope::RootOnly)
            .unwrap();
        let run = selected
            .run_task(
                TestTask {
                    name: "diagnose".into(),
                },
                0,
            )
            .unwrap();
        assert_eq!(run.task_results()[0].passed_hosts().len(), 1);
        assert!(
            run.task_results()[0]
                .host_result("router2")
                .unwrap()
                .is_passed()
        );
        assert!(run.task_results()[0].host_result("router1").is_none());
        assert_eq!(runtime.host_ids().len(), 2);
    }

    #[test]
    fn filter_by_result_preserves_shared_inventory_and_unavailable_guards() {
        let runtime = Genja::from_inventory(test_inventory());
        let host_view = runtime.inventory().unwrap().hosts();
        let host_before = serde_json::to_value(host_view.get("router1").unwrap()).unwrap();
        runtime
            .unavailable_hosts
            .lock()
            .unwrap()
            .insert("router1".into(), 1);
        let mut root = TaskResults::new("root");
        root.insert_host_result(
            "router1",
            HostTaskResult::skipped_with_reason("timeout_cleanup_unconfirmed"),
        );
        let selected = runtime
            .filter_by_result(&root, ResultOutcome::Skipped, ResultScope::RootOnly)
            .unwrap();
        assert_eq!(selected.host_ids()[0].as_str(), "router1");
        // The same Inventory owns both the raw cache and managed connection pool.
        assert!(Arc::ptr_eq(
            runtime.inventory.as_ref().unwrap(),
            selected.inventory.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &runtime.unavailable_hosts,
            &selected.unavailable_hosts
        ));
        assert_eq!(
            selected.unavailable_hosts.lock().unwrap().get("router1"),
            Some(&1)
        );
        assert!(Arc::ptr_eq(&runtime.settings, &selected.settings));
        assert!(Arc::ptr_eq(&runtime.plugins, &selected.plugins));
        assert_eq!(runtime.plugins_loaded, selected.plugins_loaded);
        assert!(!Arc::ptr_eq(&runtime.host_ids, &selected.host_ids));
        assert!(std::ptr::eq(
            runtime.inventory().unwrap().connections(),
            selected.inventory().unwrap().connections(),
        ));
        assert!(std::ptr::eq(
            runtime.inventory().unwrap().managed_connections(),
            selected.inventory().unwrap().managed_connections(),
        ));
        assert_eq!(host_view.len(), 2);
        assert_eq!(
            serde_json::to_value(host_view.get("router1").unwrap()).unwrap(),
            host_before
        );
    }

    #[test]
    fn result_selection_never_clears_timeout_quarantine_or_grants_recovery() {
        for runner in ["serial", "threaded"] {
            let runtime = Genja::from_inventory(test_inventory())
                .with_runner(runner)
                .unwrap();
            let resolver = RuntimeTaskConnectionResolver::new(
                Arc::clone(runtime.inventory.as_ref().unwrap()),
                Arc::clone(&runtime.unavailable_hosts),
            )
            .unwrap();
            resolver.mark_host_unavailable_after_timeout("router1");
            let mut results = TaskResults::new("timeout");
            results.insert_host_result(
                "router1",
                HostTaskResult::failed(
                    TaskFailure::new(std::io::Error::other("deadline expired"))
                        .with_kind(TaskFailureKind::Timeout)
                        .with_details(
                            json!({"deadline_expired": true, "local_termination_confirmed": false}),
                        ),
                ),
            );
            let mut skipped = TaskResults::new("blocked");
            skipped.insert_host_result(
                "router1",
                HostTaskResult::skipped_with_reason("timeout_cleanup_unconfirmed"),
            );
            let mut passed = TaskResults::new("earlier_pass");
            passed.insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
            results.insert_sub_task("blocked", skipped);
            results.insert_sub_task("earlier_pass", passed);
            let before = serde_json::to_value(&results).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let task = || DeadlineListTask {
                name: "diagnose",
                delay: Duration::ZERO,
                calls: Arc::clone(&calls),
            };
            for (outcome, scope) in [
                (ResultOutcome::Failed, ResultScope::RootOnly),
                (ResultOutcome::Failed, ResultScope::Recursive),
                (ResultOutcome::Skipped, ResultScope::Recursive),
                (ResultOutcome::Passed, ResultScope::Recursive),
            ] {
                let selected = runtime.filter_by_result(&results, outcome, scope).unwrap();
                assert_eq!(selected.host_ids(), &["router1".into()]);
                let ordinary = selected.run_task(task(), 0).unwrap();
                assert_eq!(
                    ordinary.task_results()[0]
                        .host_result("router1")
                        .unwrap()
                        .skipped_detail()
                        .unwrap()
                        .reason(),
                    Some("timeout_cleanup_unconfirmed")
                );
                let skipped_selection = selected
                    .filter_by_result(
                        &ordinary.task_results()[0],
                        ResultOutcome::Skipped,
                        ResultScope::RootOnly,
                    )
                    .unwrap();
                let mut recovery = Tasks::new();
                recovery.add_recovery_task(task());
                let recovery = skipped_selection.run_tasks(recovery, 0).unwrap();
                assert!(
                    recovery.task_results()[0]
                        .host_result("router1")
                        .unwrap()
                        .is_skipped()
                );
                assert!(resolver.host_unavailable_after_timeout("router1"));
            }
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert_eq!(serde_json::to_value(&results).unwrap(), before);
            assert_eq!(runtime.host_ids().len(), 2);
            resolver.clear_host_unavailable_after_timeout("router1");
        }
    }

    #[test]
    fn filter_by_key_filters_hosts_by_nested_key_existence() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key("site")
            .expect("key filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 2);
        assert_eq!(filtered.host_ids()[0].as_str(), "router1");
        assert_eq!(filtered.host_ids()[1].as_str(), "router2");
    }

    #[test]
    fn filter_by_key_filters_hosts_by_dot_path_existence() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key("data.site.name")
            .expect("key filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 2);
        assert_eq!(filtered.host_ids()[0].as_str(), "router1");
        assert_eq!(filtered.host_ids()[1].as_str(), "router2");
    }

    #[test]
    fn filter_by_key_counts_null_as_existing() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key("metadata.owner")
            .expect("key filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    }

    #[test]
    fn filter_by_key_filters_hosts_by_dot_path_inside_arrays() {
        let genja = Genja::from_inventory(test_inventory_with_nested_array_data());

        let filtered = genja
            .filter_by_key("site.devices.role")
            .expect("key filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    }

    #[test]
    fn filter_by_key_with_empty_key_matches_no_hosts() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key("")
            .expect("key filtering should succeed");

        assert!(filtered.host_ids().is_empty());
    }

    #[test]
    fn filter_by_key_value_filters_hosts_by_nested_key_and_regex_value() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key_value("role", "^(core|distribution)$")
            .expect("value filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router1");
    }

    #[test]
    fn filter_by_key_value_filters_hosts_by_dot_path() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key_value("data.site.name", "lab-b")
            .expect("value filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router2");
    }

    #[test]
    fn filter_by_key_value_returns_error_for_invalid_regex() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let error = genja
            .filter_by_key_value("role", "*")
            .expect_err("invalid regex should return an error");

        assert!(
            matches!(error, GenjaError::Message(message) if message.contains("invalid value regex"))
        );
    }

    #[test]
    fn from_settings_loads_file_inventory_from_programmatic_settings() {
        let temp_dir = temp_test_dir("from-settings-file-inventory");
        let hosts_path = temp_dir.join("hosts.yaml");
        fs::write(
            &hosts_path,
            "router1:\n  hostname: 10.0.0.1\n  platform: ios\n",
        )
        .expect("hosts file should be written");

        let settings = Settings::builder()
            .inventory(
                InventoryConfig::builder()
                    .options(
                        OptionsConfig::builder()
                            .hosts_file(hosts_path.to_string_lossy())
                            .build(),
                    )
                    .build(),
            )
            .runner(RunnerConfig::builder().plugin("serial").build())
            .build();

        let genja = Genja::from_settings(settings).expect("runtime should build from settings");

        assert!(genja.plugins_loaded());
        assert!(genja.inventory_loaded());
        assert_eq!(genja.host_count(), 1);
        assert_eq!(genja.host_ids()[0].as_str(), "router1");
        fs::remove_dir_all(&temp_dir).unwrap_or(());
    }

    #[test]
    fn from_settings_uses_omitted_inventory_defaults() {
        let genja = Genja::from_settings(Settings::default())
            .expect("default settings should build an empty file inventory");

        assert!(genja.inventory_loaded());
        assert_eq!(genja.host_count(), 0);
    }

    #[test]
    fn from_settings_validates_programmatic_settings() {
        let settings = Settings::builder()
            .ssh(
                SSHConfig::builder()
                    .config_file("/nonexistent/genja/ssh_config")
                    .build(),
            )
            .build();

        let error = Genja::from_settings(settings)
            .expect_err("invalid programmatic settings should be rejected");

        assert!(matches!(error, GenjaError::ConfigLoad(_)));
    }

    #[test]
    fn sync_inventory_loading_rejects_async_only_inventory_plugin() {
        let mut plugin_manager = genja_plugin_manager::PluginManager::new();
        plugin_manager.register_plugin(Plugins::AsyncInventory(Box::new(TestAsyncInventoryPlugin)));

        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("async_inventory").build())
            .build();

        let mut genja = Genja::new();
        genja.set_settings(settings);
        genja.plugins = Arc::new(plugin_manager);
        genja.plugins_loaded = true;

        let error = genja
            .load_inventory_from_settings()
            .expect_err("sync settings load should reject async-only inventory plugins");

        assert!(matches!(
            error,
            GenjaError::AsyncInventoryPluginRequiresAsyncConstruction(name)
                if name == "async_inventory"
        ));
    }

    #[test]
    fn async_inventory_loading_supports_async_inventory_plugin() {
        let mut plugin_manager = genja_plugin_manager::PluginManager::new();
        plugin_manager.register_plugin(Plugins::AsyncInventory(Box::new(TestAsyncInventoryPlugin)));

        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("async_inventory").build())
            .build();

        let mut genja = Genja::new();
        genja.set_settings(settings);
        genja.plugins = Arc::new(plugin_manager);
        genja.plugins_loaded = true;

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(genja.load_inventory_from_settings_async_strict())
            .expect("async settings load should support async inventory plugins");

        assert!(genja.inventory_loaded());
        assert_eq!(genja.host_ids().len(), 1);
        assert_eq!(genja.host_ids()[0].as_str(), "router1");
    }

    #[test]
    fn from_settings_async_loads_async_inventory_from_programmatic_settings() {
        let mut plugin_manager = genja_plugin_manager::PluginManager::new();
        plugin_manager.register_plugin(Plugins::AsyncInventory(Box::new(TestAsyncInventoryPlugin)));

        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("async_inventory").build())
            .runner(RunnerConfig::builder().plugin("serial").build())
            .build();

        let mut genja = Genja::new();
        genja.set_settings(settings);
        genja.plugins = Arc::new(plugin_manager);
        genja.plugins_loaded = true;

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(genja.load_inventory_from_settings_async_strict())
            .expect("strict async settings load should support async inventory plugins");

        assert!(genja.inventory_loaded());
        assert_eq!(genja.host_ids().len(), 1);
        assert_eq!(genja.host_ids()[0].as_str(), "router1");
        assert_eq!(genja.settings().inventory().plugin(), "async_inventory");
        assert_eq!(genja.settings().runner().plugin(), "serial");
    }

    #[test]
    fn from_settings_async_rejects_sync_only_inventory_plugin() {
        let settings = Settings::default();

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(Genja::from_settings_async(settings))
            .expect_err("strict async settings load should reject sync-only default inventory");

        assert!(matches!(
            error,
            GenjaError::SyncInventoryPluginRequiresSyncConstruction(name)
                if name == "FileInventoryPlugin"
        ));
    }

    #[test]
    fn from_settings_async_returns_missing_inventory_plugin_error() {
        let settings = Settings::builder()
            .inventory(
                InventoryConfig::builder()
                    .plugin("missing_inventory")
                    .build(),
            )
            .build();

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(Genja::from_settings_async(settings))
            .expect_err("missing async inventory plugin should be rejected");

        assert!(matches!(error, GenjaError::PluginNotFound(name) if name == "missing_inventory"));
    }

    #[test]
    fn from_settings_async_returns_not_inventory_plugin_error() {
        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("serial").build())
            .build();

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(Genja::from_settings_async(settings))
            .expect_err("non-inventory plugin should be rejected");

        assert!(matches!(error, GenjaError::NotInventoryPlugin(name) if name == "serial"));
    }

    #[test]
    fn from_settings_async_validates_programmatic_settings() {
        let settings = Settings::builder()
            .ssh(
                SSHConfig::builder()
                    .config_file("/nonexistent/genja/ssh_config")
                    .build(),
            )
            .build();

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(Genja::from_settings_async(settings))
            .expect_err("invalid programmatic settings should be rejected");

        assert!(matches!(error, GenjaError::ConfigLoad(_)));
    }

    #[test]
    fn from_settings_file_async_rejects_sync_only_inventory_plugin() {
        let temp_dir = temp_test_dir("from-settings-file-async-strict");
        let settings_path = temp_dir.join("settings.yaml");
        fs::write(&settings_path, "").expect("settings file should be written");

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(Genja::from_settings_file_async(
                settings_path.to_str().unwrap(),
            ))
            .expect_err(
                "settings-file async constructor should reject sync-only default inventory",
            );

        assert!(matches!(
            error,
            GenjaError::SyncInventoryPluginRequiresSyncConstruction(name)
                if name == "FileInventoryPlugin"
        ));
        fs::remove_dir_all(&temp_dir).unwrap_or(());
    }

    #[test]
    fn filter_by_key_value_with_empty_key_matches_no_hosts() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key_value("", ".*")
            .expect("value filtering should succeed");

        assert!(filtered.host_ids().is_empty());
    }

    #[test]
    fn filter_by_key_value_matches_scalar_values() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let enabled = genja
            .filter_by_key_value("enabled", "^true$")
            .expect("value filtering should succeed");
        let priority = genja
            .filter_by_key_value("priority", "^10$")
            .expect("value filtering should succeed");
        let owner = genja
            .filter_by_key_value("metadata.owner", "^null$")
            .expect("value filtering should succeed");

        assert_eq!(enabled.host_ids().len(), 1);
        assert_eq!(enabled.host_ids()[0].as_str(), "router1");
        assert_eq!(priority.host_ids().len(), 1);
        assert_eq!(priority.host_ids()[0].as_str(), "router1");
        assert_eq!(owner.host_ids().len(), 1);
        assert_eq!(owner.host_ids()[0].as_str(), "router1");
    }

    #[test]
    fn filter_by_key_value_matches_object_value_text() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key_value("site", "lab-b")
            .expect("value filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router2");
    }

    #[test]
    fn filters_can_be_chained() {
        let genja = Genja::from_inventory(test_inventory_with_data());

        let filtered = genja
            .filter_by_key("site")
            .expect("key filtering should succeed")
            .filter_by_key_value("role", "edge")
            .expect("value filtering should succeed");

        assert_eq!(filtered.host_ids().len(), 1);
        assert_eq!(filtered.host_ids()[0].as_str(), "router2");
    }

    #[test]
    fn run_uses_threaded_runner_plugin() {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .plugin("threaded")
                    .worker_count(2)
                    .build(),
            )
            .build();

        let genja = Genja::builder(test_inventory())
            .with_settings(settings)
            .build()
            .expect("genja should build with threaded runner settings");

        let results = genja
            .run_task(
                TestTask {
                    name: "threaded-task".to_string(),
                },
                0,
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("threaded runner should execute the task");

        assert_eq!(results.task_name(), "threaded-task");
        assert_eq!(results.passed_hosts().len(), 2);
        assert!(results.started_at().is_some());
        assert!(results.finished_at().is_some());
        assert!(results.duration_ns().is_some());
    }

    #[test]
    fn run_preserves_retry_behavior_across_serial_and_threaded_runners() {
        for runner_plugin in ["serial", "threaded"] {
            let attempts = Arc::new(AtomicUsize::new(0));
            let settings = Settings::builder()
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner_plugin)
                        .worker_count(2)
                        .task_retry(
                            TaskRetryConfig::builder()
                                .allow(true)
                                .max_attempts(3)
                                .build(),
                        )
                        .build(),
                )
                .build();

            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("genja should build with retry settings");

            let results = genja
                .run_task(
                    FlakyRetryTask {
                        attempts: Arc::clone(&attempts),
                        succeed_on_attempt: 2,
                    },
                    0,
                )
                .map(|run| run.into_task_results().remove(0))
                .expect("runner should retry and succeed");

            assert_eq!(
                attempts.load(Ordering::SeqCst),
                2,
                "{runner_plugin} runner should execute exactly two attempts"
            );
            let host_result = results
                .host_result("router1")
                .expect("router1 should have a host result");
            assert!(host_result.is_passed());
            assert_eq!(host_result.execution_metadata().attempts(), 2);
            assert!(host_result.execution_metadata().retried());
            assert!(!host_result.execution_metadata().retry_exhausted());
        }
    }

    #[test]
    fn run_tasks_keeps_retry_attempts_independent_per_node_and_host() {
        for runner_plugin in ["serial", "threaded"] {
            let attempts = Arc::new(Mutex::new(HashMap::new()));
            let settings = Settings::builder()
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner_plugin)
                        .worker_count(2)
                        .task_retry(
                            TaskRetryConfig::builder()
                                .allow(true)
                                .max_attempts(3)
                                .build(),
                        )
                        .build(),
                )
                .build();
            let genja = Genja::builder(test_inventory())
                .with_settings(settings)
                .build()
                .expect("genja should build with retry settings");

            let child = Arc::new(RetryTreeTask {
                name: "child",
                retry_config: Some(TaskRetryConfig::builder().max_attempts(2).build()),
                sub_tasks: Vec::new(),
                attempts: Arc::clone(&attempts),
            });
            let mut tasks = Tasks::new();
            tasks.add_task(RetryTreeTask {
                name: "root-a",
                retry_config: None,
                sub_tasks: vec![child],
                attempts: Arc::clone(&attempts),
            });
            tasks.add_task(RetryTreeTask {
                name: "root-b",
                retry_config: Some(TaskRetryConfig::builder().allow(false).build()),
                sub_tasks: Vec::new(),
                attempts: Arc::clone(&attempts),
            });

            let results = genja
                .run_tasks(tasks, 1)
                .map(|run| run.into_task_results())
                .expect("task list should run");
            assert_eq!(results.len(), 2);
            assert_eq!(results[0].task_name(), "root-a");
            assert_eq!(results[1].task_name(), "root-b");
            let child_results = results[0].sub_task("child").expect("child results");

            for (hostname, root_attempts) in [("router1", 3), ("router2", 2)] {
                let root = results[0].host_result(hostname).expect("root-a result");
                let child = child_results.host_result(hostname).expect("child result");
                let disabled = results[1].host_result(hostname).expect("root-b result");

                assert!(root.is_passed(), "{runner_plugin} {hostname} root-a");
                assert_eq!(root.execution_metadata().attempts(), root_attempts);
                assert!(root.execution_metadata().retried());
                assert!(!root.execution_metadata().retry_exhausted());

                assert!(child.is_passed(), "{runner_plugin} {hostname} child");
                assert_eq!(child.execution_metadata().attempts(), 2);
                assert!(child.execution_metadata().retried());
                assert!(!child.execution_metadata().retry_exhausted());

                assert!(disabled.failure().expect("root-b failure").retryable());
                assert_eq!(disabled.execution_metadata().attempts(), 1);
                assert!(!disabled.execution_metadata().retried());
                assert!(!disabled.execution_metadata().retry_exhausted());
            }

            let attempts = attempts
                .lock()
                .expect("attempt lock should not be poisoned");
            assert_eq!(attempts.len(), 6);
            for (name, hostname, expected) in [
                ("root-a", "10.0.0.1", 3),
                ("root-a", "10.0.0.2", 2),
                ("child", "10.0.0.1", 2),
                ("child", "10.0.0.2", 2),
                ("root-b", "10.0.0.1", 1),
                ("root-b", "10.0.0.2", 1),
            ] {
                assert_eq!(attempts.get(&(name, hostname.to_string())), Some(&expected));
            }
        }
    }

    #[test]
    fn custom_retry_policies_apply_per_root_and_inherit_to_subtasks() {
        for runner_plugin in ["serial", "threaded"] {
            let attempts = Arc::new(Mutex::new(HashMap::new()));
            let retry_calls = Arc::new(AtomicUsize::new(0));
            let stop_calls = Arc::new(AtomicUsize::new(0));
            let settings = Settings::builder()
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner_plugin)
                        .worker_count(2)
                        .task_retry(
                            TaskRetryConfig::builder()
                                .allow(true)
                                .max_attempts(3)
                                .policy(TaskRetryPolicyKind::NoRetry)
                                .build(),
                        )
                        .build(),
                )
                .build();
            let genja = Genja::builder(test_inventory())
                .with_settings(settings)
                .build()
                .expect("genja should build");
            let child = Arc::new(RetryTreeTask {
                name: "child",
                retry_config: Some(TaskRetryConfig::builder().max_attempts(2).build()),
                sub_tasks: Vec::new(),
                attempts: Arc::clone(&attempts),
            });
            let mut tasks = Tasks::new();
            tasks.add_task_with_retry_policy(
                RetryTreeTask {
                    name: "root-a",
                    retry_config: None,
                    sub_tasks: vec![child],
                    attempts: Arc::clone(&attempts),
                },
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::clone(&retry_calls),
                },
            );
            tasks.add_task_with_retry_policy(
                RetryTreeTask {
                    name: "root-b",
                    retry_config: None,
                    sub_tasks: Vec::new(),
                    attempts: Arc::clone(&attempts),
                },
                TestCustomRetryPolicy {
                    retry: false,
                    calls: Arc::clone(&stop_calls),
                },
            );

            let results = genja
                .run_tasks(tasks, 1)
                .map(|run| run.into_task_results())
                .expect("task list should run");
            let child = results[0].sub_task("child").expect("child results");
            for (hostname, root_attempts) in [("router1", 3), ("router2", 2)] {
                assert_eq!(
                    results[0]
                        .host_result(hostname)
                        .expect("root result")
                        .execution_metadata()
                        .attempts(),
                    root_attempts
                );
                assert_eq!(
                    child
                        .host_result(hostname)
                        .expect("child result")
                        .execution_metadata()
                        .attempts(),
                    2
                );
                assert_eq!(
                    results[1]
                        .host_result(hostname)
                        .expect("stopped result")
                        .execution_metadata()
                        .attempts(),
                    1
                );
            }
            assert_eq!(retry_calls.load(Ordering::SeqCst), 5);
            assert_eq!(stop_calls.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn custom_retry_policy_invocation_apis_accept_a_rust_type() {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .task_retry(
                        TaskRetryConfig::builder()
                            .allow(true)
                            .max_attempts(2)
                            .build(),
                    )
                    .build(),
            )
            .build();
        let genja = Genja::builder(single_host_inventory())
            .with_settings(settings)
            .build()
            .expect("genja should build");
        let calls = Arc::new(AtomicUsize::new(0));
        let result = genja
            .run_task_with_retry_policy(
                FlakyRetryTask {
                    attempts: Arc::new(AtomicUsize::new(0)),
                    succeed_on_attempt: 2,
                },
                0,
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::clone(&calls),
                },
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("single task should run");
        assert_eq!(
            result
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            2
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let mut tasks = Tasks::new();
        tasks.add_task(FlakyRetryTask {
            attempts: Arc::new(AtomicUsize::new(0)),
            succeed_on_attempt: 2,
        });
        let results = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(genja.run_tasks_with_retry_policy_async(
                tasks,
                0,
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::clone(&calls),
                },
            ))
            .expect("task list should run")
            .into_task_results();
        assert_eq!(
            results[0]
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            2
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn explicit_builtin_policy_precedes_custom_invocation_fallback() {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .task_retry(
                        TaskRetryConfig::builder()
                            .allow(true)
                            .max_attempts(2)
                            .build(),
                    )
                    .build(),
            )
            .build();
        let genja = Genja::builder(single_host_inventory())
            .with_settings(settings)
            .build()
            .expect("genja should build");
        let attempts = Arc::new(Mutex::new(HashMap::new()));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = Tasks::new();
        tasks.add_task(RetryTreeTask {
            name: "root-b",
            retry_config: Some(
                TaskRetryConfig::builder()
                    .policy(TaskRetryPolicyKind::NoRetry)
                    .build(),
            ),
            sub_tasks: Vec::new(),
            attempts: Arc::clone(&attempts),
        });
        tasks.add_task(RetryTreeTask {
            name: "root-b",
            retry_config: None,
            sub_tasks: Vec::new(),
            attempts: Arc::new(Mutex::new(HashMap::new())),
        });

        let results = genja
            .run_tasks_with_retry_policy_and_options(
                tasks,
                TaskListRunOptions::new(TaskRunOptions::new(0))
                    .with_failure_control(TaskListFailureControl::Continue),
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::clone(&calls),
                },
            )
            .map(|run| run.into_task_results())
            .expect("task list should run");
        assert_eq!(
            results[0]
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            1
        );
        assert_eq!(
            results[1]
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            2
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn custom_retry_policy_rejects_runner_without_policy_support() {
        let mut plugins = PluginManager::new();
        plugins.register_plugin(Plugins::Runner(Box::new(RunnerWithoutCustomRetry)));
        let settings = Settings::builder()
            .runner(RunnerConfig::builder().plugin("no-custom-retry").build())
            .build();
        let genja = Genja::builder(single_host_inventory())
            .with_settings(settings)
            .with_plugin_manager(plugins)
            .build()
            .expect("genja should build");
        let error = genja
            .run_task_with_retry_policy(
                TestTask {
                    name: "task".to_string(),
                },
                0,
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::new(AtomicUsize::new(0)),
                },
            )
            .expect_err("unsupported runner should be rejected");
        assert!(
            error
                .to_string()
                .contains("does not support custom task retry policies")
        );
    }

    #[test]
    fn subtask_builtin_policy_overrides_inherited_custom_policy() {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .task_retry(
                        TaskRetryConfig::builder()
                            .allow(true)
                            .max_attempts(3)
                            .build(),
                    )
                    .build(),
            )
            .build();
        let genja = Genja::builder(single_host_inventory())
            .with_settings(settings)
            .build()
            .expect("genja should build");
        let attempts = Arc::new(Mutex::new(HashMap::new()));
        let calls = Arc::new(AtomicUsize::new(0));
        let child = Arc::new(RetryTreeTask {
            name: "child",
            retry_config: Some(
                TaskRetryConfig::builder()
                    .policy(TaskRetryPolicyKind::NoRetry)
                    .build(),
            ),
            sub_tasks: Vec::new(),
            attempts: Arc::clone(&attempts),
        });
        let mut tasks = Tasks::new();
        tasks.add_task_with_retry_policy(
            RetryTreeTask {
                name: "root-a",
                retry_config: None,
                sub_tasks: vec![child],
                attempts,
            },
            TestCustomRetryPolicy {
                retry: true,
                calls: Arc::clone(&calls),
            },
        );

        let results = genja
            .run_tasks(tasks, 1)
            .map(|run| run.into_task_results())
            .expect("task tree should run");
        assert_eq!(
            results[0]
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            3
        );
        assert_eq!(
            results[0]
                .sub_task("child")
                .unwrap()
                .host_result("router1")
                .unwrap()
                .execution_metadata()
                .attempts(),
            1
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn run_tasks_resolves_builtin_retry_policies_per_node() {
        for runner_plugin in ["serial", "threaded"] {
            for child_selects_fixed in [false, true] {
                let attempts = Arc::new(Mutex::new(HashMap::new()));
                let settings = Settings::builder()
                    .runner(
                        RunnerConfig::builder()
                            .plugin(runner_plugin)
                            .worker_count(2)
                            .task_retry(
                                TaskRetryConfig::builder()
                                    .allow(true)
                                    .max_attempts(3)
                                    .policy(TaskRetryPolicyKind::NoRetry)
                                    .build(),
                            )
                            .build(),
                    )
                    .build();
                let genja = Genja::builder(test_inventory())
                    .with_settings(settings)
                    .build()
                    .expect("genja should build");

                let mut child_retry = TaskRetryConfig::builder().max_attempts(2);
                if child_selects_fixed {
                    child_retry = child_retry.policy(TaskRetryPolicyKind::Fixed);
                }
                let child = Arc::new(RetryTreeTask {
                    name: "child",
                    retry_config: Some(child_retry.build()),
                    sub_tasks: Vec::new(),
                    attempts: Arc::clone(&attempts),
                });
                let mut tasks = Tasks::new();
                tasks.add_task(RetryTreeTask {
                    name: "root-a",
                    retry_config: Some(
                        TaskRetryConfig::builder()
                            .policy(TaskRetryPolicyKind::Exponential)
                            .factor(3)
                            .build(),
                    ),
                    sub_tasks: vec![child],
                    attempts: Arc::clone(&attempts),
                });
                tasks.add_task(RetryTreeTask {
                    name: "root-b",
                    retry_config: None,
                    sub_tasks: Vec::new(),
                    attempts: Arc::clone(&attempts),
                });

                let results = genja
                    .run_tasks(tasks, 1)
                    .map(|run| run.into_task_results())
                    .expect("task list should run");
                assert_eq!(results.len(), 2);
                let child_results = results[0].sub_task("child").expect("child results");
                for (hostname, expected_root_attempts) in [("router1", 3), ("router2", 2)] {
                    assert_eq!(
                        results[0]
                            .host_result(hostname)
                            .expect("root result")
                            .execution_metadata()
                            .attempts(),
                        expected_root_attempts,
                    );
                    assert_eq!(
                        child_results
                            .host_result(hostname)
                            .expect("child result")
                            .execution_metadata()
                            .attempts(),
                        2,
                    );
                    assert_eq!(
                        results[1]
                            .host_result(hostname)
                            .expect("root-b result")
                            .execution_metadata()
                            .attempts(),
                        1,
                    );
                }
            }
        }
    }

    #[test]
    fn run_verifies_replacement_sessions_across_serial_and_threaded_runners() {
        for runner_plugin in ["serial", "threaded"] {
            let open_counts = Arc::new(Mutex::new(HashMap::new()));
            let close_count = Arc::new(AtomicUsize::new(0));
            let start_calls = Arc::new(AtomicUsize::new(0));
            let genja = genja_with_session_verification_connection(
                runner_plugin,
                Arc::clone(&open_counts),
                Arc::clone(&close_count),
                None,
            );

            let results = genja
                .run_task(
                    RuntimeSessionVerificationTask {
                        start_calls: Arc::clone(&start_calls),
                    },
                    0,
                )
                .map(|run| run.into_task_results().remove(0))
                .expect("session verification should succeed");

            assert_eq!(results.passed_hosts().len(), 2);
            assert_eq!(start_calls.load(Ordering::SeqCst), 2);
            assert_eq!(close_count.load(Ordering::SeqCst), 4);
            assert_eq!(
                *open_counts
                    .lock()
                    .expect("open counts lock should not be poisoned"),
                HashMap::from([("router1".to_string(), 2), ("router2".to_string(), 2),])
            );

            for hostname in ["router1", "router2"] {
                let host_result = results.host_result(hostname).expect("host result");
                assert!(host_result.is_passed(), "{runner_plugin} {hostname}");
                let metadata = host_result
                    .execution_metadata()
                    .session_verification()
                    .expect("session verification metadata should be recorded");
                assert!(metadata.requested());
                assert_eq!(metadata.attempts(), 1);
                assert!(metadata.new_session_established());
                let connection = host_result
                    .execution_metadata()
                    .connection()
                    .expect("initial connection summary");
                assert_eq!(connection.attempts, 1);
                assert_eq!(
                    connection.outcome,
                    genja_core::inventory::ConnectionOutcome::Opened
                );
                assert!(!connection.recovered);
                assert!(connection.cleanup.is_none());
            }
        }
    }

    #[test]
    fn threaded_runner_continues_other_hosts_after_session_verification_failure() {
        let open_counts = Arc::new(Mutex::new(HashMap::new()));
        let close_count = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let genja = genja_with_session_verification_connection(
            "threaded",
            Arc::clone(&open_counts),
            Arc::clone(&close_count),
            Some("router1"),
        );

        let results = genja
            .run_task(
                RuntimeSessionVerificationTask {
                    start_calls: Arc::clone(&start_calls),
                },
                0,
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("threaded runner should capture host-scoped verification failure");

        assert_eq!(start_calls.load(Ordering::SeqCst), 2);
        assert_eq!(results.failed_hosts().len(), 1);
        assert_eq!(results.passed_hosts().len(), 1);
        assert_eq!(
            *open_counts
                .lock()
                .expect("open counts lock should not be poisoned"),
            HashMap::from([("router1".to_string(), 2), ("router2".to_string(), 2),])
        );

        let router1 = results.host_result("router1").expect("router1 result");
        let failure = router1.failure().expect("router1 should fail");
        assert!(matches!(failure.kind(), TaskFailureKind::Connection));
        assert!(
            failure
                .message()
                .contains("new management session could not be established")
        );
        let metadata = router1
            .execution_metadata()
            .session_verification()
            .expect("failure should record verification metadata");
        assert!(metadata.requested());
        assert_eq!(metadata.attempts(), 1);
        assert!(!metadata.new_session_established());

        let router2 = results.host_result("router2").expect("router2 result");
        assert!(router2.is_passed());
        let metadata = router2
            .execution_metadata()
            .session_verification()
            .expect("success should record verification metadata");
        assert!(metadata.new_session_established());
    }

    #[test]
    fn run_task_with_options_dry_run_calls_async_dry_run_not_start() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let dry_run_calls = Arc::new(AtomicUsize::new(0));
        let saw_dry_run_context = Arc::new(AtomicBool::new(false));
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task_with_options(
                AsyncDryRunRuntimeTask {
                    start_calls: Arc::clone(&start_calls),
                    dry_run_calls: Arc::clone(&dry_run_calls),
                    saw_dry_run_context: Arc::clone(&saw_dry_run_context),
                },
                TaskRunOptions::new(0).with_dry_run(true),
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("dry-run should execute");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        assert_eq!(dry_run_calls.load(Ordering::SeqCst), 2);
        assert!(saw_dry_run_context.load(Ordering::SeqCst));
        for (_, host_result) in results.hosts().iter() {
            assert!(host_result.is_passed());
            assert!(host_result.execution_metadata().dry_run());
            assert!(
                host_result
                    .success()
                    .is_some_and(|success| success.changed())
            );
        }
    }

    #[test]
    fn run_task_with_options_dry_run_calls_blocking_dry_run_not_start() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let dry_run_calls = Arc::new(AtomicUsize::new(0));
        let saw_dry_run_context = Arc::new(AtomicBool::new(false));
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task_with_options(
                BlockingDryRunRuntimeTask {
                    start_calls: Arc::clone(&start_calls),
                    dry_run_calls: Arc::clone(&dry_run_calls),
                    saw_dry_run_context: Arc::clone(&saw_dry_run_context),
                },
                TaskRunOptions::new(0).with_dry_run(true),
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("blocking dry-run should execute");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        assert_eq!(dry_run_calls.load(Ordering::SeqCst), 2);
        assert!(saw_dry_run_context.load(Ordering::SeqCst));
        for (_, host_result) in results.hosts().iter() {
            assert!(host_result.is_passed());
            assert!(host_result.execution_metadata().dry_run());
        }
    }

    #[test]
    fn run_task_with_options_dry_run_fails_unsupported_task_without_start() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task_with_options(
                UnsupportedDryRunTask {
                    start_calls: Arc::clone(&start_calls),
                },
                TaskRunOptions::new(0).with_dry_run(true),
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("unsupported dry-run should be captured in results");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        for (_, host_result) in results.hosts().iter() {
            let failure = host_result.failure().expect("host should fail");
            assert!(matches!(
                failure.kind(),
                genja_core::task::TaskFailureKind::Unsupported
            ));
            assert!(failure.message().contains("does not support dry-run"));
            assert!(host_result.execution_metadata().dry_run());
        }
    }

    #[test]
    fn run_task_with_options_dry_run_opens_declared_connections() {
        let mut plugin_manager = PluginManager::new();
        plugin_manager.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));
        let saw_connection = Arc::new(AtomicBool::new(false));
        let saw_dry_run_context = Arc::new(AtomicBool::new(false));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let genja = Genja::builder(test_inventory())
            .with_plugin_manager(plugin_manager)
            .build()
            .expect("genja should build with test connection plugin");

        let results = genja
            .run_task_with_options(
                DryRunConnectionAwareTask {
                    start_calls: Arc::clone(&start_calls),
                    saw_connection: Arc::clone(&saw_connection),
                    saw_dry_run_context: Arc::clone(&saw_dry_run_context),
                },
                TaskRunOptions::new(0).with_dry_run(true),
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("dry-run should resolve connection");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        assert!(saw_connection.load(Ordering::SeqCst));
        assert!(saw_dry_run_context.load(Ordering::SeqCst));
        assert_eq!(results.passed_hosts().len(), 2);
    }

    #[tokio::test]
    async fn runtime_resolver_preserves_classified_open_failures() {
        use genja_core::inventory::{ConnectionFailureKind, ConnectionOpenError};
        #[derive(Debug)]
        struct FailingConnection;
        #[async_trait]
        impl Connection for FailingConnection {
            fn create(&self, _: &ConnectionKey) -> Box<dyn Connection> {
                Box::new(Self)
            }
            fn is_alive(&self) -> bool {
                false
            }
            async fn open(
                &mut self,
                _: &ResolvedConnectionParams,
            ) -> Result<(), ConnectionOpenError> {
                Err(ConnectionOpenError::new(
                    ConnectionFailureKind::Transient,
                    "service unavailable",
                ))
            }
            fn close(
                &mut self,
            ) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
                Ok(ConnectionKey::new("router1", "test"))
            }
        }
        let inventory = Arc::new(test_inventory());
        inventory
            .connections()
            .set_connection_factory(Arc::new(|_| {
                Some(Arc::new(tokio::sync::Mutex::new(FailingConnection)))
            }));
        let resolver = RuntimeTaskConnectionResolver::new(
            Arc::clone(&inventory),
            Arc::new(Mutex::new(HashMap::new())),
        )
        .unwrap();
        let task = ConnectionAwareTask {
            saw_connection: Arc::new(AtomicBool::new(false)),
        };
        let error = resolver
            .resolve_task_connection(
                &task,
                "router1",
                &genja_core::inventory::ConnectionOpenOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ConnectionFailureKind::Transient);
        assert_eq!(error.message(), "service unavailable");
        let error = resolver
            .resolve_task_connection(
                &task,
                "router1",
                &genja_core::inventory::ConnectionOpenOptions {
                    max_attempts: 2,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.attempts(), 2);
        assert!(error.local_termination_confirmed());
        inventory
            .connections()
            .set_connection_factory(Arc::new(|_| None));
        let error = resolver
            .resolve_task_connection(
                &task,
                "router2",
                &genja_core::inventory::ConnectionOpenOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ConnectionFailureKind::Permanent);
    }

    #[tokio::test]
    async fn runtime_task_connection_resolver_replaces_cached_connection() {
        let inventory = Arc::new(test_inventory());
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let factory_calls_for_factory = Arc::clone(&factory_calls);
        inventory
            .connections()
            .set_connection_factory(Arc::new(move |key: &ConnectionKey| {
                factory_calls_for_factory.fetch_add(1, Ordering::SeqCst);
                Some(Arc::new(tokio::sync::Mutex::new(TestRuntimeConnection {
                    key: key.clone(),
                    alive: false,
                }))
                    as Arc<tokio::sync::Mutex<dyn Connection>>)
            }));

        let resolver = RuntimeTaskConnectionResolver::new(
            Arc::clone(&inventory),
            Arc::new(Mutex::new(HashMap::new())),
        )
        .unwrap();
        let task = ConnectionAwareTask {
            saw_connection: Arc::new(AtomicBool::new(false)),
        };
        let key = ConnectionKey::new("router1", "test");

        let first = resolver
            .resolve_task_connection(
                &task,
                "router1",
                &genja_core::inventory::ConnectionOpenOptions::default(),
            )
            .await
            .expect("initial connection should resolve")
            .expect("initial connection should exist");
        let cached = resolver
            .resolve_task_connection(
                &task,
                "router1",
                &genja_core::inventory::ConnectionOpenOptions::default(),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&first, &cached));
        let replacement = resolver
            .replace_task_connection(&task, "router1")
            .await
            .expect("replacement should resolve")
            .expect("replacement connection should exist");

        assert!(!Arc::ptr_eq(&first, &replacement));
        assert!(Arc::ptr_eq(
            &replacement,
            &inventory
                .connections()
                .get(&key)
                .expect("replacement should be cached")
        ));
        assert_eq!(factory_calls.load(Ordering::SeqCst), 2);

        let first = first.lock().await;
        assert!(!first.is_alive());
        drop(first);

        let replacement = replacement.lock().await;
        assert!(replacement.is_alive());
    }

    #[test]
    fn run_task_with_options_dry_run_uses_existing_retry_policy() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut hosts = Hosts::new();
        hosts.add_host(
            "router1",
            Host::builder().hostname("10.0.0.1").platform("ios").build(),
        );
        let genja = Genja::from_inventory(Inventory::builder().hosts(hosts).build());

        let results = genja
            .run_task_with_options(
                FlakyDryRunTask {
                    attempts: Arc::clone(&attempts),
                },
                TaskRunOptions::new(0).with_dry_run(true),
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("dry-run should retry retryable failures");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let router1 = results
            .host_result("router1")
            .expect("router1 result should exist");
        assert!(router1.execution_metadata().dry_run());
        assert_eq!(router1.execution_metadata().attempts(), 2);
        assert!(router1.execution_metadata().retried());
    }

    #[test]
    fn custom_retry_policy_stops_retries_after_dry_run_failure() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let genja = Genja::builder(single_host_inventory())
            .build()
            .expect("genja should build");
        let mut tasks = Tasks::new();
        tasks.add_task_with_retry_policy(
            FlakyDryRunTask {
                attempts: Arc::clone(&attempts),
            },
            TestCustomRetryPolicy {
                retry: false,
                calls: Arc::clone(&calls),
            },
        );

        let results = genja
            .run_tasks_with_options(tasks, TaskRunOptions::new(0).with_dry_run(true))
            .map(|run| run.into_task_results())
            .expect("dry-run should finish after the policy stops retrying");

        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let host_result = results[0].host_result("router1").expect("host result");
        assert!(host_result.is_failed());
        assert!(host_result.execution_metadata().dry_run());
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn custom_retry_policy_invocations_accept_dry_run_options() {
        let genja = Genja::builder(single_host_inventory())
            .build()
            .expect("genja should build");
        let single_attempts = Arc::new(AtomicUsize::new(0));
        let single_calls = Arc::new(AtomicUsize::new(0));
        let options = TaskRunOptions::new(0).with_dry_run(true);
        let single_result = genja
            .run_task_with_retry_policy_and_options(
                FlakyDryRunTask {
                    attempts: Arc::clone(&single_attempts),
                },
                options,
                TestCustomRetryPolicy {
                    retry: true,
                    calls: Arc::clone(&single_calls),
                },
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("single-task dry-run should retry once");
        assert_eq!(single_attempts.load(Ordering::SeqCst), 2);
        assert_eq!(single_calls.load(Ordering::SeqCst), 1);
        let single_host_result = single_result.host_result("router1").expect("host result");
        assert!(single_host_result.is_passed());
        assert!(single_host_result.execution_metadata().dry_run());
        assert_eq!(single_host_result.execution_metadata().attempts(), 2);

        let list_attempts = Arc::new(AtomicUsize::new(0));
        let list_calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = Tasks::new();
        tasks.add_task(FlakyDryRunTask {
            attempts: Arc::clone(&list_attempts),
        });
        let list_results = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(genja.run_tasks_with_retry_policy_and_options_async(
                tasks,
                options,
                TestCustomRetryPolicy {
                    retry: false,
                    calls: Arc::clone(&list_calls),
                },
            ))
            .expect("task-list dry-run should stop after one failure")
            .into_task_results();
        assert_eq!(list_attempts.load(Ordering::SeqCst), 1);
        assert_eq!(list_calls.load(Ordering::SeqCst), 1);
        let list_host_result = list_results[0].host_result("router1").expect("host result");
        assert!(list_host_result.is_failed());
        assert!(list_host_result.execution_metadata().dry_run());
        assert_eq!(list_host_result.execution_metadata().attempts(), 1);
    }

    #[tokio::test]
    async fn run_task_async_executes_task_inside_existing_tokio_runtime() {
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task_async(
                TestTask {
                    name: "async-task".to_string(),
                },
                0,
            )
            .await
            .map(|run| run.into_task_results().remove(0))
            .expect("async task execution should succeed");

        assert_eq!(results.task_name(), "async-task");
        assert_eq!(results.passed_hosts().len(), 2);
    }

    #[test]
    fn run_task_executes_blocking_task() {
        let genja = Genja::from_inventory(single_host_inventory());

        let results = genja
            .run_task(BlockingSuccessTask, 0)
            .map(|run| run.into_task_results().remove(0))
            .expect("blocking task execution should succeed");

        assert_eq!(results.task_name(), "blocking-success");
        assert_eq!(results.passed_hosts().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_task_async_executes_blocking_task() {
        let genja = Genja::from_inventory(single_host_inventory());

        let results = genja
            .run_task_async(BlockingSuccessTask, 0)
            .await
            .map(|run| run.into_task_results().remove(0))
            .expect("blocking task execution should succeed");

        assert_eq!(results.task_name(), "blocking-success");
        assert_eq!(results.passed_hosts().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_task_async_offloads_blocking_task_work() {
        let genja = Genja::from_inventory(single_host_inventory());
        let started = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let release = Arc::new(std::sync::Barrier::new(2));

        let task = SlowBlockingTask {
            started: Arc::clone(&started),
            finished: Arc::clone(&finished),
            release: Arc::clone(&release),
        };

        let task_handle = tokio::spawn(async move { genja.run_task_async(task, 0).await });

        tokio::time::timeout(Duration::from_secs(1), async {
            while !started.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("blocking task should start");

        assert!(!finished.load(Ordering::SeqCst));
        assert!(!task_handle.is_finished());

        tokio::task::spawn_blocking(move || release.wait())
            .await
            .expect("blocking task should be released");

        let results = task_handle
            .await
            .expect("blocking task join should succeed");

        let results = results
            .expect("blocking task execution should succeed")
            .into_task_results()
            .remove(0);
        assert_eq!(results.task_name(), "slow-blocking");
        assert_eq!(results.passed_hosts().len(), 1);
    }

    #[tokio::test]
    async fn run_task_errors_inside_existing_tokio_runtime() {
        let genja = Genja::from_inventory(test_inventory());

        let error = genja
            .run_task(
                TestTask {
                    name: "sync-task".to_string(),
                },
                0,
            )
            .expect_err("sync task execution should error inside Tokio");

        assert!(matches!(
            error,
            GenjaError::Message(message)
                if message.contains("run_task() cannot be called from an active Tokio runtime")
                    && message.contains("run_task_async()")
        ));
    }

    #[test]
    fn run_tasks_accepts_ordered_task_list_with_nested_subtasks() {
        let genja = Genja::from_inventory(single_host_inventory());
        let order = Arc::new(Mutex::new(Vec::new()));
        let validate_config = Arc::new(RecordingTask::leaf("validate_config", order.clone()));
        let upload_artifact = Arc::new(RecordingTask::leaf("upload_artifact", order.clone()));

        let mut tasks = Tasks::new();
        tasks.add_task(RecordingTask::leaf("collect_facts", order.clone()));
        tasks.add_task(RecordingTask::parent(
            "deploy_changes",
            vec![validate_config, upload_artifact],
            order.clone(),
        ));
        tasks.add_task(RecordingTask::leaf("collect_logs", order.clone()));

        let results = genja
            .run_tasks(tasks, 10)
            .map(|run| run.into_task_results())
            .expect("task list should execute");

        assert_eq!(results.len(), 3);
        assert_eq!(results[0].task_name(), "collect_facts");
        assert_eq!(results[1].task_name(), "deploy_changes");
        assert!(results[1].sub_task("validate_config").is_some());
        assert!(results[1].sub_task("upload_artifact").is_some());
        assert_eq!(results[2].task_name(), "collect_logs");

        let order = order.lock().expect("order mutex should not be poisoned");
        assert_eq!(
            order.as_slice(),
            [
                "collect_facts",
                "deploy_changes",
                "validate_config",
                "upload_artifact",
                "collect_logs"
            ]
        );
    }

    #[tokio::test]
    async fn run_tasks_async_preserves_root_task_order() {
        let genja = Genja::from_inventory(single_host_inventory());
        let order = Arc::new(Mutex::new(Vec::new()));
        let validate_config = Arc::new(RecordingTask::leaf("validate_config", order.clone()));
        let upload_artifact = Arc::new(RecordingTask::leaf("upload_artifact", order.clone()));

        let mut tasks = Tasks::new();
        tasks.add_task(RecordingTask::leaf("collect_facts", order.clone()));
        tasks.add_task(RecordingTask::parent(
            "deploy_changes",
            vec![validate_config, upload_artifact],
            order.clone(),
        ));
        tasks.add_task(RecordingTask::leaf("collect_logs", order.clone()));

        let results = genja
            .run_tasks_async(tasks, 10)
            .await
            .map(|run| run.into_task_results())
            .expect("async task list should execute");

        assert_eq!(results.len(), 3);
        assert_eq!(results[0].task_name(), "collect_facts");
        assert_eq!(results[1].task_name(), "deploy_changes");
        assert!(results[1].sub_task("validate_config").is_some());
        assert!(results[1].sub_task("upload_artifact").is_some());
        assert_eq!(results[2].task_name(), "collect_logs");

        let order = order.lock().expect("order mutex should not be poisoned");
        assert_eq!(
            order.as_slice(),
            [
                "collect_facts",
                "deploy_changes",
                "validate_config",
                "upload_artifact",
                "collect_logs"
            ]
        );
    }

    #[tokio::test]
    async fn run_tasks_errors_inside_existing_tokio_runtime() {
        let genja = Genja::from_inventory(single_host_inventory());
        let mut tasks = Tasks::new();
        tasks.add_task(RecordingTask::leaf(
            "collect_facts",
            Arc::new(Mutex::new(Vec::new())),
        ));

        let error = genja
            .run_tasks(tasks, 0)
            .expect_err("sync task list execution should error inside Tokio");

        assert!(matches!(
            error,
            GenjaError::Message(message)
                if message.contains("run_tasks() cannot be called from an active Tokio runtime")
                    && message.contains("run_tasks_async()")
        ));
    }

    #[test]
    fn run_preserves_failed_host_outcomes_and_timing() {
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task(FailedTask, 0)
            .map(|run| run.into_task_results().remove(0))
            .expect("run should succeed");

        assert_eq!(results.failed_hosts().len(), 2);
        let host_result = results
            .host_result("router1")
            .expect("router1 should have a failed result");
        assert!(host_result.is_failed());
        assert!(host_result.execution_metadata().duration_ns().is_some());
        assert!(
            host_result
                .execution_metadata()
                .duration_display()
                .is_some()
        );
        assert!(results.duration_ns().is_some());
    }

    #[test]
    fn run_preserves_skipped_host_outcomes_in_summary() {
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task(SkippedTask, 0)
            .map(|run| run.into_task_results().remove(0))
            .expect("run should succeed");

        assert_eq!(results.skipped_hosts().len(), 2);
        let summary = results.task_summary();
        assert_eq!(summary.hosts().passed(), 0);
        assert_eq!(summary.hosts().failed(), 0);
        assert_eq!(summary.hosts().skipped(), 2);
        assert!(
            results
                .host_result("router1")
                .expect("router1 result should exist")
                .is_skipped()
        );
    }

    #[test]
    fn run_passes_open_connection_into_task_runtime_context() {
        let saw_connection = Arc::new(AtomicBool::new(false));
        let mut plugin_manager = PluginManager::new();
        plugin_manager.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));

        let genja = Genja::builder(test_inventory())
            .with_plugin_manager(plugin_manager)
            .build()
            .expect("genja should build with connection plugin");

        let results = genja
            .run_task(
                ConnectionAwareTask {
                    saw_connection: Arc::clone(&saw_connection),
                },
                0,
            )
            .map(|run| run.into_task_results().remove(0))
            .expect("run should succeed");

        assert!(saw_connection.load(Ordering::SeqCst));
        assert_eq!(results.passed_hosts().len(), 2);
        assert!(
            results
                .host_result("router1")
                .expect("router1 result should exist")
                .is_passed()
        );
    }

    #[tokio::test]
    async fn configured_runtime_expires_idle_connections_and_rejects_policy_changes() {
        let mut plugins = PluginManager::new();
        plugins.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));
        let settings = Settings::builder()
            .core(
                genja_core::settings::CoreConfig::builder()
                    .connection_idle_timeout(Duration::from_millis(30))
                    .build(),
            )
            .build();
        let runtime = Genja::builder(test_inventory())
            .with_settings(settings)
            .with_plugin_manager(plugins)
            .build()
            .unwrap();
        let results = runtime
            .run_task_async(
                ConnectionAwareTask {
                    saw_connection: Arc::new(AtomicBool::new(false)),
                },
                0,
            )
            .await
            .map(|run| run.into_task_results().remove(0))
            .unwrap();
        assert_eq!(results.passed_hosts().len(), 2);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let counters = runtime
                    .inventory()
                    .unwrap()
                    .connections()
                    .connection_counters_for("test")
                    .unwrap();
                if counters.close_calls == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("configured runtime should expire both idle sessions");
        let mut changed = runtime.with_runner("serial").unwrap();
        changed.set_settings(Settings::default());
        let error = changed.run_task_async(FailedTask, 0).await.unwrap_err();
        assert!(error.to_string().contains("retention settings conflict"));
        assert_eq!(
            runtime.settings().core().connection_idle_timeout(),
            Some(Duration::from_millis(30))
        );
        assert!(
            Genja::builder(runtime.inventory().unwrap().clone())
                .build()
                .is_err()
        );
    }

    #[tokio::test]
    async fn zero_idle_capacity_is_applied_independently_of_runner_worker_count() {
        for workers in [1, 4] {
            let mut plugins = PluginManager::new();
            plugins.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));
            let settings = Settings::builder()
                .core(
                    genja_core::settings::CoreConfig::builder()
                        .max_idle_connections(0)
                        .build(),
                )
                .runner(
                    RunnerConfig::builder()
                        .plugin("threaded")
                        .worker_count(workers)
                        .build(),
                )
                .build();
            let runtime = Genja::builder(test_inventory())
                .with_settings(settings)
                .with_plugin_manager(plugins)
                .build()
                .unwrap();
            assert_eq!(runtime.settings().core().connection_idle_timeout(), None);
            let results = runtime
                .run_task_async(
                    ConnectionAwareTask {
                        saw_connection: Arc::new(AtomicBool::new(false)),
                    },
                    0,
                )
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap();
            assert_eq!(results.passed_hosts().len(), 2);
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if runtime
                        .inventory()
                        .unwrap()
                        .connections()
                        .connection_counters_for("test")
                        .unwrap()
                        .close_calls
                        == 2
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("zero idle capacity should close both unused sessions");
        }
    }

    #[test]
    fn managed_leases_span_roots_and_subtasks_without_authorizing_retained_handles() {
        use genja_core::inventory::ConnectionHandle;
        use std::sync::Mutex as StdMutex;

        struct LeaseTask {
            name: &'static str,
            seen: Arc<StdMutex<Vec<(String, ConnectionHandle)>>>,
            children: Vec<Arc<dyn Task>>,
        }
        impl TaskInfo for LeaseTask {
            fn name(&self) -> &str {
                self.name
            }
            fn connection_plugin_name(&self) -> Option<&str> {
                Some("test")
            }
            fn options(&self) -> Option<&Value> {
                None
            }
        }
        #[async_trait]
        impl Task for LeaseTask {
            async fn start_async(
                &self,
                _: &Host,
                context: &TaskRuntimeContext,
            ) -> Result<HostTaskResult, TaskError> {
                let handle = context.connection().unwrap().clone();
                assert_eq!(handle.usage().leases, 1);
                assert_eq!(handle.usage().runs, 1);
                let prior = self.seen.lock().unwrap().clone();
                for (_, previous) in prior {
                    assert!(previous.lock().await.is_err());
                    if previous.key() == handle.key() {
                        assert_eq!(previous.generation(), handle.generation());
                    }
                }
                self.seen
                    .lock()
                    .unwrap()
                    .push((self.name.to_owned(), handle));
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            }
            fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
                self.children.clone()
            }
            fn execution_mode(&self) -> TaskExecutionMode {
                TaskExecutionMode::Async
            }
        }

        for runner in ["serial", "threaded"] {
            let seen = Arc::new(StdMutex::new(Vec::new()));
            let mut plugins = PluginManager::new();
            plugins.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));
            let settings = Settings::builder()
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner)
                        .worker_count(1)
                        .build(),
                )
                .build();
            let genja = Genja::builder(test_inventory())
                .with_settings(settings)
                .with_plugin_manager(plugins)
                .build()
                .unwrap();
            let mut tasks = Tasks::new();
            tasks.add_task(LeaseTask {
                name: "root",
                seen: seen.clone(),
                children: vec![Arc::new(LeaseTask {
                    name: "child",
                    seen: seen.clone(),
                    children: vec![],
                })],
            });
            tasks.add_task(LeaseTask {
                name: "second",
                seen: seen.clone(),
                children: vec![],
            });
            let results = genja
                .run_tasks(tasks, 1)
                .map(|run| run.into_task_results())
                .unwrap();
            assert_eq!(results.len(), 2);
            assert_eq!(
                results[0].sub_task("child").unwrap().passed_hosts().len(),
                2
            );
            let handles = seen.lock().unwrap();
            assert_eq!(handles.len(), 6);
            for (_, handle) in handles.iter() {
                assert_eq!(handle.usage().leases, 0);
                assert_eq!(handle.usage().runs, 0);
            }
            assert_eq!(
                genja
                    .inventory
                    .as_ref()
                    .unwrap()
                    .connections()
                    .connection_counters_for("test")
                    .unwrap()
                    .create_calls,
                2
            );
        }
    }

    #[tokio::test]
    async fn dropped_invocation_preserves_usage_while_its_blocking_body_still_runs() {
        use genja_core::inventory::ConnectionHandle;
        use std::sync::Mutex as StdMutex;

        struct HoldingTask {
            entered: StdMutex<Option<tokio::sync::oneshot::Sender<ConnectionHandle>>>,
            release: StdMutex<std::sync::mpsc::Receiver<()>>,
        }
        impl TaskInfo for HoldingTask {
            fn name(&self) -> &str {
                "holding"
            }
            fn connection_plugin_name(&self) -> Option<&str> {
                Some("test")
            }
        }
        #[async_trait]
        impl Task for HoldingTask {
            fn start(
                &self,
                _: &Host,
                context: &BlockingTaskRuntimeContext,
            ) -> Result<HostTaskResult, TaskError> {
                self.entered
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(context.connection().unwrap().handle())
                    .unwrap();
                self.release.lock().unwrap().recv().unwrap();
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            }
            fn execution_mode(&self) -> TaskExecutionMode {
                TaskExecutionMode::Blocking
            }
        }
        let mut plugins = PluginManager::new();
        plugins.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));
        let genja = Arc::new(
            Genja::builder(single_host_inventory())
                .with_plugin_manager(plugins)
                .build()
                .unwrap(),
        );
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let runtime = genja.clone();
        let invocation = tokio::spawn(async move {
            runtime
                .run_task_async(
                    HoldingTask {
                        entered: StdMutex::new(Some(entered_tx)),
                        release: StdMutex::new(release_rx),
                    },
                    0,
                )
                .await
        });
        let handle = entered_rx.await.unwrap();
        invocation.abort();
        assert!(invocation.await.unwrap_err().is_cancelled());
        assert_eq!(handle.usage().leases, 0);
        assert_eq!(handle.usage().operations, 1);
        assert!(handle.lock().await.is_err());
        let closed = genja
            .inventory
            .as_ref()
            .unwrap()
            .managed_connections()
            .request_close(handle.clone());
        assert!(closed.snapshot().deferred_active_use);
        release_tx.send(()).unwrap();
        assert!(closed.wait().await.local_termination_confirmed());
        assert_eq!(handle.usage().operations, 0);
    }

    #[test]
    fn builder_with_custom_plugin_manager_still_loads_builtin_runners() {
        let mut plugin_manager = PluginManager::new();
        plugin_manager.register_plugin(Plugins::Connection(Box::new(TestConnectionPlugin)));

        let genja = Genja::builder(test_inventory())
            .with_plugin_manager(plugin_manager)
            .build()
            .expect("genja should build with merged built-in plugins");

        let updated = genja
            .with_runner("serial")
            .expect("serial runner should still be available");

        assert_eq!(updated.settings().runner().plugin(), "serial");
    }

    #[test]
    fn run_builds_recursive_sub_task_summary_with_duration() {
        let genja = Genja::from_inventory(test_inventory());

        let results = genja
            .run_task(ParentTask, 1)
            .map(|run| run.into_task_results().remove(0))
            .expect("run should succeed");

        let summary = results.task_summary();
        assert!(summary.duration_ms().is_some());
        assert!(summary.duration_display().is_some());

        let child = summary
            .sub_tasks()
            .get("child-task")
            .expect("child summary should exist");
        assert_eq!(child.hosts().passed(), 2);
        assert_eq!(child.hosts().failed(), 0);
        assert_eq!(child.hosts().skipped(), 0);
        assert!(child.duration_ms().is_some());
        assert!(child.duration_display().is_some());
    }

    #[test]
    fn with_runner_returns_updated_genja_for_loaded_runner_plugin() {
        let settings = Settings::builder()
            .runner(
                RunnerConfig::builder()
                    .plugin("threaded")
                    .options(json!({"queue": "fast"}))
                    .worker_count(3)
                    .max_task_depth(7)
                    .max_connection_attempts(5)
                    .connection_timeout(Duration::from_millis(1500))
                    .cleanup_timeout(Duration::from_millis(250))
                    .task_timeout(Duration::from_secs(3))
                    .task_retry(
                        genja_core::task::TaskRetryConfig::builder()
                            .allow(true)
                            .max_attempts(4)
                            .delay_ms(7)
                            .build(),
                    )
                    .build(),
            )
            .build();

        let genja = Genja::builder(test_inventory())
            .with_settings(settings)
            .build()
            .expect("genja should build");

        let updated = genja
            .with_runner("serial")
            .expect("serial runner should be available");

        assert_eq!(genja.settings().runner().plugin(), "threaded");
        assert_eq!(updated.settings().runner().plugin(), "serial");
        assert_eq!(
            updated.settings().runner().options(),
            &json!({"queue": "fast"})
        );
        assert_eq!(updated.settings().runner().worker_count(), Some(3));
        assert_eq!(updated.settings().runner().max_task_depth(), 7);
        assert_eq!(updated.settings().runner().max_connection_attempts(), 5);
        let mut expected_runner = serde_json::to_value(genja.settings().runner()).unwrap();
        expected_runner["plugin"] = json!("serial");
        assert_eq!(
            serde_json::to_value(updated.settings().runner()).unwrap(),
            expected_runner
        );
        assert_eq!(
            updated.settings().runner().connection_timeout(),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(updated.host_ids().len(), genja.host_ids().len());
        assert_eq!(
            updated.settings().runner().cleanup_timeout(),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn with_runner_returns_error_for_unknown_runner_plugin() {
        let genja = Genja::from_inventory(test_inventory());

        let error = genja
            .with_runner("missing-runner")
            .expect_err("missing runner should return an error");

        assert!(matches!(error, GenjaError::PluginNotFound(name) if name == "missing-runner"));
    }

    struct DeadlineListTask {
        name: &'static str,
        delay: Duration,
        calls: Arc<AtomicUsize>,
    }

    struct DeadlineWithLingeringWorker {
        started: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl TaskInfo for DeadlineWithLingeringWorker {
        fn name(&self) -> &str {
            "deadline-with-lingering-worker"
        }
    }

    #[async_trait]
    impl Task for DeadlineWithLingeringWorker {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let started = Arc::clone(&self.started);
            let release = Arc::clone(&self.release);
            let _worker = tokio::task::spawn_blocking(move || {
                started.store(true, Ordering::SeqCst);
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            while !self.started.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    struct BlockingDeadlineListTask {
        finished: Arc<AtomicBool>,
    }

    impl TaskInfo for BlockingDeadlineListTask {
        fn name(&self) -> &str {
            "blocking-first"
        }
    }

    #[async_trait]
    impl Task for BlockingDeadlineListTask {
        fn start(
            &self,
            _host: &Host,
            _context: &genja_core::task::BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            std::thread::sleep(Duration::from_millis(80));
            self.finished.store(true, Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Blocking
        }
    }

    struct ObserveBlockingCompletionTask {
        first_finished: Arc<AtomicBool>,
        observed_finished: Arc<AtomicBool>,
    }

    impl TaskInfo for ObserveBlockingCompletionTask {
        fn name(&self) -> &str {
            "observe-blocking-completion"
        }
    }

    #[async_trait]
    impl Task for ObserveBlockingCompletionTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.observed_finished
                .store(self.first_finished.load(Ordering::SeqCst), Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for DeadlineListTask {
        fn name(&self) -> &str {
            self.name
        }
    }

    #[async_trait]
    impl Task for DeadlineListTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    struct DeadlineParentTask {
        child: Arc<dyn Task>,
    }

    struct HostSpecificDeadlineTask;

    impl TaskInfo for HostSpecificDeadlineTask {
        fn name(&self) -> &str {
            "host-specific-deadline"
        }
    }

    #[async_trait]
    impl Task for HostSpecificDeadlineTask {
        async fn start_async(
            &self,
            host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            if host.hostname() == Some("10.0.0.1") {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for DeadlineParentTask {
        fn name(&self) -> &str {
            "parent"
        }
    }

    #[async_trait]
    impl Task for DeadlineParentTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            vec![Arc::clone(&self.child)]
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[test]
    fn ordered_tasks_get_independent_deadlines_in_both_runners() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let mut tasks = Tasks::new();
            for name in ["first", "second"] {
                tasks.add_task(DeadlineListTask {
                    name,
                    delay: Duration::from_millis(30),
                    calls: Arc::new(AtomicUsize::new(0)),
                });
            }

            let results = genja
                .run_tasks_with_options(
                    tasks,
                    TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(60)),
                )
                .map(|run| run.into_task_results())
                .expect("both roots should run");
            assert_eq!(results.len(), 2);
            assert!(
                results[0]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
        }
    }

    #[test]
    fn ordered_tasks_continue_after_earlier_deadline_expiry() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let second_calls = Arc::new(AtomicUsize::new(0));
            let mut tasks = Tasks::new();
            tasks.add_task(DeadlineListTask {
                name: "first",
                delay: Duration::from_millis(80),
                calls: Arc::new(AtomicUsize::new(0)),
            });
            tasks.add_task(DeadlineListTask {
                name: "second",
                delay: Duration::ZERO,
                calls: Arc::clone(&second_calls),
            });

            let results = genja
                .run_tasks_with_options(
                    tasks,
                    TaskListRunOptions::new(
                        TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(20)),
                    )
                    .with_failure_control(TaskListFailureControl::Continue)
                    .with_timeout_control(TaskListTimeoutControl::Continue),
                )
                .map(|run| run.into_task_results())
                .expect("expiry should be recorded");
            assert!(matches!(
                results[0]
                    .host_result("router1")
                    .and_then(HostTaskResult::failure)
                    .map(TaskFailure::kind),
                Some(TaskFailureKind::Timeout)
            ));
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert_eq!(second_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn timeout_quarantine_spans_invocations_and_filtered_views() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(test_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let filtered = genja
                .filter_hosts(|host| host.hostname() == Some("10.0.0.1"))
                .expect("filter should succeed");
            let resolver = RuntimeTaskConnectionResolver::new(
                Arc::clone(genja.inventory.as_ref().unwrap()),
                Arc::clone(&genja.unavailable_hosts),
            )
            .unwrap();
            resolver.mark_host_unavailable_after_timeout("router1");

            let calls = Arc::new(AtomicUsize::new(0));
            let task = || DeadlineListTask {
                name: "after-timeout",
                delay: Duration::ZERO,
                calls: Arc::clone(&calls),
            };
            let first = filtered
                .run_task(task(), 0)
                .map(|run| run.into_task_results().remove(0))
                .expect("run should finish");
            assert!(first.host_result("router1").unwrap().is_skipped());
            let second = genja
                .run_task(task(), 0)
                .map(|run| run.into_task_results().remove(0))
                .expect("run should finish");
            assert!(second.host_result("router1").unwrap().is_skipped());
            assert!(second.host_result("router2").unwrap().is_passed());
            let mut recovery = Tasks::new();
            recovery.add_recovery_task(task());
            let recovery_results = filtered
                .run_tasks(recovery, 0)
                .map(|run| run.into_task_results())
                .expect("recovery list should finish");
            assert!(
                recovery_results[0]
                    .host_result("router1")
                    .unwrap()
                    .is_skipped()
            );
            resolver.clear_host_unavailable_after_timeout("router1");
            let third = filtered
                .run_task(task(), 0)
                .map(|run| run.into_task_results().remove(0))
                .expect("run should finish");
            assert!(third.host_result("router1").unwrap().is_passed());
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn sync_invocation_returns_without_waiting_for_lingering_worker() {
        let genja = Genja::from_inventory(single_host_inventory());
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let task = DeadlineWithLingeringWorker {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = genja.run_task_with_options(
                task,
                TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(50)),
            );
            let _ = sender.send(result);
        });
        let result = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("sync invocation should return after timeout")
            .expect("timeout should be reported as a host result")
            .into_task_results()
            .remove(0);
        release.store(true, Ordering::SeqCst);
        assert!(started.load(Ordering::SeqCst));
        assert!(matches!(
            result
                .host_result("router1")
                .and_then(HostTaskResult::failure)
                .map(TaskFailure::kind),
            Some(TaskFailureKind::Timeout)
        ));
    }

    #[test]
    fn blocking_tasks_reject_explicit_timeout_but_ignore_runner_default() {
        for runner in ["serial", "threaded"] {
            for inherited in [false, true] {
                let mut runner_config = RunnerConfig::builder().plugin(runner);
                if inherited {
                    runner_config = runner_config.task_timeout(Duration::from_millis(20));
                }
                let settings = Settings::builder().runner(runner_config.build()).build();
                let genja = Genja::builder(single_host_inventory())
                    .with_settings(settings)
                    .build()
                    .expect("runner should build");
                let first_finished = Arc::new(AtomicBool::new(false));
                let observed_finished = Arc::new(AtomicBool::new(false));
                let mut tasks = Tasks::new();
                tasks.add_task(BlockingDeadlineListTask {
                    finished: Arc::clone(&first_finished),
                });
                tasks.add_task(ObserveBlockingCompletionTask {
                    first_finished,
                    observed_finished: Arc::clone(&observed_finished),
                });

                let options = if inherited {
                    TaskRunOptions::new(0)
                } else {
                    TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(20))
                };
                if inherited {
                    let results = genja
                        .run_tasks_with_options(tasks, options)
                        .map(|run| run.into_task_results())
                        .expect("runner default should not time out blocking work");
                    assert!(
                        results[0]
                            .host_result("router1")
                            .is_some_and(HostTaskResult::is_passed)
                    );
                    assert!(observed_finished.load(Ordering::SeqCst));
                } else {
                    let error = genja
                        .run_tasks_with_options(tasks, options)
                        .expect_err("explicit blocking timeout must be rejected");
                    assert!(error.to_string().contains("cannot use task_timeout"));
                    assert!(!observed_finished.load(Ordering::SeqCst));
                }
            }
        }
    }

    #[test]
    fn ordered_tasks_continue_after_nested_subtask_deadline_expiry() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let second_calls = Arc::new(AtomicUsize::new(0));
            let mut tasks = Tasks::new();
            tasks.add_task(DeadlineParentTask {
                child: Arc::new(DeadlineListTask {
                    name: "child",
                    delay: Duration::from_millis(80),
                    calls: Arc::new(AtomicUsize::new(0)),
                }),
            });
            tasks.add_task(DeadlineListTask {
                name: "second",
                delay: Duration::ZERO,
                calls: Arc::clone(&second_calls),
            });

            let results = genja
                .run_tasks_with_options(
                    tasks,
                    TaskListRunOptions::new(
                        TaskRunOptions::new(1).with_task_timeout(Duration::from_millis(20)),
                    )
                    .with_failure_control(TaskListFailureControl::Continue)
                    .with_timeout_control(TaskListTimeoutControl::Continue),
                )
                .map(|run| run.into_task_results())
                .expect("nested expiry should be recorded");
            assert!(
                results[0]
                    .sub_task("child")
                    .and_then(|child| child.host_result("router1"))
                    .and_then(HostTaskResult::failure)
                    .is_some_and(|failure| matches!(failure.kind(), TaskFailureKind::Timeout))
            );
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert_eq!(second_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn explicit_list_continuation_runs_later_root_after_failure() {
        for runner in ["serial", "threaded"] {
            for mode in [
                SubtaskContinuation::OnParentSuccess,
                SubtaskContinuation::Always,
            ] {
                let settings = Settings::builder()
                    .runner(RunnerConfig::builder().plugin(runner).build())
                    .build();
                let genja = Genja::builder(single_host_inventory())
                    .with_settings(settings)
                    .build()
                    .expect("runner should build");
                let mut tasks = Tasks::new();
                tasks.add_task(FailedTask);
                tasks.add_task(TestTask {
                    name: "second".to_string(),
                });

                let results = genja
                    .run_tasks_with_options(
                        tasks,
                        TaskListRunOptions::new(
                            TaskRunOptions::new(0).with_subtask_continuation(mode),
                        )
                        .with_failure_control(TaskListFailureControl::Continue),
                    )
                    .map(|run| run.into_task_results())
                    .expect("task list should complete");

                assert!(
                    results[0]
                        .host_result("router1")
                        .is_some_and(HostTaskResult::is_failed)
                );
                assert!(
                    results[1]
                        .host_result("router1")
                        .is_some_and(HostTaskResult::is_passed)
                );
            }
        }
    }

    #[test]
    fn failed_root_blocks_only_later_ordinary_roots_on_its_host() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(single_host_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(FailedTask);
            tasks.add_task(TestTask {
                name: "second".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 0)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[0].host_result("router1").unwrap().is_failed());
            assert!(results[1].host_result("router1").unwrap().is_skipped());
            assert_eq!(
                results[1].task_summary().hosts().skipped(),
                1,
                "skipped host should be included in the returned summary"
            );
        }
    }

    #[test]
    fn processor_modified_final_result_blocks_only_the_affected_host() {
        for runner in ["serial", "threaded"] {
            let mut plugins = PluginManager::new();
            plugins.register_plugin(Plugins::Processor(Box::new(FinalOutcomeFailureProcessor)));
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(test_inventory())
                .with_settings(settings)
                .with_plugin_manager(plugins)
                .build()
                .expect("runner should build");
            let mut tasks = Tasks::new();
            tasks.push(
                TaskDefinition::new(TestTask {
                    name: "first".to_string(),
                })
                .with_processor("final-outcome-failure"),
            );
            tasks.add_task(TestTask {
                name: "second".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 0)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[0].host_result("router1").unwrap().is_failed());
            assert!(results[0].host_result("router2").unwrap().is_passed());
            assert!(results[1].host_result("router1").unwrap().is_skipped());
            assert!(results[1].host_result("router2").unwrap().is_passed());
        }
    }

    #[test]
    fn ordinary_skipped_result_does_not_block_later_root() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(single_host_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(SkippedTask);
            tasks.add_task(TestTask {
                name: "after-skip".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 0)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[0].host_result("router1").unwrap().is_skipped());
            assert!(results[1].host_result("router1").unwrap().is_passed());
        }
    }

    #[test]
    fn custom_runner_batch_override_requires_both_continue_controls() {
        let task_calls = Arc::new(AtomicUsize::new(0));
        let batch_calls = Arc::new(AtomicUsize::new(0));
        let mut plugins = PluginManager::new();
        plugins.register_plugin(Plugins::Runner(Box::new(BatchTrackingRunner {
            task_calls: Arc::clone(&task_calls),
            batch_calls: Arc::clone(&batch_calls),
        })));
        let settings = Settings::builder()
            .runner(RunnerConfig::builder().plugin("batch-tracking").build())
            .build();
        let genja = Genja::builder(test_inventory())
            .with_settings(settings)
            .with_plugin_manager(plugins)
            .build()
            .expect("custom runner should build");
        let tasks = || {
            let mut tasks = Tasks::new();
            for name in ["first", "second"] {
                tasks.add_task(TestTask {
                    name: name.to_string(),
                });
            }
            tasks
        };

        let default_results = genja
            .run_tasks(tasks(), 0)
            .map(|run| run.into_task_results())
            .expect("default list should run");
        assert!(
            default_results[1]
                .host_result("router1")
                .unwrap()
                .is_skipped()
        );
        assert!(
            default_results[1]
                .host_result("router2")
                .unwrap()
                .is_passed()
        );
        assert_eq!(batch_calls.load(Ordering::SeqCst), 0);
        assert_eq!(task_calls.load(Ordering::SeqCst), 2);

        let failure_continue = TaskListRunOptions::new(TaskRunOptions::new(0))
            .with_failure_control(TaskListFailureControl::Continue);
        let partial_results = genja
            .run_tasks_with_options(tasks(), failure_continue)
            .map(|run| run.into_task_results())
            .expect("single-control continuation should run per root");
        assert!(
            partial_results[1]
                .host_result("router1")
                .unwrap()
                .is_passed()
        );
        assert_eq!(batch_calls.load(Ordering::SeqCst), 0);
        assert_eq!(task_calls.load(Ordering::SeqCst), 4);

        let both_continue = failure_continue.with_timeout_control(TaskListTimeoutControl::Continue);
        let continued_results = genja
            .run_tasks_with_options(tasks(), both_continue)
            .map(|run| run.into_task_results())
            .expect("batch override should run");
        assert!(
            continued_results[1]
                .host_result("router1")
                .unwrap()
                .is_passed()
        );
        assert_eq!(batch_calls.load(Ordering::SeqCst), 1);
        assert_eq!(task_calls.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn failure_block_is_host_scoped_and_ends_with_the_list_invocation() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(test_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(FailRouterOneTask);
            tasks.add_task(TestTask {
                name: "next".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 0)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[1].host_result("router1").unwrap().is_skipped());
            assert!(results[1].host_result("router2").unwrap().is_passed());

            let later = genja
                .run_task(
                    TestTask {
                        name: "separate invocation".to_string(),
                    },
                    0,
                )
                .map(|run| run.into_task_results().remove(0))
                .expect("separate invocation should complete");
            assert!(later.host_result("router1").unwrap().is_passed());
        }
    }

    #[test]
    fn nested_failure_blocks_ordinary_root_and_passing_recovery_clears_block() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(single_host_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(RecordingTask::parent(
                "parent",
                vec![Arc::new(FailedTask)],
                Arc::new(Mutex::new(Vec::new())),
            ));
            tasks.add_task(TestTask {
                name: "blocked".to_string(),
            });
            tasks.add_recovery_task(TestTask {
                name: "recovery".to_string(),
            });
            tasks.add_task(TestTask {
                name: "resumed".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 1)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[0].host_result("router1").unwrap().is_passed());
            assert!(
                results[0]
                    .sub_task("failed-task")
                    .unwrap()
                    .host_result("router1")
                    .unwrap()
                    .is_failed()
            );
            assert!(results[1].host_result("router1").unwrap().is_skipped());
            assert!(results[2].host_result("router1").unwrap().is_passed());
            assert!(results[3].host_result("router1").unwrap().is_passed());
        }
    }

    #[test]
    fn failed_recovery_leaves_host_blocked() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(single_host_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(FailedTask);
            tasks.add_recovery_task(FailedTask);
            tasks.add_task(TestTask {
                name: "still-blocked".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 0)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[1].host_result("router1").unwrap().is_failed());
            assert!(results[2].host_result("router1").unwrap().is_skipped());
        }
    }

    #[test]
    fn skipped_recovery_descendant_does_not_clear_failure_block() {
        for runner in ["serial", "threaded"] {
            let genja = Genja::from_inventory(single_host_inventory())
                .with_runner(runner)
                .expect("runner should be available");
            let mut tasks = Tasks::new();
            tasks.add_task(FailedTask);
            tasks.add_recovery_task(RecordingTask::parent(
                "recovery",
                vec![Arc::new(SkippedTask)],
                Arc::new(Mutex::new(Vec::new())),
            ));
            tasks.add_task(TestTask {
                name: "still-blocked".to_string(),
            });

            let results = genja
                .run_tasks(tasks, 1)
                .map(|run| run.into_task_results())
                .expect("list should complete");
            assert!(results[1].host_result("router1").unwrap().is_passed());
            assert!(
                results[1]
                    .sub_task("skipped-task")
                    .unwrap()
                    .host_result("router1")
                    .unwrap()
                    .is_skipped()
            );
            assert!(results[2].host_result("router1").unwrap().is_skipped());
        }
    }

    #[test]
    fn timed_out_host_skips_ordinary_roots_until_recovery_passes() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let skipped_calls = Arc::new(AtomicUsize::new(0));
            let recovery_calls = Arc::new(AtomicUsize::new(0));
            let resumed_calls = Arc::new(AtomicUsize::new(0));
            let mut tasks = Tasks::new();
            tasks.add_task(DeadlineListTask {
                name: "first",
                delay: Duration::from_millis(80),
                calls: Arc::new(AtomicUsize::new(0)),
            });
            tasks.add_task(DeadlineListTask {
                name: "skipped",
                delay: Duration::ZERO,
                calls: Arc::clone(&skipped_calls),
            });
            tasks.add_recovery_task(DeadlineListTask {
                name: "recovery",
                delay: Duration::ZERO,
                calls: Arc::clone(&recovery_calls),
            });
            tasks.add_task(DeadlineListTask {
                name: "resumed",
                delay: Duration::ZERO,
                calls: Arc::clone(&resumed_calls),
            });
            let options = TaskListRunOptions::new(
                TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(20)),
            );

            let results = genja
                .run_tasks_with_options(tasks, options)
                .map(|run| run.into_task_results())
                .expect("list should return timeout, skip, and recovery results");
            assert_eq!(
                options.timeout_control(),
                TaskListTimeoutControl::SkipRemainingForHost
            );
            assert!(matches!(
                results[0]
                    .host_result("router1")
                    .and_then(HostTaskResult::failure)
                    .map(TaskFailure::kind),
                Some(TaskFailureKind::Timeout)
            ));
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_skipped)
            );
            assert!(results[2].host_result("router1").unwrap().is_passed());
            assert!(results[3].host_result("router1").unwrap().is_passed());
            assert_eq!(skipped_calls.load(Ordering::SeqCst), 0);
            assert_eq!(recovery_calls.load(Ordering::SeqCst), 1);
            assert_eq!(resumed_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn result_tree_matching_uses_finalized_nested_results_per_host() {
        let mut root = TaskResults::new("root");
        root.insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
        root.insert_host_result("router2", HostTaskResult::passed(TaskSuccess::new()));
        root.insert_host_result(
            "router3",
            HostTaskResult::skipped_with_reason("task_skipped"),
        );

        let mut child = TaskResults::new("child");
        child.insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
        child.insert_host_result("router2", HostTaskResult::passed(TaskSuccess::new()));
        let mut grandchild = TaskResults::new("grandchild");
        grandchild.insert_host_result(
            "router1",
            HostTaskResult::failed(TaskFailure::new(std::io::Error::other("failed"))),
        );
        grandchild.insert_host_result(
            "router2",
            HostTaskResult::passed_with_warnings(TaskSuccess::new()),
        );
        child.insert_sub_task("grandchild", grandchild);
        root.insert_sub_task("child", child);

        let mut failed = HashSet::new();
        collect_matching_hosts_in_tree(&root, &mut failed, &HostTaskResult::is_failed);
        assert_eq!(failed, HashSet::from(["router1".to_string()]));

        root.sub_task_mut("child")
            .expect("child should exist")
            .sub_task_mut("grandchild")
            .expect("grandchild should exist")
            .insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
        root.insert_host_result(
            "router2",
            HostTaskResult::failed(TaskFailure::new(std::io::Error::other("processor failure"))),
        );

        let mut failed_after_changes = HashSet::new();
        collect_matching_hosts_in_tree(
            &root,
            &mut failed_after_changes,
            &HostTaskResult::is_failed,
        );
        assert_eq!(failed_after_changes, HashSet::from(["router2".to_string()]));
    }

    #[test]
    fn list_timeout_control_skips_after_nested_subtask_expiry() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(single_host_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let second_calls = Arc::new(AtomicUsize::new(0));
            let mut tasks = Tasks::new();
            tasks.add_task(DeadlineParentTask {
                child: Arc::new(DeadlineListTask {
                    name: "child",
                    delay: Duration::from_millis(80),
                    calls: Arc::new(AtomicUsize::new(0)),
                }),
            });
            tasks.add_task(DeadlineListTask {
                name: "second",
                delay: Duration::ZERO,
                calls: Arc::clone(&second_calls),
            });
            let options = TaskListRunOptions::new(
                TaskRunOptions::new(1).with_task_timeout(Duration::from_millis(20)),
            )
            .with_timeout_control(TaskListTimeoutControl::SkipRemainingForHost);

            let results = genja
                .run_tasks_with_options(tasks, options)
                .map(|run| run.into_task_results())
                .expect("nested timeout should skip the later root");
            assert!(
                results[0]
                    .sub_task("child")
                    .and_then(|child| child.host_result("router1"))
                    .and_then(HostTaskResult::failure)
                    .is_some_and(|failure| matches!(failure.kind(), TaskFailureKind::Timeout))
            );
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_skipped)
            );
            assert_eq!(second_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn list_timeout_control_only_skips_the_timed_out_host() {
        for runner in ["serial", "threaded"] {
            let settings = Settings::builder()
                .runner(RunnerConfig::builder().plugin(runner).build())
                .build();
            let genja = Genja::builder(test_inventory())
                .with_settings(settings)
                .build()
                .expect("runner should build");
            let second_calls = Arc::new(AtomicUsize::new(0));
            let mut tasks = Tasks::new();
            tasks.add_task(HostSpecificDeadlineTask);
            tasks.add_task(DeadlineListTask {
                name: "second",
                delay: Duration::ZERO,
                calls: Arc::clone(&second_calls),
            });
            let options = TaskListRunOptions::new(
                TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(20)),
            )
            .with_timeout_control(TaskListTimeoutControl::SkipRemainingForHost);

            let results = genja
                .run_tasks_with_options(tasks, options)
                .map(|run| run.into_task_results())
                .expect("only the timed-out host should be skipped");
            assert!(
                results[0]
                    .host_result("router1")
                    .and_then(HostTaskResult::failure)
                    .is_some_and(|failure| matches!(failure.kind(), TaskFailureKind::Timeout))
            );
            assert!(
                results[0]
                    .host_result("router2")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert!(
                results[1]
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_skipped)
            );
            assert!(
                results[1]
                    .host_result("router2")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert_eq!(second_calls.load(Ordering::SeqCst), 1);
        }
    }
}

/// Builder for constructing `Genja` instances with required inventory.
///
/// This builder provides a fluent interface for creating `Genja` objects with
/// a preloaded inventory and optional settings or plugin manager.
///
/// # Required Fields
///
/// * `inventory` - Must be provided via `new(inventory)`
///
/// # Optional Fields
///
/// * `settings` - Defaults to `Settings::default()`
/// * `plugin_manager` - Defaults to auto-loaded plugins
///
/// # Examples
///
/// ## Basic Usage
///
/// ```
/// use genja::Genja;
/// use genja_core::inventory::{Inventory, Hosts, Host, BaseBuilderHost};
///
/// let mut hosts = Hosts::new();
/// hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
/// let inventory = Inventory::builder().hosts(hosts).build();
///
/// let genja = Genja::builder(inventory)
///     .build()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// ## With Custom Settings
///
/// ```no_run
/// use genja::Genja;
/// use genja_core::{Settings, inventory::{Inventory, Hosts}};
///
/// let inventory = Inventory::builder().hosts(Hosts::new()).build();
/// let settings = Settings::from_file("config.yaml")?;
///
/// let genja = Genja::builder(inventory)
///     .with_settings(settings)
///     .build()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// ## With Custom Plugin Manager
///
/// ```
/// use genja::Genja;
/// use genja_core::inventory::{Inventory, Hosts};
/// use genja_plugin_manager::PluginManager;
///
/// let inventory = Inventory::builder().hosts(Hosts::new()).build();
/// let mut plugin_manager = PluginManager::new();
/// // ... register custom plugins
///
/// let genja = Genja::builder(inventory)
///     .with_plugin_manager(plugin_manager)
///     .build()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```

#[derive(Debug)]
pub struct GenjaBuilder {
    inventory: Inventory,
    settings: Option<Settings>,
    plugin_manager: Option<PluginManager>,
}

impl GenjaBuilder {
    pub fn new(inventory: Inventory) -> Self {
        Self {
            inventory,
            settings: None,
            plugin_manager: None,
        }
    }

    pub fn with_settings(mut self, settings: Settings) -> Self {
        self.settings = Some(settings);
        self
    }

    pub fn with_plugin_manager(mut self, plugin_manager: PluginManager) -> Self {
        self.plugin_manager = Some(plugin_manager);
        self
    }

    /// Builds a `Genja` instance from the configured builder state.
    ///
    /// Applies optional settings, initializes or loads plugins, and loads the
    /// required inventory into the resulting `Genja`.
    ///
    /// # Errors
    ///
    /// Returns `Err(GenjaError::PluginLoad)` if plugin discovery or dynamic plugin
    /// loading fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use genja::GenjaBuilder;
    /// use genja_core::inventory::{Inventory, Hosts};
    ///
    /// let inventory = Inventory::builder()
    ///     .hosts(Hosts::new())
    ///     .build();
    ///
    /// let genja = GenjaBuilder::new(inventory)
    ///     .build()
    ///     .expect("failed to build Genja");
    /// ```
    pub fn build(self) -> Result<Genja, GenjaError> {
        let mut genja = Genja::new();

        if let Some(settings) = self.settings {
            genja.set_settings(settings);
        }

        if let Some(plugin_manager) = self.plugin_manager {
            let mut merged_plugins = crate::plugins::built_in_plugin_manager();
            merged_plugins.merge(plugin_manager);
            genja.plugins = Arc::new(merged_plugins);
            genja.plugins_loaded = true;
        } else {
            genja.load_plugins()?;
        }

        genja.load_inventory(self.inventory);
        genja.configure_connection_retention()?;
        Ok(genja)
    }
}
