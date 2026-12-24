//! Task execution framework for Genja.
//!
//! This module provides the core task execution infrastructure for Genja, enabling
//! structured task definition, execution, and result tracking across multiple hosts.
//! It defines traits, types, and utilities for building task-based automation workflows
//! with support for nested sub-tasks, rich result metadata, and flexible error handling.
//!
//! # Overview
//!
//! The task system is built around several key concepts:
//!
//! - **Task Definition**: Tasks implement the [`Task`] trait, which combines metadata
//!   ([`TaskInfo`]) with execution logic and optional sub-tasks.
//! - **Task Collections**: [`Tasks`] stores an ordered list of root
//!   [`TaskDefinition`] values. Each root task may own its own sub-task tree, so a
//!   `Tasks` value represents a forest of task trees.
//! - **Task Execution**: Tasks execute against hosts and return [`HostTaskResult`]
//!   values with a semantic [`HostTaskOutcome`] and separate [`HostExecutionMetadata`].
//! - **Result Tracking**: The [`TaskResults`] structure maintains a hierarchical tree
//!   of execution results for tasks and their sub-tasks across all hosts.
//!   High-level invocations return [`RunResults`] with ordered root trees and one
//!   separate cleanup report. [`RunError`] retains this wrapper and the original
//!   execution error when execution or required cleanup fails.
//!   [`RunResults::cleanup_summary`] counts instance dispositions and
//!   [`RunResults::cleanup_details`] borrows their final evidence.
//!   [`ResultOutcome`] and [`ResultScope`] describe outcome-based host selection
//!   without changing execution eligibility or cleanup state.
//! - **Rich Metadata**: Tasks can attach detailed metadata including per-host execution
//!   timing, retry state, warnings, messages, diffs, and custom data to their results.
//!   Optional `execution_metadata.connection` summaries retain initial connection
//!   attempts, cache reuse, recovery, and cleanup observations after success or failure.
//!   Existing top-level attempt fields count task execution only.
//! - **Managed Connections**: Task contexts expose revocable connection handles.
//!   Task-host leases span checks and retries; command guards serialize operations
//!   and retain admitted usage independently of task authorization. Blocking and
//!   Python work remain tracked when they outlive a dropped Rust waiter.
//!   Managed resolver admission guards also track connection-free task work;
//!   queued task trees skip after shutdown and retry waits observe the shared stop.
//!   Shared [`ConnectionCloseHandle`] observations distinguish pending cleanup,
//!   backend errors, and successful closure without replacing execution failures.
//! - **Retry Policies**: [`TaskRetryPolicy`] receives a read-only
//!   [`TaskRetryContext`] and returns a [`TaskRetryDecision`]. Built-in
//!   [`NoRetry`], [`FixedRetry`], and [`ExponentialRetry`] implementations
//!   provide standard algorithms; the runtime retains retry safety checks
//!   and task-host attempt accounting.
//! - **Task Timeouts**: [`TaskRunOptions`] and task metadata can select a
//!   per-task, per-host deadline. One monotonic budget covers connection setup,
//!   attempts, retry waits, and verification; expiry records a host-scoped
//!   [`TaskFailureKind::Timeout`] without resetting the budget for retries.
//!   Async language bridges can use [`AsyncWorkState`] to distinguish a dropped
//!   Rust waiter from observed completion of independently scheduled work.
//! - **Subtask Continuation**: [`TaskRunOptions`] carries a
//!   [`SubtaskContinuation`] choice for each parent-subtask boundary. Its default
//!   is [`SubtaskContinuation::OnParentSuccess`].
//! - **Summaries and Serialization**: Task results can be aggregated with
//!   [`TaskResults::host_summary`] and [`TaskResults::task_summary`], then exported in
//!   either human-readable or raw JSON forms.
//! - **Execution Logging**: Task execution emits structured log events for task start,
//!   skip, failure, and finish states, including per-host duration information.
//!
//! # Task Lifecycle
//! The following diagram illustrates the complete task execution flow:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────────────┐
//! │                          Task Execution Flow                            │
//! └─────────────────────────────────────────────────────────────────────────┘
//!
//! 1. Task Definition
//!    ┌──────────────┐
//!    │ User defines │
//!    │ Task struct  │──────┐
//!    └──────────────┘      │
//!                          │ implements Task trait
//!                          ▼
//!                   ┌─────────────┐
//!                   │ Task trait  │
//!                   │ - TaskInfo  │
//!                   │ - sub_tasks │
//!                   │ - start()   │
//!                   └─────────────┘
//!
//! 2. Task Wrapping
//!    ┌──────────────────┐
//!    │ TaskDefinition   │
//!    │ wraps Task impl  │
//!    └──────────────────┘
//!           │
//!           │ provides polymorphic interface
//!           ▼
//!
//! 3. Task Execution (via Runner Plugin)
//!    ┌─────────────────────────────────────────────────────────────┐
//!    │ Runner Plugin (e.g., ThreadedRunner, SerialRunner)          │
//!    │                                                             │
//!    │  For each task result tree:                                 │
//!    │    ┌──────────────────────────────────────────────┐         │
//!    │    │ 1. Resolve selected PluginProcessor values   │         │
//!    │    │    - From TaskInfo::processor_names()        │         │
//!    │    │    - Via TaskProcessorResolver               │         │
//!    │    └──────────────────────────────────────────────┘         │
//!    │                      │                                      │
//!    │                      ▼                                      │
//!    │    ┌──────────────────────────────────────────────┐         │
//!    │    │ 2. PluginProcessor hook: on_task_start       │         │
//!    │    │    - Runs before host results are collected  │         │
//!    │    │    - Can initialize or modify TaskResults    │         │
//!    │    └──────────────────────────────────────────────┘         │
//!    │                      │                                      │
//!    │                      ▼                                      │
//!    │    ┌──────────────────────────────────────────────┐         │
//!    │    │ 3. For each host in inventory                │         │
//!    │    │                                              │         │
//!    │    │    PluginProcessor hook:                     │         │
//!    │    │      on_instance_start                       │         │
//!    │    │      - Receives task, parent, depth, host    │         │
//!    │    │                                              │         │
//!    │    │    Execute task.start(...)                   │         │
//!    │    │      - Record start timestamp                │         │
//!    │    │      - Optionally open task-scoped           │         │
//!    │    │        connection via TaskConnectionResolver │         │
//!    │    │      - Call task implementation              │         │
//!    │    │      - Record finish timestamp               │         │
//!    │    │                                              │         │
//!    │    │    Capture Result                            │         │
//!    │    │      - Success, failure, or skip             │         │
//!    │    │                                              │         │
//!    │    │    PluginProcessor hook:                     │         │
//!    │    │      on_instance_finish                      │         │
//!    │    │      - Can inspect or mutate HostTaskResult  │         │
//!    │    │                                              │         │
//!    │    │    Process sub-tasks, if any                 │         │
//!    │    │      - Each sub-task selects own processors  │         │
//!    │    │      - Recursively execute sub_tasks()       │         │
//!    │    └──────────────────────────────────────────────┘         │
//!    │                      │                                      │
//!    │                      ▼                                      │
//!    │    ┌──────────────────────────────────────────────┐         │
//!    │    │ 4. PluginProcessor hook: on_task_finish      │         │
//!    │    │    - Runs after host results are collected   │         │
//!    │    │    - Can finalize or modify TaskResults      │         │
//!    │    └──────────────────────────────────────────────┘         │
//!    └─────────────────────────────────────────────────────────────┘
//!
//! 4. Result Collection
//!    ┌──────────────────────────────────────────────────────────┐
//!    │ TaskResults (per task)                                   │
//!    │                                                          │
//!    │  ┌───────────────────────────────────────────┐           │
//!    │  │ Host Results (Map<hostname, result>)      │           │
//!    │  │  - router1 → {outcome: Passed,  metadata} │           │
//!    │  │  - router2 → {outcome: Failed,  metadata} │           │
//!    │  │  - router3 → {outcome: Skipped, metadata} │           │
//!    │  └───────────────────────────────────────────┘           │
//!    │                                                          │
//!    │  ┌───────────────────────────────────────────┐           │
//!    │  │ Sub-task Results (Map<name, TaskResults>) │           │
//!    │  │  - "validate" → TaskResults               │           │
//!    │  │  - "deploy" → TaskResults                 │           │
//!    │  └───────────────────────────────────────────┘           │
//!    │                                                          │
//!    │  ┌─────────────────────────────────────────┐             │
//!    │  │ Execution Timing                        │             │
//!    │  │  - started_at: SystemTime               │             │
//!    │  │  - finished_at: SystemTime              │             │
//!    │  │  - duration: calculated from timestamps │             │
//!    │  └─────────────────────────────────────────┘             │
//!    └──────────────────────────────────────────────────────────┘
//!
//! 5. Result Aggregation
//!    ┌────────────────────────────────────────────────────────┐
//!    │ Final TaskResults tree                                 │
//!    │                                                        │
//!    │  root_task                                             │
//!    │  ├── host_results: {router1, router2, router3}         │
//!    │  ├── timing: {started_at, finished_at, duration}       │
//!    │  └── sub_tasks:                                        │
//!    │      ├── validate                                      │
//!    │      │   ├── host_results: {...}                       │
//!    │      │   └── timing: {...}                             │
//!    │      └── deploy                                        │
//!    │          ├── host_results: {...}                       │
//!    │          ├── timing: {...}                             │
//!    │          └── sub_tasks:                                │
//!    │              └── verify                                │
//!    │                  ├── host_results: {...}               │
//!    │                  └── timing: {...}                     │
//!    └────────────────────────────────────────────────────────┘
//! ```
//!
//! ## Key Lifecycle Stages
//!
//! 1. **Definition**: A task struct implements the `Task` trait, providing metadata
//!    (name, plugin), execution logic (`start()`), and optional sub-tasks.
//!
//! 2. **Wrapping**: The task is wrapped in a `TaskDefinition` for polymorphic handling,
//!    allowing heterogeneous collections of tasks to be stored and executed uniformly.
//!
//! 3. **Execution**: A runner plugin (e.g., `ThreadedRunner`, `SerialRunner`) orchestrates
//!    task execution across selected hosts:
//!    - Optionally resolves a task-scoped connection via [`TaskConnectionResolver`]
//!    - Calls [`Task::start`] for each host with a [`TaskRuntimeContext`]
//!    - Records execution metadata (start, finish, duration, retry state)
//!    - Captures semantic outcomes (success, failure, or skip)
//!    - Recursively processes sub-tasks up to `max_depth`
//!
//! 4. **Result Collection**: Each host produces a `HostTaskResult` that is stored in
//!    the task's `TaskResults` structure. Sub-tasks create nested `TaskResults` nodes,
//!    forming a tree structure that mirrors the task hierarchy.
//!
//! 5. **Aggregation**: Results are collected into a `TaskResults` tree that provides:
//!    - Per-host outcomes for each task
//!    - Execution timing at each level
//!    - Nested sub-task results
//!    - Summary statistics and status
//!
//! # Core Traits
//!
//! ## [`Task`]
//!
//! The primary trait that all tasks must implement. It combines [`TaskInfo`] for
//! metadata with execution methods and optional hierarchical sub-task structures.
//!
//! In the common workflow, the [`genja_task`](crate::genja_task) attribute macro
//! generates both [`TaskInfo`] and [`Task`] for you from an inherent `impl` block.
//! If you call generated metadata methods such as `name()` or
//! `connection_plugin_name()` directly, import [`TaskInfo`] so those trait methods
//! are in scope.
//!
//! Static task metadata can also include retry overrides. The
//! [`genja_task`](crate::genja_task) macro accepts grouped retry metadata with
//! `retry(allow = true, max_attempts = 3, delay_ms = 500)`, then exposes it
//! through [`TaskInfo::retry_config`] as a [`TaskRetryConfig`]. These settings
//! control retry policy only. A retry still requires the task to return a
//! failed [`HostTaskResult`] whose [`TaskFailure`] is explicitly marked
//! retryable. `delay_ms` is a fixed local delay before retry attempts.
//!
//! ```rust
//! use genja_core::inventory::Host;
//! use genja_core::task::{
//!     HostTaskResult, Task, TaskInfo, TaskRuntimeContext, TaskSuccess,
//! };
//! use genja_core::genja_task;
//!
//! #[derive(Default)]
//! struct DeployTask {
//!     options: Option<serde_json::Value>,
//!     config_file: String,
//! }
//!
//! #[genja_task(
//!     name = "deploy",
//!     connection_plugin_name = "ssh",
//!     retry(
//!         allow = true,
//!         max_attempts = 3,
//!         delay_ms = 500
//!     )
//! )]
//! impl DeployTask {
//!     async fn start_async(
//!         &self,
//!         _host: &Host,
//!         _context: &TaskRuntimeContext,
//!     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
//!         Ok(HostTaskResult::passed(
//!             TaskSuccess::new()
//!                 .with_changed(true)
//!                 .with_summary("Configuration deployed successfully")
//!         ))
//!     }
//! }
//!
//! let task = DeployTask {
//!     options: None,
//!     config_file: "router.conf".to_string()
//! };
//!
//! assert_eq!(task.name(), "deploy");
//! assert_eq!(task.connection_plugin_name(), Some("ssh"));
//! ```
//!
//! ## [`TaskInfo`]
//!
//! Provides metadata about a task including its name, associated plugin, connection
//! requirements, retry overrides, and optional configuration. This trait is typically
//! auto-implemented by the [`genja_task`](crate::genja_task) attribute macro.
//! Static metadata comes from macro arguments such as `name`,
//! `connection_plugin_name`, `processors`, and `retry(...)`, while dynamic
//! metadata can be provided through helper methods such as `options()`.
//! Task retry metadata is exposed as
//! [`TaskRetryConfig`] through [`TaskInfo::retry_config`].
//!
//! ## [`TaskRetryConfig`]
//!
//! [`TaskRetryConfig`] groups task retry metadata fields:
//!
//! - `allow`: optional explicit retry authorization.
//! - `max_attempts`: optional total attempt count, including the first attempt.
//! - `delay_ms`: optional fixed delay in milliseconds between retry attempts.
//!
//! Missing fields are resolved by the runner policy. Built-in defaults are
//! `allow = false`, `max_attempts = 1`, and `delay_ms = 0`; `max_attempts`
//! resolves to at least `1`. Task retry metadata overrides runner retry
//! defaults field by field.
//!
//! ## Task Processors
//!
//! [`TaskProcessor`] provides lifecycle hooks for processing task results without
//! changing the task's execution implementation. A task selects processors by name,
//! and the runtime resolves those names through a [`TaskProcessorResolver`]. In the
//! full Genja runtime, the plugin manager implements the resolver, so invalid
//! processor names fail with `GenjaError::PluginNotFound`.
//!
//! Processors can be selected in three ways:
//!
//! ```rust
//! use genja_core::inventory::Host;
//! use genja_core::task::{
//!     HostTaskResult, Task, TaskDefinition, TaskRuntimeContext, TaskSuccess,
//! };
//! use genja_core::genja_task;
//!
//! #[derive(Default)]
//! struct AttributeTask;
//!
//! #[derive(Default)]
//! struct FieldTask {
//!     processor_names: Vec<String>,
//! }
//!
//! #[genja_task(name = "attribute", processors = ["audit"])]
//! impl AttributeTask {
//!     async fn start_async(
//!         &self,
//!         _host: &Host,
//!         _context: &TaskRuntimeContext,
//!     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
//!         Ok(HostTaskResult::passed(TaskSuccess::new()))
//!     }
//! }
//!
//! #[genja_task(name = "field")]
//! impl FieldTask {
//!     async fn start_async(
//!         &self,
//!         _host: &Host,
//!         _context: &TaskRuntimeContext,
//!     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
//!         Ok(HostTaskResult::passed(TaskSuccess::new()))
//!     }
//!
//!     fn processor_names(&self) -> Vec<&str> {
//!         self.processor_names.iter().map(String::as_str).collect()
//!     }
//! }
//!
//! let _attribute_task = AttributeTask;
//! let _field_task = FieldTask {
//!     processor_names: vec!["audit".to_string()],
//! };
//!
//! let _root_override = TaskDefinition::new(AttributeTask)
//!     .with_processor("metrics");
//! ```
//!
//! Processor selection is per task. Sub-tasks do not inherit their parent's
//! processor list unless the sub-task itself returns the same processor names.
//!
//! ## Sub Tasks
//!
//! Tasks can define sub-tasks that execute after the parent task completes.
//! Sub-tasks receive their own runtime context and execution depth when they
//! run. Implement `fn sub_tasks(&self) -> Vec<Arc<dyn Task>>` inside a
//! `#[genja_task(...)]` impl block when a task needs child tasks.
//!
//! # Behavioral Rules
//!
//! The execution model is intentionally simple and deterministic:
//!
//! - The parent task's execution method runs before any of its sub-tasks.
//! - The parent task's [`HostTaskResult`] is inserted into [`TaskResults`] before
//!   sub-task execution begins.
//! - Sub-tasks run in the order returned by [`Task::sub_tasks()`].
//! - Each host is executed independently. When running a single task, the full task
//!   tree is executed once per selected host.
//! - [`Tasks`] preserves insertion order for root tasks. Runners execute each root
//!   task definition in that order unless a runner explicitly documents a different
//!   scheduling policy, and each returned [`TaskResults`] entry corresponds to the
//!   root task at the same position.
//! - Sub-task results are grouped by sub-task name. The `TaskResults` node for a
//!   given sub-task contains per-host results accumulated across all hosts.
//! - The framework does not automatically skip sub-tasks when a parent fails or is
//!   skipped. If you want that behavior, return a [`HostTaskResult`] with
//!   [`HostTaskOutcome::Skipped`] from the sub-task or encode the condition in the task
//!   itself.
//! - Processor hooks run only for tasks that selected processor names. The root
//!   task can also be given processor names through [`TaskDefinition::with_processor`]
//!   or [`TaskDefinition::with_processors`].
//! - For a task result tree, processor order is:
//!   `on_task_start`, then for each selected host `on_instance_start`,
//!   [`Task::start`], `on_instance_finish`, then any sub-task trees, then
//!   `on_task_finish`.
//! - Dry-run is requested through [`TaskRunOptions`]. When dry-run is enabled,
//!   the runtime opens declared task connections, then calls [`Task::dry_run`]
//!   or [`Task::dry_run_async`] instead of [`Task::start`] or
//!   [`Task::start_async`].
//! - If processor name resolution fails, execution returns
//!   `GenjaError::PluginNotFound`. If a processor hook returns an error, execution
//!   stops and propagates that error.
//! - `max_depth` is checked using `depth > max_depth`. This means `max_depth = 0`
//!   still allows the root task at depth `0`, but rejects all sub-tasks at depth `1`.
//! - Exceeding `max_depth` records a failed [`HostTaskResult`] with
//!   [`HostTaskOutcome::Failed`] for the host at that task node instead of returning an
//!   outer execution error.
//! - If [`Task::start`] returns [`TaskError`], the framework captures it as a
//!   [`TaskFailure`] and stores it inside a [`HostTaskResult`] together with host-level
//!   execution metadata.
//!
//! # Task Results
//!
//! ## [`HostTaskResult`]
//!
//! Represents the result of executing a task on a single host.
//!
//! [`HostTaskResult`] combines:
//!
//! - A semantic [`HostTaskOutcome`] of passed, failed, or skipped
//! - Host-level [`HostExecutionMetadata`] for timing and retry state
//!
//! ```rust
//! use genja_core::task::{
//!     HostTaskOutcome, HostTaskResult, TaskFailure, TaskFailureKind, TaskSuccess,
//! };
//! use serde_json::json;
//!
//! // Success with semantic task data.
//! let success = HostTaskResult::passed(
//!     TaskSuccess::new()
//!         .with_result(json!({"status": "deployed"}))
//!         .with_changed(true)
//!         .with_diff("+ new_config_line")
//! );
//! assert!(matches!(success.outcome(), HostTaskOutcome::Passed(_)));
//!
//! // Failure with classification and retry hint.
//! let failure = HostTaskResult::failed(
//!     TaskFailure::new(std::io::Error::new(
//!         std::io::ErrorKind::ConnectionRefused,
//!         "connection refused"
//!     ))
//!     .with_kind(TaskFailureKind::Connection)
//!     .with_retryable(true)
//! );
//! assert!(matches!(failure.outcome(), HostTaskOutcome::Failed(_)));
//!
//! // Skipped with reason.
//! let skipped = HostTaskResult::skipped_with_reason("parent_failed");
//! assert!(matches!(skipped.outcome(), HostTaskOutcome::Skipped(_)));
//!
//! // Execution timing and retry counts live outside the outcome payload.
//! assert_eq!(success.execution_metadata().attempts(), 1);
//! ```
//!
//! ## [`TaskResults`]
//!
//! A hierarchical structure that stores execution results for a task and all its
//! sub-tasks across multiple hosts. It provides methods for querying results,
//! tracking success/failure counts, computing summaries, serializing output, and
//! navigating the task tree.
//!
//! ```rust
//! use genja_core::task::{TaskResults, HostTaskResult, TaskSuccess};
//!
//! let mut results = TaskResults::new("deploy")
//!     .with_summary("Deployment completed");
//!
//! results.insert_host_result(
//!     "router1",
//!     HostTaskResult::passed(TaskSuccess::new().with_changed(true))
//! );
//!
//! results.insert_host_result(
//!     "router2",
//!     HostTaskResult::skipped_with_reason("maintenance_mode")
//! );
//!
//! // Query results
//! assert_eq!(results.passed_hosts().len(), 1);
//! assert!(results.host_result("router1").unwrap().is_passed());
//! assert!(results.host_result("router2").unwrap().is_skipped());
//! ```
//!
//! In addition to raw host and sub-task access, [`TaskResults`] supports:
//!
//! - aggregate host counts via [`TaskResults::host_summary`]
//! - recursive task-tree summaries via [`TaskResults::task_summary`]
//! - human-readable JSON via [`TaskResults::to_json_string`] and
//!   [`TaskResults::to_pretty_json_string`]
//! - raw serde JSON via [`TaskResults::to_raw_json_string`] and
//!   [`TaskResults::to_raw_pretty_json_string`]
//!
//! Human-readable results use snake_case outcome keys such as `passed` and
//! `failed`; raw serde results retain Rust variants such as `Passed` and `Failed`.
//!
//! # Task Metadata
//!
//! ## [`TaskSuccess`]
//!
//! Contains rich metadata about successful task execution:
//!
//! - **result**: Structured data returned by the task (JSON)
//! - **changed**: Whether the task modified the target system
//! - **diff**: Text representation of changes made
//! - **summary**: Human-readable summary of execution
//! - **warnings**: Non-fatal issues encountered
//! - **messages**: Structured log messages with levels and codes
//! - **metadata**: Additional custom data
//! - **timing**: Start time, finish time, and duration
//!
//! ## [`TaskFailure`]
//!
//! Contains detailed error information for failed tasks:
//!
//! - **error**: The underlying error that caused the failure
//! - **kind**: Classification of the failure ([`TaskFailureKind`])
//! - **retryable**: Whether the operation can be retried
//! - **details**: Additional context about the failure (JSON)
//! - **warnings**: Non-fatal issues that preceded the failure
//! - **messages**: Structured log messages
//!
//! ## [`TaskSkip`]
//!
//! Contains information about why a task was skipped:
//!
//! - **reason**: Machine-readable skip reason
//! - **message**: Human-readable explanation
//!
//! # Failure Classification
//!
//! The [`TaskFailureKind`] enum categorizes failures to enable appropriate error
//! handling and retry logic:
//!
//! - **Connection**: Network or connectivity issues (often retryable)
//! - **Authentication**: Credential or permission problems
//! - **Validation**: Invalid input or configuration
//! - **Timeout**: Operation exceeded time limit (often retryable)
//! - **Command**: Remote command execution failed
//! - **Unsupported**: Operation not supported by target
//! - **Internal**: Genja/framework implementation error
//! - **External**: Error returned from a task, plugin, or external dependency
//!
//! # Message System
//!
//! Tasks can emit structured messages during execution using [`TaskMessage`]:
//!
//! ```rust
//! use genja_core::task::{TaskMessage, MessageLevel};
//! use std::time::SystemTime;
//!
//! let message = TaskMessage::new(MessageLevel::Warning, "High latency detected")
//!     .with_code("latency_warn")
//!     .with_timestamp(SystemTime::now());
//! ```
//!
//! Message levels include:
//! - **Info**: Informational messages
//! - **Warning**: Non-fatal issues
//! - **Error**: Error details
//! - **Debug**: Debugging information
//!
//! The task framework itself also emits log records through the `log` crate during
//! execution, including task start, skip, failure, and finish events with host and
//! duration context.
//!
//! # Task Execution
//!
//! ## [`TaskDefinition`]
//!
//! A wrapper around task implementations that provides execution control and
//! enforces the task execution flow. It handles recursive sub-task execution
//! with depth limiting to prevent infinite recursion.
//!
//! ```rust
//! use genja_core::inventory::{BaseBuilderHost, Host};
//! use genja_core::genja_task;
//! use genja_core::task::{
//!     HostTaskResult, Task, TaskDefinition, TaskResults, TaskRuntimeContext, TaskSuccess,
//! };
//! use tokio::runtime::Builder;
//!
//! #[derive(Default)]
//! struct DeployTask;
//!
//! #[genja_task(name = "deploy", connection_plugin_name = "ssh")]
//! impl DeployTask {
//!     async fn start_async(
//!         &self,
//!         _host: &Host,
//!         _context: &TaskRuntimeContext,
//!     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
//!         Ok(HostTaskResult::passed(
//!             TaskSuccess::new().with_summary("deploy complete"),
//!         ))
//!     }
//! }
//!
//! let task = TaskDefinition::new(DeployTask);
//! let host = Host::builder().hostname("router1").build();
//! let mut results = TaskResults::new("deploy");
//!
//! let runtime = Builder::new_current_thread().enable_all().build().unwrap();
//! runtime
//!     .block_on(task.start("router1", &host, &mut results, 1))
//!     .expect("task execution should succeed");
//!
//! assert!(results.host_result("router1").unwrap().is_passed());
//! ```
//!
//! ## [`Tasks`]
//!
//! A collection type for managing an ordered list of root task definitions.
//! Each root task may have its own nested sub-task tree. Runtime runners execute
//! the list as a forest of task trees and return results in the same root order.
//!
//! ```rust
//! use genja_core::inventory::Host;
//! use genja_core::genja_task;
//! use genja_core::task::{HostTaskResult, Task, TaskRuntimeContext, TaskSuccess, Tasks};
//!
//! struct WorkflowTask {
//!     name: &'static str,
//! }
//!
//! #[genja_task(name = "workflow")]
//! impl WorkflowTask {
//!     async fn start_async(
//!         &self,
//!         _host: &Host,
//!         _context: &TaskRuntimeContext,
//!     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
//!         Ok(HostTaskResult::passed(TaskSuccess::new()))
//!     }
//!
//!     fn options(&self) -> Option<&serde_json::Value> {
//!         None
//!     }
//! }
//!
//! let mut tasks = Tasks::new();
//! tasks.add_task(WorkflowTask { name: "collect_facts" });
//! tasks.add_task(WorkflowTask { name: "deploy_changes" });
//! tasks.add_task(WorkflowTask { name: "verify_health" });
//!
//! assert_eq!(tasks.len(), 3);
//! ```
//!
//! # Advanced Usage
//!
//! ## Hierarchical Task Execution
//!
//! Tasks can define sub-tasks that execute after the parent task completes. This
//!
use crate::inventory::{
    Connection, ConnectionCleanupBudget, ConnectionCloseHandle, ConnectionCloseMetadata,
    ConnectionCloseReason, ConnectionHandle, ConnectionLease, ConnectionOpenOptions, Host,
};
use crate::settings::RunnerConfig;
use crate::types::{CustomTreeMap, NatString};
use async_recursion::async_recursion;
use async_trait::async_trait;
use log::{debug, info, trace, warn};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::any::{Any, type_name};
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tokio::task;
use tokio::time::{Duration, Instant, sleep, timeout};

pub mod registration;
mod retry;
mod run;
pub use run::{RunError, RunResults};
pub mod spec;

pub use registration::{
    CompiledTaskRegistration, InMemoryTaskRegistry, RegisteredTaskFactory, TaskCatalog,
    TaskDescriptor, TaskDescriptorMetadata, TaskFactoryRegistry, TaskIdSource,
    TaskRegistrationError, TaskRegistrationKey, compiled_task_registry,
    create_compiled_task_by_identity, get_compiled_task_descriptor,
    get_compiled_task_descriptor_by_identity, list_compiled_tasks, validate_explicit_task_id,
    validate_task_version,
};
pub use retry::{
    ExponentialRetry, ExponentialRetryError, FixedRetry, NoRetry, TaskRetryContext,
    TaskRetryDecision, TaskRetryPolicy, TaskRetrySettings,
};
use retry::{ResolvedRetryPolicy, RetryDefaults, RetrySettings};
pub use spec::{
    TaskSpec, TaskSpecConstructionError, TaskSpecError, TaskSpecFormat, TaskSpecOverrides,
    create_compiled_task_from_spec, create_compiled_task_from_spec_str,
    create_compiled_task_from_spec_str_with_format,
};

/// Optional retry metadata for a task or runner.
///
/// Each field is optional so task-level metadata can override runner defaults
/// field by field. Policy resolution treats missing fields as built-in or
/// runner-supplied defaults: `allow = false`, `max_attempts = 1`, and
/// `delay_ms = 0`. Resolved `max_attempts` is clamped to at least `1`.
/// `delay_ms` is the base delay before retry attempts. Without an explicit
/// policy selection, the fixed-delay policy remains the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "TaskRetryConfigWire")]
pub struct TaskRetryConfig {
    allow: Option<bool>,
    max_attempts: Option<usize>,
    delay_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<TaskRetryPolicyKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_delay_ms: Option<u64>,
}

/// Built-in task retry algorithm selected by task or runner configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRetryPolicyKind {
    /// Never retry a task failure.
    NoRetry,
    /// Wait for the resolved `delay_ms` before each retry.
    Fixed,
    /// Multiply the resolved base delay after each retry, up to a cap.
    Exponential,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskRetryConfigWire {
    allow: Option<bool>,
    max_attempts: Option<usize>,
    delay_ms: Option<u64>,
    policy: Option<TaskRetryPolicyKind>,
    factor: Option<u32>,
    max_delay_ms: Option<u64>,
}

impl TryFrom<TaskRetryConfigWire> for TaskRetryConfig {
    type Error = String;

    fn try_from(wire: TaskRetryConfigWire) -> Result<Self, Self::Error> {
        validate_retry_policy_parameters(wire.policy, wire.factor, wire.max_delay_ms)?;
        Ok(Self {
            allow: wire.allow,
            max_attempts: wire.max_attempts,
            delay_ms: wire.delay_ms,
            policy: wire.policy,
            factor: wire.factor,
            max_delay_ms: wire.max_delay_ms,
        })
    }
}

fn validate_retry_policy_parameters(
    policy: Option<TaskRetryPolicyKind>,
    factor: Option<u32>,
    max_delay_ms: Option<u64>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    if (factor.is_some() || max_delay_ms.is_some())
        && policy != Some(TaskRetryPolicyKind::Exponential)
    {
        errors.push("factor and max_delay_ms require policy = exponential");
    }
    if let Some(factor) = factor
        && factor < 2
    {
        errors.push("exponential retry factor must be at least 2");
    }
    if let Some(max_delay_ms) = max_delay_ms
        && (max_delay_ms == 0 || max_delay_ms > ExponentialRetry::MAX_DELAY_MS)
    {
        errors.push("exponential max_delay_ms must be between 1 and 86400000");
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

impl TaskRetryConfig {
    /// Create a retry config from optional field values.
    ///
    /// Prefer [`TaskRetryConfig::builder`] when constructing values from regular
    /// application code. This constructor is also usable from generated code
    /// where optional field values are already available.
    pub const fn new(
        allow: Option<bool>,
        max_attempts: Option<usize>,
        delay_ms: Option<u64>,
    ) -> Self {
        Self {
            allow,
            max_attempts,
            delay_ms,
            policy: None,
            factor: None,
            max_delay_ms: None,
        }
    }

    /// Create a retry config with an explicit built-in policy selection.
    ///
    /// `factor` and `max_delay_ms` are accepted only for `Exponential`.
    /// Invalid parameters panic, so generated task metadata fails at compile
    /// time and application builders fail at construction time.
    pub const fn new_with_policy(
        allow: Option<bool>,
        max_attempts: Option<usize>,
        delay_ms: Option<u64>,
        policy: TaskRetryPolicyKind,
        factor: Option<u32>,
        max_delay_ms: Option<u64>,
    ) -> Self {
        if (factor.is_some() || max_delay_ms.is_some())
            && !matches!(policy, TaskRetryPolicyKind::Exponential)
        {
            panic!("factor and max_delay_ms require exponential retry");
        }
        if let Some(value) = factor
            && value < 2
        {
            panic!("exponential retry factor must be at least 2");
        }
        if let Some(value) = max_delay_ms
            && (value == 0 || value > ExponentialRetry::MAX_DELAY_MS)
        {
            panic!("exponential max_delay_ms must be between 1 and 86400000");
        }
        Self {
            allow,
            max_attempts,
            delay_ms,
            policy: Some(policy),
            factor,
            max_delay_ms,
        }
    }

    /// Return a builder for retry config metadata.
    pub fn builder() -> TaskRetryConfigBuilder {
        TaskRetryConfigBuilder::default()
    }

    /// Returns whether retries are explicitly allowed.
    ///
    /// `None` means the effective policy should fall back to a runner or
    /// built-in default.
    pub fn allow(&self) -> Option<bool> {
        self.allow
    }

    /// Returns the explicitly configured maximum total attempts.
    ///
    /// The total includes the first attempt. `None` means the effective policy
    /// should fall back to a runner or built-in default.
    pub fn max_attempts(&self) -> Option<usize> {
        self.max_attempts
    }

    /// Returns the explicitly configured base delay between retry attempts.
    ///
    /// The value is expressed in milliseconds. `None` means the effective
    /// policy should fall back to a runner or built-in default.
    pub fn delay_ms(&self) -> Option<u64> {
        self.delay_ms
    }

    /// Return the explicitly selected built-in retry algorithm, if any.
    pub fn policy(&self) -> Option<TaskRetryPolicyKind> {
        self.policy
    }

    /// Return the optional exponential retry multiplier.
    pub fn factor(&self) -> Option<u32> {
        self.factor
    }

    /// Return the optional exponential retry delay cap in milliseconds.
    pub fn max_delay_ms(&self) -> Option<u64> {
        self.max_delay_ms
    }

    fn resolved_allow(&self, default: bool) -> bool {
        self.allow.unwrap_or(default)
    }

    fn resolved_max_attempts(&self, default: usize) -> usize {
        self.max_attempts.unwrap_or(default).max(1)
    }

    fn resolved_delay_ms(&self, default: u64) -> u64 {
        self.delay_ms.unwrap_or(default)
    }
}

/// Builder for [`TaskRetryConfig`].
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskRetryConfigBuilder {
    allow: Option<bool>,
    max_attempts: Option<usize>,
    delay_ms: Option<u64>,
    policy: Option<TaskRetryPolicyKind>,
    factor: Option<u32>,
    max_delay_ms: Option<u64>,
}

impl TaskRetryConfigBuilder {
    /// Set whether retries are allowed.
    pub fn allow(mut self, allow: bool) -> Self {
        self.allow = Some(allow);
        self
    }

    /// Set the maximum total attempts. Values below 1 are stored as 1.
    pub fn max_attempts(mut self, max_attempts: usize) -> Self {
        self.max_attempts = Some(max_attempts.max(1));
        self
    }

    /// Set the fixed delay between retry attempts in milliseconds.
    pub fn delay_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = Some(delay_ms);
        self
    }

    /// Select a built-in retry algorithm for this task or runner.
    pub fn policy(mut self, policy: TaskRetryPolicyKind) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Set the exponential retry multiplier. Requires `policy(Exponential)`.
    pub fn factor(mut self, factor: u32) -> Self {
        self.factor = Some(factor);
        self
    }

    /// Set the exponential per-wait delay cap in milliseconds.
    pub fn max_delay_ms(mut self, max_delay_ms: u64) -> Self {
        self.max_delay_ms = Some(max_delay_ms);
        self
    }

    /// Build the retry config.
    pub fn build(self) -> TaskRetryConfig {
        match self.policy {
            Some(policy) => TaskRetryConfig::new_with_policy(
                self.allow,
                self.max_attempts,
                self.delay_ms,
                policy,
                self.factor,
                self.max_delay_ms,
            ),
            None => {
                assert!(
                    self.factor.is_none() && self.max_delay_ms.is_none(),
                    "factor and max_delay_ms require exponential retry"
                );
                TaskRetryConfig::new(self.allow, self.max_attempts, self.delay_ms)
            }
        }
    }
}

/// Optional task metadata for verifying that a fresh management session can be
/// established after a task changes a host.
///
/// Session verification is independent from task retry and idempotency. The
/// absence of this configuration means session verification is disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionVerificationConfig {
    max_attempts: usize,
    delay_ms: u64,
}

impl Default for SessionVerificationConfig {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            delay_ms: 0,
        }
    }
}

impl SessionVerificationConfig {
    /// Create session verification metadata from explicit field values.
    pub const fn new(max_attempts: usize, delay_ms: u64) -> Self {
        Self {
            max_attempts,
            delay_ms,
        }
    }

    /// Return the configured maximum total new-session establishment attempts.
    pub fn max_attempts(&self) -> usize {
        self.max_attempts
    }

    /// Return the fixed delay between session establishment attempts in milliseconds.
    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }
}

/// Host-level execution metadata for post-change session verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SessionVerificationMetadata {
    requested: bool,
    attempts: usize,
    new_session_established: bool,
}

impl SessionVerificationMetadata {
    /// Create session verification execution metadata.
    pub const fn new(requested: bool, attempts: usize, new_session_established: bool) -> Self {
        Self {
            requested,
            attempts,
            new_session_established,
        }
    }

    /// Return whether session verification was requested for the task.
    pub fn requested(&self) -> bool {
        self.requested
    }

    /// Return how many session establishment attempts were made.
    pub fn attempts(&self) -> usize {
        self.attempts
    }

    /// Return whether a fresh session was successfully established.
    pub fn new_session_established(&self) -> bool {
        self.new_session_established
    }
}

/// Represents an error that occurred during task execution.
///
/// `TaskError` wraps an underlying error and preserves both the error itself and its
/// concrete type information. This allows for type-safe error handling and downcasting
/// while maintaining thread safety through `Arc` wrapping.
///
/// The error type stores:
/// - The actual error as a trait object (`dyn Error + Send + Sync`)
/// - The original error's type name as a string for debugging and logging
/// - An optional source reference to the original concrete error for downcasting
///
/// # Thread Safety
///
/// `TaskError` is designed to be safely shared across threads, with all internal
/// references wrapped in `Arc` and requiring `Send + Sync` bounds.
///
/// # Example
///
/// ```rust
/// use genja_core::task::TaskError;
/// use std::io;
///
/// // Create a TaskError from a standard error
/// let io_error = io::Error::new(io::ErrorKind::NotFound, "file not found");
/// let task_error = TaskError::new(io_error);
///
/// // Access error information
/// println!("Error: {}", task_error.error());
/// println!("Error type: {}", task_error.error_type());
///
/// // Attempt to downcast to the original error type
/// if let Some(io_err) = task_error.downcast_ref::<io::Error>() {
///     println!("Original IO error kind: {:?}", io_err.kind());
/// }
/// ```
#[derive(Clone)]
pub struct TaskError {
    error: Arc<dyn Error + Send + Sync + 'static>,
    error_type: String,
    source: Option<Arc<dyn Any + Send + Sync + 'static>>,
}

type TaskFailureSource = Arc<dyn Any + Send + Sync + 'static>;

impl TaskError {
    pub fn new<E>(error: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        let error = Arc::new(error);
        Self {
            error_type: type_name::<E>().to_string(),
            source: Some(error.clone()),
            error,
        }
    }

    pub fn from_arc(error: Arc<dyn Error + Send + Sync + 'static>) -> Self {
        Self {
            error,
            error_type: "dyn core::error::Error".to_string(),
            source: None,
        }
    }

    pub fn error(&self) -> &(dyn Error + Send + Sync + 'static) {
        self.error.as_ref()
    }

    pub fn error_type(&self) -> &str {
        &self.error_type
    }

    pub fn downcast_ref<E>(&self) -> Option<&E>
    where
        E: 'static,
    {
        self.source
            .as_ref()
            .and_then(|source| source.downcast_ref::<E>())
    }
}

impl fmt::Debug for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskError")
            .field("error_type", &self.error_type)
            .field("message", &self.error.to_string())
            .finish()
    }
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl Error for TaskError {}

#[derive(Debug)]
struct CapturedTaskFailure {
    message: String,
}

impl fmt::Display for CapturedTaskFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl Error for CapturedTaskFailure {}

fn format_timestamp_display(timestamp: SystemTime) -> String {
    humantime::format_rfc3339_seconds(timestamp).to_string()
}

fn format_duration_display(duration_ns: u128) -> String {
    if duration_ns < 1_000 {
        return format!("{duration_ns}ns");
    }

    if duration_ns < 1_000_000 {
        return format_decimal_unit(duration_ns as f64 / 1_000.0, "us");
    }

    if duration_ns < 1_000_000_000 {
        return format_decimal_unit(duration_ns as f64 / 1_000_000.0, "ms");
    }

    if duration_ns < 60_000_000_000 {
        return format_decimal_unit(duration_ns as f64 / 1_000_000_000.0, "s");
    }

    if duration_ns < 3_600_000_000_000 {
        return format_decimal_unit(duration_ns as f64 / 60_000_000_000.0, "m");
    }

    format_decimal_unit(duration_ns as f64 / 3_600_000_000_000.0, "h")
}

fn format_decimal_unit(value: f64, unit: &str) -> String {
    let precision = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };

    let formatted = format!("{value:.precision$}");
    let trimmed = if let Some((whole, fractional)) = formatted.split_once('.') {
        let fractional = fractional.trim_end_matches('0');
        if fractional.is_empty() {
            whole.to_string()
        } else {
            format!("{whole}.{fractional}")
        }
    } else {
        formatted
    };
    format!("{trimmed}{unit}")
}

/// Results of a task execution, including timing, host outcomes, and nested sub-task results.
///
/// `TaskResults` captures the complete execution state of a task across multiple hosts,
/// including timing information, a summary, per-host results, and any sub-tasks that were
/// executed as part of this task. This structure forms a tree where each task can contain
/// results for multiple hosts and multiple sub-tasks, allowing for hierarchical task execution
/// tracking.
///
/// # Fields
///
/// * `task_name` - The name of the task that was executed.
/// * `started_at` - The timestamp when the task execution started, if available.
/// * `finished_at` - The timestamp when the task execution finished, if available.
/// * `duration_ms` - The duration of the task execution in milliseconds, if available.
/// * `summary` - An optional summary message describing the overall task execution.
/// * `hosts` - A map of hostname to `HostTaskResult`, containing the execution result for each host.
/// * `sub_tasks` - A map of sub-task name to `TaskResults`, containing results for any nested tasks.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{TaskResults, HostTaskResult, TaskSuccess};
/// use std::time::SystemTime;
///
/// // Create a new task results container
/// let mut results = TaskResults::new("deploy_config")
///     .with_started_at(SystemTime::now())
///     .with_summary("Deploying configuration to network devices");
///
/// // Add results for individual hosts
/// results.insert_host_result(
///     "router1",
///     HostTaskResult::passed(
///         TaskSuccess::new()
///             .with_changed(true)
///             .with_summary("Configuration deployed successfully")
///     )
/// );
///
/// results.insert_host_result(
///     "router2",
///     HostTaskResult::skipped_with_reason("Device in maintenance mode")
/// );
///
/// // Create and add sub-task results
/// let mut validation_results = TaskResults::new("validate_config");
/// validation_results.insert_host_result(
///     "router1",
///     HostTaskResult::passed(TaskSuccess::new())
/// );
///
/// results.insert_sub_task("validate_config", validation_results);
///
/// // Query results
/// assert_eq!(results.task_name(), "deploy_config");
/// assert_eq!(results.passed_hosts().len(), 1);
/// assert!(results.sub_task("validate_config").is_some());
/// ```
#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskResults {
    task_name: String,
    started_at: Option<SystemTime>,
    finished_at: Option<SystemTime>,
    duration_ns: Option<u128>,
    duration_ms: Option<u128>,
    summary: Option<String>,
    hosts: CustomTreeMap<HostTaskResult>,
    sub_tasks: CustomTreeMap<TaskResults>,
}

#[derive(Serialize)]
struct TaskResultsHumanJson<'a> {
    task_name: &'a str,
    started_at: Option<String>,
    finished_at: Option<String>,
    duration: Option<String>,
    summary: Option<&'a str>,
    hosts: CustomTreeMap<HostTaskResultHumanJson<'a>>,
    sub_tasks: CustomTreeMap<TaskResultsHumanJson<'a>>,
}

#[derive(Serialize)]
struct HostTaskResultHumanJson<'a> {
    outcome: HostTaskOutcomeHumanJson<'a>,
    execution_metadata: HostExecutionMetadataHumanJson,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum HostTaskOutcomeHumanJson<'a> {
    Passed(TaskSuccessHumanJson<'a>),
    PassedWithWarnings(TaskSuccessHumanJson<'a>),
    Failed(TaskFailureHumanJson<'a>),
    Skipped(TaskSkipHumanJson<'a>),
}

#[derive(Serialize)]
struct HostExecutionMetadataHumanJson {
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<crate::inventory::ConnectionExecutionMetadata>,
    started_at: Option<String>,
    finished_at: Option<String>,
    duration: Option<String>,
    attempts: usize,
    retried: bool,
    retry_exhausted: bool,
    dry_run: bool,
    session_verification: Option<SessionVerificationMetadata>,
}

#[derive(Serialize)]
struct TaskSuccessHumanJson<'a> {
    result: Option<&'a Value>,
    changed: bool,
    diff: Option<&'a str>,
    summary: Option<&'a str>,
    warnings: &'a [String],
    messages: &'a [TaskMessage],
    metadata: Option<&'a Value>,
}

#[derive(Serialize)]
struct TaskFailureHumanJson<'a> {
    kind: &'a TaskFailureKind,
    error_type: &'a str,
    message: &'a str,
    retryable: bool,
    details: Option<&'a Value>,
    warnings: &'a [String],
    messages: &'a [TaskMessage],
}

#[derive(Serialize)]
struct TaskSkipHumanJson<'a> {
    reason: Option<&'a str>,
    message: Option<&'a str>,
}

/// Aggregate host outcome counts for a task result node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct TaskHostSummary {
    passed: usize,
    failed: usize,
    skipped: usize,
}

/// Recursive summary of a task result tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskResultsSummary {
    task_name: String,
    hosts: TaskHostSummary,
    duration_ns: Option<u128>,
    sub_tasks: CustomTreeMap<TaskResultsSummary>,
}

impl TaskHostSummary {
    /// Creates a new aggregate host summary.
    pub fn new(passed: usize, failed: usize, skipped: usize) -> Self {
        Self {
            passed,
            failed,
            skipped,
        }
    }

    /// Returns the number of hosts that passed.
    pub fn passed(&self) -> usize {
        self.passed
    }

    /// Returns the number of hosts that failed.
    pub fn failed(&self) -> usize {
        self.failed
    }

    /// Returns the number of hosts that were skipped.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Returns the total number of hosts represented in this summary.
    pub fn total(&self) -> usize {
        self.passed + self.failed + self.skipped
    }
}

impl TaskResultsSummary {
    /// Returns the task name for this summary node.
    pub fn task_name(&self) -> &str {
        &self.task_name
    }

    /// Returns the host outcome counts for this summary node.
    pub fn hosts(&self) -> TaskHostSummary {
        self.hosts
    }

    /// Returns the duration in milliseconds for this summary node, if available.
    pub fn duration_ms(&self) -> Option<u128> {
        self.duration_ns.map(|duration_ns| duration_ns / 1_000_000)
    }

    /// Returns the duration in a human-readable format for this summary node, if available.
    pub fn duration_display(&self) -> Option<String> {
        self.duration_ns.map(format_duration_display)
    }

    /// Returns recursive sub-task summaries keyed by task name.
    pub fn sub_tasks(&self) -> &CustomTreeMap<TaskResultsSummary> {
        &self.sub_tasks
    }
}

impl<'a> From<&'a HostTaskResult> for HostTaskResultHumanJson<'a> {
    fn from(result: &'a HostTaskResult) -> Self {
        Self {
            outcome: HostTaskOutcomeHumanJson::from(result.outcome()),
            execution_metadata: HostExecutionMetadataHumanJson::from(result.execution_metadata()),
        }
    }
}

impl<'a> From<&'a HostTaskOutcome> for HostTaskOutcomeHumanJson<'a> {
    fn from(result: &'a HostTaskOutcome) -> Self {
        match result {
            HostTaskOutcome::Passed(success) => Self::Passed(TaskSuccessHumanJson::from(success)),
            HostTaskOutcome::PassedWithWarnings(success) => {
                Self::PassedWithWarnings(TaskSuccessHumanJson::from(success))
            }
            HostTaskOutcome::Failed(failure) => Self::Failed(TaskFailureHumanJson::from(failure)),
            HostTaskOutcome::Skipped(skip) => Self::Skipped(TaskSkipHumanJson::from(skip)),
        }
    }
}

impl From<&HostExecutionMetadata> for HostExecutionMetadataHumanJson {
    fn from(metadata: &HostExecutionMetadata) -> Self {
        Self {
            connection: metadata.connection().cloned(),
            started_at: metadata.started_at_display(),
            finished_at: metadata.finished_at_display(),
            duration: metadata.duration_display(),
            attempts: metadata.attempts(),
            retried: metadata.retried(),
            retry_exhausted: metadata.retry_exhausted(),
            dry_run: metadata.dry_run(),
            session_verification: metadata.session_verification(),
        }
    }
}

impl<'a> From<&'a TaskSuccess> for TaskSuccessHumanJson<'a> {
    fn from(success: &'a TaskSuccess) -> Self {
        Self {
            result: success.result(),
            changed: success.changed(),
            diff: success.diff(),
            summary: success.summary(),
            warnings: success.warnings(),
            messages: success.messages(),
            metadata: success.metadata(),
        }
    }
}

impl<'a> From<&'a TaskFailure> for TaskFailureHumanJson<'a> {
    fn from(failure: &'a TaskFailure) -> Self {
        Self {
            kind: failure.kind(),
            error_type: failure.error_type(),
            message: failure.message(),
            retryable: failure.retryable(),
            details: failure.details(),
            warnings: failure.warnings(),
            messages: failure.messages(),
        }
    }
}

impl<'a> From<&'a TaskSkip> for TaskSkipHumanJson<'a> {
    fn from(skip: &'a TaskSkip) -> Self {
        Self {
            reason: skip.reason(),
            message: skip.message(),
        }
    }
}

impl<'a> From<&'a TaskResults> for TaskResultsHumanJson<'a> {
    fn from(results: &'a TaskResults) -> Self {
        let mut hosts = CustomTreeMap::new();
        for (hostname, host_result) in results.hosts().iter() {
            hosts.insert(hostname, HostTaskResultHumanJson::from(host_result));
        }

        let mut sub_tasks = CustomTreeMap::new();
        for (task_name, task_results) in results.sub_tasks().iter() {
            sub_tasks.insert(task_name, TaskResultsHumanJson::from(task_results));
        }

        Self {
            task_name: results.task_name(),
            started_at: results.started_at_display(),
            finished_at: results.finished_at_display(),
            duration: results.duration_display(),
            summary: results.summary(),
            hosts,
            sub_tasks,
        }
    }
}

impl TaskResults {
    /// Creates a new `TaskResults` instance with the specified task name.
    ///
    /// This constructor initializes a `TaskResults` with the given task name and empty
    /// collections for hosts and sub-tasks. All timing and summary fields are set to `None`.
    ///
    /// # Parameters
    ///
    /// * `task_name` - The name of the task. Can be any type that implements `Into<String>`,
    ///   such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// A new `TaskResults` instance with the specified task name and default values for all
    /// other fields.
    pub fn new(task_name: impl Into<String>) -> Self {
        Self {
            task_name: task_name.into(),
            started_at: None,
            finished_at: None,
            duration_ns: None,
            duration_ms: None,
            summary: None,
            hosts: CustomTreeMap::new(),
            sub_tasks: CustomTreeMap::new(),
        }
    }

    /// Returns the name of the task.
    ///
    /// # Returns
    ///
    /// A string slice containing the task name.
    pub fn task_name(&self) -> &str {
        &self.task_name
    }

    /// Sets the task execution start timestamp.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining.
    ///
    /// # Parameters
    ///
    /// * `started_at` - The timestamp when the task execution started.
    ///
    /// # Returns
    ///
    /// The modified `TaskResults` instance with the start timestamp set.
    pub fn with_started_at(mut self, started_at: SystemTime) -> Self {
        self.started_at = Some(started_at);
        self
    }

    /// Sets the task execution finish timestamp.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining.
    ///
    /// # Parameters
    ///
    /// * `finished_at` - The timestamp when the task execution finished.
    ///
    /// # Returns
    ///
    /// The modified `TaskResults` instance with the finish timestamp set.
    pub fn with_finished_at(mut self, finished_at: SystemTime) -> Self {
        self.finished_at = Some(finished_at);
        self
    }

    /// Sets the task execution duration in milliseconds.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining.
    ///
    /// # Parameters
    ///
    /// * `duration_ms` - The duration of the task execution in milliseconds.
    ///
    /// # Returns
    ///
    /// The modified `TaskResults` instance with the duration set.
    pub fn with_duration_ms(mut self, duration_ms: u128) -> Self {
        self.duration_ns = Some(duration_ms.saturating_mul(1_000_000));
        self.duration_ms = Some(duration_ms);
        self
    }

    /// Sets the task execution duration in nanoseconds.
    pub fn with_duration_ns(mut self, duration_ns: u128) -> Self {
        self.duration_ns = Some(duration_ns);
        self.duration_ms = Some(duration_ns / 1_000_000);
        self
    }

    /// Sets a summary message describing the task execution.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining.
    ///
    /// # Parameters
    ///
    /// * `summary` - A human-readable summary message. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskResults` instance with the summary set.
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Merges another result tree for the same task into this one.
    ///
    /// Host results are inserted directly and sub-task trees are merged
    /// recursively. Aggregate timing is widened to cover the full execution
    /// window across both result trees.
    pub fn merge(&mut self, other: TaskResults) {
        let mut other = other;
        debug_assert_eq!(self.task_name, other.task_name);

        if let (Some(started_at), Some(finished_at)) = (other.started_at, other.finished_at) {
            self.record_execution_timing(started_at, finished_at);
        } else {
            if self.started_at.is_none() {
                self.started_at = other.started_at;
            }
            if self.finished_at.is_none() {
                self.finished_at = other.finished_at;
            }
            if self.duration_ns.is_none() {
                self.duration_ns = other.duration_ns;
            }
            if self.duration_ms.is_none() {
                self.duration_ms = other.duration_ms;
            }
        }

        if self.summary.is_none() {
            self.summary = other.summary;
        }

        for (hostname, result) in std::mem::take(&mut other.hosts).into_iter() {
            self.insert_host_result(hostname, result);
        }

        for (task_name, sub_results) in std::mem::take(&mut other.sub_tasks).into_iter() {
            if let Some(existing) = self.sub_task_mut(task_name.as_str()) {
                existing.merge(sub_results);
            } else {
                self.insert_sub_task(task_name, sub_results);
            }
        }
    }

    fn record_execution_timing(&mut self, started_at: SystemTime, finished_at: SystemTime) {
        if self.started_at.is_none_or(|current| started_at < current) {
            self.started_at = Some(started_at);
        }

        if self.finished_at.is_none_or(|current| finished_at > current) {
            self.finished_at = Some(finished_at);
        }

        if let (Some(started_at), Some(finished_at)) = (self.started_at, self.finished_at) {
            let duration_ns = finished_at
                .duration_since(started_at)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            self.duration_ns = Some(duration_ns);
            self.duration_ms = Some(duration_ns / 1_000_000);
        }
    }

    /// Returns the task execution start timestamp, if available.
    ///
    /// # Returns
    ///
    /// `Some(SystemTime)` if the start timestamp was set, `None` otherwise.
    pub fn started_at(&self) -> Option<SystemTime> {
        self.started_at
    }

    /// Returns the task execution finish timestamp, if available.
    ///
    /// # Returns
    ///
    /// `Some(SystemTime)` if the finish timestamp was set, `None` otherwise.
    pub fn finished_at(&self) -> Option<SystemTime> {
        self.finished_at
    }

    /// Returns the task execution duration in milliseconds, if available.
    ///
    /// # Returns
    ///
    /// `Some(u128)` if the duration was set, `None` otherwise.
    pub fn duration_ms(&self) -> Option<u128> {
        self.duration_ns
            .map(|duration_ns| duration_ns / 1_000_000)
            .or(self.duration_ms)
    }

    /// Returns the task execution duration in nanoseconds, if available.
    pub fn duration_ns(&self) -> Option<u128> {
        self.duration_ns.or_else(|| {
            self.duration_ms
                .map(|duration_ms| duration_ms.saturating_mul(1_000_000))
        })
    }

    /// Returns the task execution start timestamp in RFC 3339 format, if available.
    pub fn started_at_display(&self) -> Option<String> {
        self.started_at.map(format_timestamp_display)
    }

    /// Returns the task execution finish timestamp in RFC 3339 format, if available.
    pub fn finished_at_display(&self) -> Option<String> {
        self.finished_at.map(format_timestamp_display)
    }

    /// Returns the task execution duration in a human-readable format, if available.
    pub fn duration_display(&self) -> Option<String> {
        self.duration_ns().map(format_duration_display)
    }

    /// Serializes task results as compact human-readable JSON with snake_case outcomes.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&TaskResultsHumanJson::from(self))
    }

    /// Serializes task results as pretty-printed human-readable JSON with snake_case outcomes.
    pub fn to_pretty_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&TaskResultsHumanJson::from(self))
    }

    /// Serializes task results as compact raw JSON using the struct's default serde representation.
    pub fn to_raw_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serializes task results as pretty-printed raw JSON using the struct's default serde representation.
    pub fn to_raw_pretty_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Returns the task summary message, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a summary was set, `None` otherwise.
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Inserts or updates the execution result for a specific host.
    ///
    /// If a result already exists for the given hostname, it will be replaced with the new result.
    ///
    /// # Parameters
    ///
    /// * `hostname` - The hostname to associate with the result. Can be any type that implements
    ///   `Into<NatString>`, such as `&str`, `String`, or `NatString`.
    /// * `result` - The `HostTaskResult` containing the execution outcome for this host.
    pub fn insert_host_result<K>(&mut self, hostname: K, result: HostTaskResult)
    where
        K: Into<NatString>,
    {
        self.hosts.insert(hostname.into(), result);
    }

    /// Retrieves the execution result for a specific host.
    ///
    /// # Parameters
    ///
    /// * `hostname` - The hostname to look up.
    ///
    /// # Returns
    ///
    /// `Some(&HostTaskResult)` if a result exists for the hostname, `None` otherwise.
    pub fn host_result(&self, hostname: &str) -> Option<&HostTaskResult> {
        self.hosts.get(hostname)
    }

    /// Retrieves a mutable reference to the execution result for a specific host.
    ///
    /// # Parameters
    ///
    /// * `hostname` - The hostname to look up.
    ///
    /// # Returns
    ///
    /// `Some(&mut HostTaskResult)` if a result exists for the hostname, `None` otherwise.
    pub fn host_result_mut(&mut self, hostname: &str) -> Option<&mut HostTaskResult> {
        self.hosts.get_mut(hostname)
    }

    /// Returns a reference to the map of all host results.
    ///
    /// # Returns
    ///
    /// A reference to the `CustomTreeMap` containing hostname to `HostTaskResult` mappings.
    pub fn hosts(&self) -> &CustomTreeMap<HostTaskResult> {
        &self.hosts
    }

    /// Inserts or updates the results for a sub-task.
    ///
    /// If results already exist for the given sub-task name, they will be replaced with the new results.
    ///
    /// # Parameters
    ///
    /// * `task_name` - The name of the sub-task. Can be any type that implements `Into<NatString>`,
    ///   such as `&str`, `String`, or `NatString`.
    /// * `results` - The `TaskResults` containing the execution results for this sub-task.
    pub fn insert_sub_task<K>(&mut self, task_name: K, results: TaskResults)
    where
        K: Into<NatString>,
    {
        self.sub_tasks.insert(task_name.into(), results);
    }

    /// Retrieves the results for a specific sub-task.
    ///
    /// # Parameters
    ///
    /// * `task_name` - The name of the sub-task to look up.
    ///
    /// # Returns
    ///
    /// `Some(&TaskResults)` if results exist for the sub-task, `None` otherwise.
    pub fn sub_task(&self, task_name: &str) -> Option<&TaskResults> {
        self.sub_tasks.get(task_name)
    }

    /// Retrieves a mutable reference to the results for a specific sub-task.
    ///
    /// # Parameters
    ///
    /// * `task_name` - The name of the sub-task to look up.
    ///
    /// # Returns
    ///
    /// `Some(&mut TaskResults)` if results exist for the sub-task, `None` otherwise.
    pub fn sub_task_mut(&mut self, task_name: &str) -> Option<&mut TaskResults> {
        self.sub_tasks.get_mut(task_name)
    }

    /// Returns a reference to the map of all sub-task results.
    ///
    /// # Returns
    ///
    /// A reference to the `CustomTreeMap` containing sub-task name to `TaskResults` mappings.
    pub fn sub_tasks(&self) -> &CustomTreeMap<TaskResults> {
        &self.sub_tasks
    }

    /// Returns a list of hostnames for which the task execution passed.
    ///
    /// This method filters the host results and collects the hostnames where the
    /// `HostTaskResult` indicates a successful execution (passed state).
    ///
    /// # Returns
    ///
    /// A `Vec` containing references to the hostnames of all hosts where the task passed.
    pub fn passed_hosts(&self) -> Vec<&NatString> {
        self.hosts
            .iter()
            .filter_map(|(host, result)| result.is_passed().then_some(host))
            .collect()
    }

    /// Returns a list of hostnames for which the task execution failed.
    ///
    /// This method filters the host results and collects the hostnames where the
    /// `HostTaskResult` indicates a failed execution.
    ///
    /// # Returns
    ///
    /// A `Vec` containing references to the hostnames of all hosts where the task failed.
    pub fn failed_hosts(&self) -> Vec<&NatString> {
        self.hosts
            .iter()
            .filter_map(|(host, result)| result.is_failed().then_some(host))
            .collect()
    }

    /// Returns a list of hostnames for which the task execution was skipped.
    pub fn skipped_hosts(&self) -> Vec<&NatString> {
        self.hosts
            .iter()
            .filter_map(|(host, result)| result.is_skipped().then_some(host))
            .collect()
    }

    /// Returns aggregate host counts for this task only.
    pub fn host_summary(&self) -> TaskHostSummary {
        TaskHostSummary::new(
            self.passed_hosts().len(),
            self.failed_hosts().len(),
            self.skipped_hosts().len(),
        )
    }

    /// Returns a recursive summary of this task and all sub-tasks.
    pub fn task_summary(&self) -> TaskResultsSummary {
        let mut sub_tasks = CustomTreeMap::new();
        for (task_name, task_results) in self.sub_tasks().iter() {
            sub_tasks.insert(task_name, task_results.task_summary());
        }

        TaskResultsSummary {
            task_name: self.task_name.clone(),
            hosts: self.host_summary(),
            duration_ns: self.duration_ns(),
            sub_tasks,
        }
    }
}

/// Represents the result of executing a task on a single host.
///
/// `HostTaskResult` separates the semantic task outcome from transport-style execution
/// details:
/// - [`HostTaskOutcome`] stores whether the task passed, failed, or was skipped, along with
///   the corresponding payload.
/// - [`HostExecutionMetadata`] stores execution timing and retry attempt data for that host.
///   Its optional connection section records initial setup independently of task retries.
///
/// This keeps success and failure payloads focused on task semantics, while the surrounding
/// host result carries cross-cutting execution metadata.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{HostTaskOutcome, HostTaskResult, TaskSuccess};
///
/// // Create a successful result
/// let success = HostTaskResult::passed(
///     TaskSuccess::new()
///         .with_changed(true)
///         .with_summary("Configuration updated")
/// );
///
/// // Check the result state
/// assert!(success.is_passed());
/// assert!(!success.is_failed());
///
/// // Extract success details
/// if let Some(details) = success.success() {
///     assert!(details.changed());
/// }
/// assert!(matches!(success.outcome(), HostTaskOutcome::Passed(_)));
///
/// // Create a skipped result
/// let skipped = HostTaskResult::skipped_with_reason("Host in maintenance mode");
/// assert!(skipped.is_skipped());
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct HostTaskResult {
    outcome: HostTaskOutcome,
    execution_metadata: HostExecutionMetadata,
}

/// Outcome category used to select hosts from recorded task results.
///
/// These categories describe recorded results, not recovery or cleanup safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultOutcome {
    /// Match failed results, including timeouts with unconfirmed cleanup.
    Failed,
    /// Match passed results, including passes with warnings.
    Passed,
    /// Match skipped results, regardless of their reason.
    Skipped,
}

/// Nodes examined when selecting hosts from one task-result tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultScope {
    /// Examine only the supplied root's host results.
    RootOnly,
    /// Match any node at the root or any depth of descendants.
    Recursive,
}

#[derive(Debug, Clone, Serialize)]
pub enum HostTaskOutcome {
    Passed(TaskSuccess),
    PassedWithWarnings(TaskSuccess),
    Failed(TaskFailure),
    Skipped(TaskSkip),
}

/// Timing and task retry metadata, with optional independent connection diagnostics.
///
/// The `connection` section is omitted from JSON when setup was not observed;
/// task attempt fields stay at the top level and session replacements remain separate.
#[derive(Debug, Clone, Serialize)]
pub struct HostExecutionMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<crate::inventory::ConnectionExecutionMetadata>,
    started_at: Option<SystemTime>,
    finished_at: Option<SystemTime>,
    duration_ns: Option<u128>,
    duration_ms: Option<u128>,
    attempts: usize,
    retried: bool,
    retry_exhausted: bool,
    dry_run: bool,
    session_verification: Option<SessionVerificationMetadata>,
}

impl Default for HostExecutionMetadata {
    fn default() -> Self {
        Self {
            connection: None,
            started_at: None,
            finished_at: None,
            duration_ns: None,
            duration_ms: None,
            attempts: 1,
            retried: false,
            retry_exhausted: false,
            dry_run: false,
            session_verification: None,
        }
    }
}

impl HostExecutionMetadata {
    /// Initial connection summary, independent of task attempts and replacement sessions.
    pub fn connection(&self) -> Option<&crate::inventory::ConnectionExecutionMetadata> {
        self.connection.as_ref()
    }

    /// Attach initial connection diagnostics without altering task retry metadata.
    pub fn with_connection(
        mut self,
        connection: crate::inventory::ConnectionExecutionMetadata,
    ) -> Self {
        self.connection = Some(connection);
        self
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_started_at(mut self, started_at: SystemTime) -> Self {
        self.started_at = Some(started_at);
        self
    }

    pub fn with_finished_at(mut self, finished_at: SystemTime) -> Self {
        self.finished_at = Some(finished_at);
        self
    }

    pub fn with_duration_ns(mut self, duration_ns: u128) -> Self {
        self.duration_ns = Some(duration_ns);
        self.duration_ms = Some(duration_ns / 1_000_000);
        self
    }

    pub fn with_attempts(mut self, attempts: usize) -> Self {
        self.attempts = attempts;
        self
    }

    pub fn with_retried(mut self, retried: bool) -> Self {
        self.retried = retried;
        self
    }

    pub fn with_retry_exhausted(mut self, retry_exhausted: bool) -> Self {
        self.retry_exhausted = retry_exhausted;
        self
    }

    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    pub fn with_session_verification(
        mut self,
        session_verification: SessionVerificationMetadata,
    ) -> Self {
        self.session_verification = Some(session_verification);
        self
    }

    pub fn started_at(&self) -> Option<SystemTime> {
        self.started_at
    }

    pub fn finished_at(&self) -> Option<SystemTime> {
        self.finished_at
    }

    pub fn duration_ns(&self) -> Option<u128> {
        self.duration_ns.or_else(|| {
            self.duration_ms
                .map(|duration_ms| duration_ms.saturating_mul(1_000_000))
        })
    }

    pub fn duration_ms(&self) -> Option<u128> {
        self.duration_ns
            .map(|duration_ns| duration_ns / 1_000_000)
            .or(self.duration_ms)
    }

    pub fn attempts(&self) -> usize {
        self.attempts
    }

    pub fn retried(&self) -> bool {
        self.retried
    }

    pub fn retry_exhausted(&self) -> bool {
        self.retry_exhausted
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    pub fn session_verification(&self) -> Option<SessionVerificationMetadata> {
        self.session_verification
    }

    pub fn started_at_display(&self) -> Option<String> {
        self.started_at.map(format_timestamp_display)
    }

    pub fn finished_at_display(&self) -> Option<String> {
        self.finished_at.map(format_timestamp_display)
    }

    pub fn duration_display(&self) -> Option<String> {
        self.duration_ns().map(format_duration_display)
    }
}

impl HostTaskResult {
    /// Creates a new `HostTaskResult` representing a successful task execution.
    ///
    /// This constructor wraps a `TaskSuccess` instance in the `Passed` variant,
    /// indicating that the task completed successfully on the host.
    ///
    /// # Parameters
    ///
    /// * `result` - The `TaskSuccess` containing semantic success details such as result
    ///   data, change state, warnings, and task-specific metadata.
    ///
    /// # Returns
    ///
    /// A `HostTaskResult` containing a passed outcome with the provided success details.
    pub fn passed(result: TaskSuccess) -> Self {
        Self {
            outcome: HostTaskOutcome::Passed(result),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Creates a successful `HostTaskResult` whose warnings should be surfaced prominently.
    pub fn passed_with_warnings(result: TaskSuccess) -> Self {
        Self {
            outcome: HostTaskOutcome::PassedWithWarnings(result),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Creates a new `HostTaskResult` representing a failed task execution.
    ///
    /// This constructor wraps a `TaskFailure` instance in the `Failed` variant,
    /// indicating that the task encountered an error and could not complete successfully.
    ///
    /// # Parameters
    ///
    /// * `failure` - The `TaskFailure` containing semantic failure information,
    ///   classification, retry hints, and any warnings or messages collected before failure.
    ///
    /// # Returns
    ///
    /// A `HostTaskResult` containing a failed outcome with the provided failure details.
    pub fn failed(failure: TaskFailure) -> Self {
        Self {
            outcome: HostTaskOutcome::Failed(failure),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Creates a new `HostTaskResult` representing a skipped task execution.
    ///
    /// This constructor creates a `Skipped` variant with default (empty) skip details,
    /// indicating that the task was not executed on the host.
    ///
    /// # Returns
    ///
    /// A `HostTaskResult` containing a skipped outcome with default skip information.
    pub fn skipped() -> Self {
        Self {
            outcome: HostTaskOutcome::Skipped(TaskSkip::default()),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Creates a new `HostTaskResult` representing a skipped task execution with a reason.
    ///
    /// This constructor creates a `Skipped` variant with a specified reason explaining
    /// why the task was not executed on the host.
    ///
    /// # Parameters
    ///
    /// * `reason` - A machine-readable reason code or identifier explaining why the task
    ///   was skipped. Can be any type that implements `Into<String>`, such as `&str`,
    ///   `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// A `HostTaskResult` containing a skipped outcome with the specified reason set.
    pub fn skipped_with_reason(reason: impl Into<String>) -> Self {
        Self {
            outcome: HostTaskOutcome::Skipped(TaskSkip::new().with_reason(reason)),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Creates a skipped host result from an explicit skip payload.
    pub fn skipped_with_detail(skip: TaskSkip) -> Self {
        Self {
            outcome: HostTaskOutcome::Skipped(skip),
            execution_metadata: HostExecutionMetadata::new(),
        }
    }

    /// Checks if the task execution passed (completed successfully).
    ///
    /// # Returns
    ///
    /// `true` if this result represents a successful task execution (`Passed` variant),
    /// `false` otherwise.
    pub fn is_passed(&self) -> bool {
        matches!(
            self.outcome,
            HostTaskOutcome::Passed(_) | HostTaskOutcome::PassedWithWarnings(_)
        )
    }

    /// Checks if the task execution failed.
    ///
    /// # Returns
    ///
    /// `true` if this result represents a failed task execution (`Failed` variant),
    /// `false` otherwise.
    pub fn is_failed(&self) -> bool {
        matches!(self.outcome, HostTaskOutcome::Failed(_))
    }

    /// Checks if the task execution was skipped.
    ///
    /// # Returns
    ///
    /// `true` if this result represents a skipped task execution (`Skipped` variant),
    /// `false` otherwise.
    pub fn is_skipped(&self) -> bool {
        matches!(self.outcome, HostTaskOutcome::Skipped(_))
    }

    /// Returns the semantic host outcome payload.
    ///
    /// Use this when you need to pattern match on the canonical passed/failed/skipped
    /// variants directly.
    pub fn outcome(&self) -> &HostTaskOutcome {
        &self.outcome
    }

    /// Returns execution metadata such as timing and retry attempt information.
    ///
    /// Host-level duration, timestamps, and retry counters live here rather than on
    /// [`TaskSuccess`] or [`TaskFailure`].
    pub fn execution_metadata(&self) -> &HostExecutionMetadata {
        &self.execution_metadata
    }

    /// Returns mutable access to the execution metadata.
    pub fn execution_metadata_mut(&mut self) -> &mut HostExecutionMetadata {
        &mut self.execution_metadata
    }

    /// Returns a lowercase convenience status string.
    ///
    /// This compatibility accessor is useful for lightweight status checks where callers
    /// do not need to pattern match on [`HostTaskOutcome`].
    pub fn status(&self) -> &'static str {
        match self.outcome() {
            HostTaskOutcome::Passed(_) => "passed",
            HostTaskOutcome::PassedWithWarnings(_) => "passed_with_warnings",
            HostTaskOutcome::Failed(_) => "failed",
            HostTaskOutcome::Skipped(_) => "skipped",
        }
    }

    /// Retrieves the success details if the task passed.
    ///
    /// This method extracts the `TaskSuccess` from a `Passed` variant, providing
    /// access to execution results, changes, warnings, and other success metadata.
    ///
    /// # Returns
    ///
    /// `Some(&TaskSuccess)` if this is a `Passed` result, `None` if the task failed
    /// or was skipped.
    pub fn success(&self) -> Option<&TaskSuccess> {
        match self.outcome() {
            HostTaskOutcome::Passed(success) | HostTaskOutcome::PassedWithWarnings(success) => {
                Some(success)
            }
            HostTaskOutcome::Failed(_) | HostTaskOutcome::Skipped(_) => None,
        }
    }

    /// Retrieves the failure details if the task failed.
    ///
    /// This method extracts the `TaskFailure` from a `Failed` variant, providing
    /// access to error information, failure classification, and retry hints.
    ///
    /// # Returns
    ///
    /// `Some(&TaskFailure)` if this is a `Failed` result, `None` if the task passed
    /// or was skipped.
    pub fn failure(&self) -> Option<&TaskFailure> {
        match self.outcome() {
            HostTaskOutcome::Failed(failure) => Some(failure),
            HostTaskOutcome::Passed(_)
            | HostTaskOutcome::PassedWithWarnings(_)
            | HostTaskOutcome::Skipped(_) => None,
        }
    }

    /// Retrieves the skip details if the task was skipped.
    ///
    /// This method extracts the `TaskSkip` from a `Skipped` variant, providing
    /// access to the reason and message explaining why the task was not executed.
    ///
    /// # Returns
    ///
    /// `Some(&TaskSkip)` if this is a `Skipped` result, `None` if the task passed
    /// or failed.
    pub fn skipped_detail(&self) -> Option<&TaskSkip> {
        match self.outcome() {
            HostTaskOutcome::Skipped(skip) => Some(skip),
            HostTaskOutcome::Passed(_)
            | HostTaskOutcome::PassedWithWarnings(_)
            | HostTaskOutcome::Failed(_) => None,
        }
    }

    fn with_execution_timing(
        self,
        started_at: SystemTime,
        finished_at: SystemTime,
        duration_ns: u128,
    ) -> Self {
        let execution_metadata = self
            .execution_metadata
            .clone()
            .with_started_at(started_at)
            .with_finished_at(finished_at)
            .with_duration_ns(duration_ns);
        Self {
            outcome: self.outcome,
            execution_metadata,
        }
    }
}

/// Represents the successful execution of a task on a host.
///
/// `TaskSuccess` captures detailed information about a task that completed successfully,
/// including the execution result, whether changes were made, and any
/// warnings or messages generated during execution. This structure provides a comprehensive
/// view of what happened during task execution, even when the task succeeded.
///
/// # Fields
///
/// * `result` - The structured result data produced by the task, if any. This can contain
///   arbitrary JSON data representing the task's output.
///
/// * `changed` - Indicates whether the task made any changes to the target system. This is
///   important for idempotency tracking and reporting.
///
/// * `diff` - A textual representation of changes made, useful for showing what was modified
///   before and after the task execution.
///
/// * `summary` - A human-readable summary message describing what the task accomplished.
///
/// * `warnings` - A list of warning messages generated during execution. Warnings indicate
///   potential issues that didn't prevent success but may require attention.
///
/// * `messages` - Structured messages with levels (Info, Warning, Error, Debug) that provide
///   detailed execution information beyond simple warnings.
///
/// * `metadata` - Additional structured metadata about the execution, such as version information,
///   configuration details, or other contextual data.
///
/// # Example
///
/// ```rust
/// use genja_core::task::TaskSuccess;
/// use serde_json::json;
///
/// let success = TaskSuccess::new()
///     .with_result(json!({"status": "deployed"}))
///     .with_changed(true)
///     .with_summary("Configuration deployed successfully")
///     .with_warning("Using deprecated configuration format")
///     .with_diff("- old_value\n+ new_value");
///
/// assert!(success.changed());
/// assert_eq!(success.warnings().len(), 1);
/// ```
#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskSuccess {
    result: Option<Value>,
    changed: bool,
    diff: Option<String>,
    summary: Option<String>,
    warnings: Vec<String>,
    messages: Vec<TaskMessage>,
    metadata: Option<Value>,
}

impl TaskSuccess {
    /// Creates a new `TaskSuccess` instance with default values.
    ///
    /// This constructor initializes a `TaskSuccess` with all fields set to their default values:
    /// no result data, no changes made, no diff, no summary, empty warnings and messages lists,
    /// no metadata.
    ///
    /// # Returns
    ///
    /// A new `TaskSuccess` instance with default values for all fields.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the structured result data produced by the task.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The result can contain arbitrary JSON data representing
    /// the task's output, such as configuration details, status information, or any other
    /// structured data relevant to the task execution.
    ///
    /// # Parameters
    ///
    /// * `result` - A `serde_json::Value` containing the structured result data.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the result data set.
    pub fn with_result(mut self, result: Value) -> Self {
        self.result = Some(result);
        self
    }

    /// Sets whether the task made changes to the target system.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The changed flag is important for idempotency tracking
    /// and reporting, indicating whether the task modified the system state or found it
    /// already in the desired state.
    ///
    /// # Parameters
    ///
    /// * `changed` - `true` if the task made changes to the system, `false` if no changes
    ///   were necessary or made.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the changed flag set.
    pub fn with_changed(mut self, changed: bool) -> Self {
        self.changed = changed;
        self
    }

    /// Sets a textual representation of changes made by the task.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The diff typically shows what was modified, often
    /// in a before/after format, making it easy to understand what changed during execution.
    ///
    /// # Parameters
    ///
    /// * `diff` - A textual representation of the changes. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the diff set.
    pub fn with_diff(mut self, diff: impl Into<String>) -> Self {
        self.diff = Some(diff.into());
        self
    }

    /// Sets a human-readable summary message describing what the task accomplished.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The summary provides a concise description of the
    /// task's outcome, useful for logging and reporting.
    ///
    /// # Parameters
    ///
    /// * `summary` - A human-readable summary message. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the summary set.
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Adds a warning message to the list of warnings generated during execution.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. Warnings indicate potential issues that didn't prevent
    /// success but may require attention. Multiple warnings can be added by calling this
    /// method multiple times.
    ///
    /// # Parameters
    ///
    /// * `warning` - A warning message. Can be any type that implements `Into<String>`,
    ///   such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the warning added to the warnings list.
    pub fn with_warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }

    /// Adds a structured message to the list of messages generated during execution.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. Messages provide detailed execution information with
    /// associated severity levels. Multiple messages can be added by calling this method
    /// multiple times.
    ///
    /// # Parameters
    ///
    /// * `message` - A `TaskMessage` containing the message text, severity level, and
    ///   optional code and timestamp.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the message added to the messages list.
    pub fn with_message(mut self, message: TaskMessage) -> Self {
        self.messages.push(message);
        self
    }

    /// Sets additional structured metadata about the execution.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. Metadata can contain arbitrary JSON data such as
    /// version information, configuration details, or other contextual data relevant to
    /// the task execution.
    ///
    /// # Parameters
    ///
    /// * `metadata` - A `serde_json::Value` containing the structured metadata.
    ///
    /// # Returns
    ///
    /// The modified `TaskSuccess` instance with the metadata set.
    pub fn with_metadata(mut self, metadata: Value) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Returns the structured result data produced by the task, if available.
    ///
    /// # Returns
    ///
    /// `Some(&Value)` if result data was set, `None` otherwise.
    pub fn result(&self) -> Option<&Value> {
        self.result.as_ref()
    }

    /// Returns whether the task made changes to the target system.
    ///
    /// # Returns
    ///
    /// `true` if the task made changes, `false` if no changes were made.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Returns the textual representation of changes made, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a diff was set, `None` otherwise.
    pub fn diff(&self) -> Option<&str> {
        self.diff.as_deref()
    }

    /// Returns the task summary message, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a summary was set, `None` otherwise.
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Returns a slice of all warning messages generated during execution.
    ///
    /// # Returns
    ///
    /// A slice containing all warning messages. Returns an empty slice if no warnings
    /// were generated.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns a slice of all structured messages generated during execution.
    ///
    /// # Returns
    ///
    /// A slice containing all `TaskMessage` instances. Returns an empty slice if no
    /// messages were generated.
    pub fn messages(&self) -> &[TaskMessage] {
        &self.messages
    }

    /// Returns the additional structured metadata, if available.
    ///
    /// # Returns
    ///
    /// `Some(&Value)` if metadata was set, `None` otherwise.
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }
}

/// Represents a failed task execution with comprehensive error information and context.
///
/// `TaskFailure` captures detailed information about why a task failed, including the underlying
/// error, failure classification, retry hints, and any warnings or messages collected during
/// execution before the failure occurred. This structure provides rich context for error handling,
/// logging, and determining whether a failed task should be retried.
///
/// The failure information includes structured details about the error, and the
/// ability to downcast to specific error types for specialized error handling.
/// Deadline timeouts add optional facts to `details`, including cancellation
/// requested, whether local cleanup was observed, and cleanup elapsed time.
/// `connection_close_observed` means the local `close()` call returned; the
/// [`Connection`] API cannot confirm that a remote session or operation stopped.
///
/// # Fields
///
/// * `error` - The underlying error that caused the task to fail. This is a thread-safe,
///   reference-counted error that can be downcast to specific error types. Not serialized.
///
/// * `kind` - The classification of the failure (e.g., Connection, Authentication, Timeout).
///   This helps categorize errors for reporting and handling purposes.
///
/// * `error_type` - A string representation of the error's type name, useful for debugging
///   and logging when the actual error type information is needed.
///
/// * `message` - A human-readable error message describing what went wrong. This is typically
///   derived from the error's `Display` implementation.
///
/// * `retryable` - Indicates whether this failure is potentially transient and the task could
///   succeed if retried. This helps automation systems decide retry strategies.
///
/// * `details` - Optional structured data providing additional context about the failure,
///   such as error codes, affected resources, or diagnostic information.
///
/// * `warnings` - A list of warning messages that were generated during execution before the
///   failure occurred. These can provide context about what led to the failure.
///
/// * `messages` - Structured messages with levels (Info, Warning, Error, Debug) that were
///   collected during execution, providing a detailed execution trace up to the point of failure.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{TaskFailure, TaskFailureKind, TaskMessage, MessageLevel};
/// use serde_json::json;
/// use std::io;
///
/// let failure = TaskFailure::new(io::Error::new(io::ErrorKind::TimedOut, "connection timeout"))
///     .with_kind(TaskFailureKind::Timeout)
///     .with_retryable(true)
///     .with_details(json!({"timeout_seconds": 30}))
///     .with_warning("Slow network detected")
///     .with_message(TaskMessage::new(MessageLevel::Error, "Failed to connect to host"));
///
/// assert!(failure.retryable());
/// assert!(matches!(failure.kind(), TaskFailureKind::Timeout));
/// assert_eq!(failure.warnings().len(), 1);
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct TaskFailure {
    #[serde(skip)]
    error: TaskError,
    #[serde(skip)]
    source: Option<TaskFailureSource>,
    kind: TaskFailureKind,
    error_type: String,
    message: String,
    retryable: bool,
    details: Option<Value>,
    warnings: Vec<String>,
    messages: Vec<TaskMessage>,
}

impl TaskFailure {
    /// Creates a new `TaskFailure` instance from an error.
    ///
    /// This constructor wraps any error type that implements the standard `Error` trait
    /// in a `TaskFailure`, capturing the error message and type information. The failure
    /// is initialized with default values: classified as `Internal`, not retryable, with
    /// no additional details, warnings, or messages.
    ///
    /// The error is stored as a thread-safe, reference-counted pointer (`Arc<dyn Error>`),
    /// allowing it to be cloned and shared across threads while preserving the ability
    /// to downcast to the original error type for specialized error handling.
    ///
    /// # Parameters
    ///
    /// * `error` - The error that caused the task to fail. Must implement `Error + Send + Sync + 'static`,
    ///   ensuring it can be safely shared across threads and stored for the lifetime of the program.
    ///
    /// # Returns
    ///
    /// A new `TaskFailure` instance with the error wrapped and default values for all other fields.
    /// The failure kind is set to `Internal`, retryable is `false`, and all optional fields are `None`.
    pub fn new<E>(error: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        let source = Arc::new(error);
        let message = source.to_string();
        let error_type = type_name::<E>().to_string();

        Self {
            kind: TaskFailureKind::Internal,
            error_type: error_type.clone(),
            message,
            error: TaskError {
                error: source.clone(),
                error_type,
                source: Some(source.clone()),
            },
            source: Some(source),
            retryable: false,
            details: None,
            warnings: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// Creates a new `TaskFailure` from any thread-safe `'static` payload.
    ///
    /// This is useful when the failure value does not implement [`Error`] but
    /// still carries meaningful type and display information that should be
    /// stored with the task result.
    pub fn capture<E>(error: E) -> Self
    where
        E: fmt::Debug + fmt::Display + Send + Sync + 'static,
    {
        let source = Arc::new(error);
        let message = source.to_string();
        let error_type = type_name::<E>().to_string();
        let wrapped_error = Arc::new(CapturedTaskFailure {
            message: message.clone(),
        });

        Self {
            kind: TaskFailureKind::Internal,
            error_type: error_type.clone(),
            message,
            error: TaskError {
                error: wrapped_error,
                error_type,
                source: Some(source.clone()),
            },
            source: Some(source),
            retryable: false,
            details: None,
            warnings: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// Creates a new `TaskFailure` from an already-erased task error.
    ///
    /// Failures captured through the task execution boundary default to
    /// [`TaskFailureKind::External`], because the error originated outside the
    /// Genja framework itself.
    pub fn from_task_error(error: TaskError) -> Self {
        Self {
            kind: TaskFailureKind::External,
            error_type: error.error_type().to_string(),
            message: error.to_string(),
            error: error.clone(),
            source: error.source,
            retryable: false,
            details: None,
            warnings: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// Sets the failure classification kind.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The kind categorizes the failure type (e.g., Connection,
    /// Authentication, Timeout) to help with error handling and reporting.
    ///
    /// # Parameters
    ///
    /// * `kind` - The `TaskFailureKind` classification for this failure.
    ///
    /// # Returns
    ///
    /// The modified `TaskFailure` instance with the failure kind set.
    pub fn with_kind(mut self, kind: TaskFailureKind) -> Self {
        self.kind = kind;
        self
    }

    /// Sets whether this failure is retryable.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The retryable flag indicates whether the failure
    /// is potentially transient and the task could succeed if retried.
    ///
    /// # Parameters
    ///
    /// * `retryable` - `true` if the task should be retried after this failure, `false` if
    ///   the failure is permanent and retrying would not help.
    ///
    /// # Returns
    ///
    /// The modified `TaskFailure` instance with the retryable flag set.
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Sets additional structured details about the failure.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The details can contain arbitrary JSON data providing
    /// additional context about the failure, such as error codes, affected resources, or
    /// diagnostic information.
    ///
    /// # Parameters
    ///
    /// * `details` - A `serde_json::Value` containing the structured failure details.
    ///
    /// # Returns
    ///
    /// The modified `TaskFailure` instance with the details set.
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// Adds a warning message to the list of warnings generated before the failure.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. Warnings provide context about what occurred during
    /// execution before the failure happened. Multiple warnings can be added by calling
    /// this method multiple times.
    ///
    /// # Parameters
    ///
    /// * `warning` - A warning message. Can be any type that implements `Into<String>`,
    ///   such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskFailure` instance with the warning added to the warnings list.
    pub fn with_warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }

    /// Adds a structured message to the list of messages generated before the failure.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. Messages provide detailed execution information with
    /// associated severity levels that were collected before the failure occurred. Multiple
    /// messages can be added by calling this method multiple times.
    ///
    /// # Parameters
    ///
    /// * `message` - A `TaskMessage` containing the message text, severity level, and
    ///   optional code and timestamp.
    ///
    /// # Returns
    ///
    /// The modified `TaskFailure` instance with the message added to the messages list.
    pub fn with_message(mut self, message: TaskMessage) -> Self {
        self.messages.push(message);
        self
    }

    /// Attempts to downcast the underlying error to a specific error type.
    ///
    /// This method provides type-safe access to the original error type, allowing
    /// specialized error handling based on the concrete error type. If the underlying
    /// error is of type `E`, this returns a reference to it; otherwise, it returns `None`.
    ///
    /// # Type Parameters
    ///
    /// * `E` - The concrete error type to downcast to. Must implement `Error + 'static`.
    ///
    /// # Returns
    ///
    /// `Some(&E)` if the underlying error is of type `E`, `None` otherwise.
    pub fn downcast_ref<E>(&self) -> Option<&E>
    where
        E: 'static,
    {
        self.source
            .as_ref()
            .and_then(|source| source.downcast_ref::<E>())
    }

    /// Returns a reference to the underlying error as a trait object.
    ///
    /// This method provides access to the error through the `Error` trait interface,
    /// allowing generic error handling without knowing the concrete error type.
    ///
    /// # Returns
    ///
    /// A reference to the underlying error as a trait object implementing
    /// `Error + Send + Sync + 'static`.
    pub fn error(&self) -> &(dyn Error + Send + Sync + 'static) {
        self.error.error()
    }

    /// Returns the type name of the underlying error.
    ///
    /// This method provides the fully qualified type name of the error as a string,
    /// which is useful for debugging and logging when you need to know the concrete
    /// error type without downcasting.
    ///
    /// # Returns
    ///
    /// A string slice containing the fully qualified type name of the error.
    pub fn error_type(&self) -> &str {
        &self.error_type
    }

    /// Returns the human-readable error message.
    ///
    /// This message is derived from the error's `Display` implementation and provides
    /// a description of what went wrong during task execution.
    ///
    /// # Returns
    ///
    /// A string slice containing the error message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the failure classification kind.
    ///
    /// # Returns
    ///
    /// A reference to the `TaskFailureKind` indicating the category of this failure.
    pub fn kind(&self) -> &TaskFailureKind {
        &self.kind
    }

    /// Returns whether this failure is retryable.
    ///
    /// # Returns
    ///
    /// `true` if the task should be retried after this failure, `false` if the failure
    /// is permanent and retrying would not help.
    pub fn retryable(&self) -> bool {
        self.retryable
    }

    /// Returns the additional structured details about the failure, if available.
    ///
    /// # Returns
    ///
    /// `Some(&Value)` if failure details were set, `None` otherwise.
    pub fn details(&self) -> Option<&Value> {
        self.details.as_ref()
    }

    /// Returns a slice of all warning messages generated before the failure.
    ///
    /// # Returns
    ///
    /// A slice containing all warning messages. Returns an empty slice if no warnings
    /// were generated.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns a slice of all structured messages generated before the failure.
    ///
    /// # Returns
    ///
    /// A slice containing all `TaskMessage` instances. Returns an empty slice if no
    /// messages were generated.
    pub fn messages(&self) -> &[TaskMessage] {
        &self.messages
    }
}

/// Represents information about a skipped task execution.
///
/// `TaskSkip` captures details about why a task was not executed on a host.
/// Tasks can be skipped for various reasons, such as conditional logic (when clauses),
/// failed dependencies, maintenance mode, or other runtime conditions that prevent
/// execution. This structure provides both a machine-readable reason and a human-readable
/// message to explain the skip.
///
/// # Fields
///
/// * `reason` - An optional machine-readable reason code or identifier explaining why
///   the task was skipped (e.g., "parent_failed", "condition_not_met", "maintenance_mode").
///
/// * `message` - An optional human-readable message providing additional context about
///   why the task was skipped.
///
/// # Example
///
/// ```rust
/// use genja_core::task::TaskSkip;
///
/// let skip = TaskSkip::new()
///     .with_reason("condition_not_met")
///     .with_message("Host is not in the target environment");
///
/// assert_eq!(skip.reason(), Some("condition_not_met"));
/// assert_eq!(skip.message(), Some("Host is not in the target environment"));
/// ```
#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskSkip {
    reason: Option<String>,
    message: Option<String>,
}

impl TaskSkip {
    /// Creates a new `TaskSkip` instance with default values.
    ///
    /// This constructor initializes a `TaskSkip` with no reason or message set.
    /// Both fields will be `None` until explicitly set using the builder methods.
    ///
    /// # Returns
    ///
    /// A new `TaskSkip` instance with default values (no reason or message).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the machine-readable reason code explaining why the task was skipped.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The reason should be a concise identifier that
    /// can be used programmatically to categorize or filter skipped tasks.
    ///
    /// # Parameters
    ///
    /// * `reason` - A machine-readable reason code or identifier. Can be any type that
    ///   implements `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///   Common examples include "condition_not_met", "parent_failed", or "maintenance_mode".
    ///
    /// # Returns
    ///
    /// The modified `TaskSkip` instance with the reason set.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Sets a human-readable message providing additional context about why the task was skipped.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The message should provide clear, user-friendly
    /// information about why the task was not executed.
    ///
    /// # Parameters
    ///
    /// * `message` - A human-readable explanation message. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// The modified `TaskSkip` instance with the message set.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Returns the machine-readable reason code, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a reason was set, `None` otherwise.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Returns the human-readable message, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a message was set, `None` otherwise.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

/// Represents a structured message generated during task execution.
///
/// `TaskMessage` captures detailed execution information with an associated severity level,
/// allowing tasks to emit structured logs, warnings, errors, and debug information during
/// execution. These messages provide a detailed execution trace that can be used for
/// debugging, auditing, and understanding task behavior beyond simple success or failure.
///
/// Messages can optionally include a machine-readable code for categorization and a
/// timestamp indicating when the message was generated.
///
/// # Fields
///
/// * `level` - The severity level of the message (Info, Warning, Error, Debug).
///
/// * `text` - The human-readable message text describing what occurred.
///
/// * `code` - An optional machine-readable code or identifier for categorizing or
///   filtering messages (e.g., "CONFIG_001", "WARN_DEPRECATED").
///
/// * `timestamp` - An optional timestamp indicating when the message was generated.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{TaskMessage, MessageLevel};
/// use std::time::SystemTime;
///
/// let message = TaskMessage::new(MessageLevel::Warning, "Using deprecated API")
///     .with_code("WARN_DEPRECATED")
///     .with_timestamp(SystemTime::now());
///
/// assert_eq!(message.text(), "Using deprecated API");
/// assert_eq!(message.code(), Some("WARN_DEPRECATED"));
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct TaskMessage {
    level: MessageLevel,
    text: String,
    code: Option<String>,
    timestamp: Option<SystemTime>,
}

impl TaskMessage {
    /// Creates a new `TaskMessage` with the specified severity level and message text.
    ///
    /// This constructor initializes a `TaskMessage` with the provided level and text,
    /// with no code or timestamp set. Additional metadata can be added using the
    /// builder methods `with_code()` and `with_timestamp()`.
    ///
    /// # Parameters
    ///
    /// * `level` - The severity level of the message (Info, Warning, Error, or Debug).
    /// * `text` - The human-readable message text. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types.
    ///
    /// # Returns
    ///
    /// A new `TaskMessage` instance with the specified level and text, and no code
    /// or timestamp set.
    pub fn new(level: MessageLevel, text: impl Into<String>) -> Self {
        Self {
            level,
            text: text.into(),
            code: None,
            timestamp: None,
        }
    }

    /// Sets a machine-readable code for categorizing or filtering the message.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The code can be used to programmatically identify
    /// specific types of messages or group related messages together.
    ///
    /// # Parameters
    ///
    /// * `code` - A machine-readable code or identifier. Can be any type that implements
    ///   `Into<String>`, such as `&str`, `String`, or other string-like types. Common
    ///   examples include "CONFIG_001", "WARN_DEPRECATED", or "ERR_TIMEOUT".
    ///
    /// # Returns
    ///
    /// The modified `TaskMessage` instance with the code set.
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// Sets the timestamp indicating when the message was generated.
    ///
    /// This is a builder method that consumes `self` and returns the modified instance,
    /// allowing for method chaining. The timestamp helps track when events occurred
    /// during task execution.
    ///
    /// # Parameters
    ///
    /// * `timestamp` - The timestamp when the message was generated.
    ///
    /// # Returns
    ///
    /// The modified `TaskMessage` instance with the timestamp set.
    pub fn with_timestamp(mut self, timestamp: SystemTime) -> Self {
        self.timestamp = Some(timestamp);
        self
    }

    /// Returns the severity level of the message.
    ///
    /// # Returns
    ///
    /// A reference to the `MessageLevel` indicating the severity of this message.
    pub fn level(&self) -> &MessageLevel {
        &self.level
    }

    /// Returns the human-readable message text.
    ///
    /// # Returns
    ///
    /// A string slice containing the message text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the machine-readable code, if available.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a code was set, `None` otherwise.
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// Returns the timestamp when the message was generated, if available.
    ///
    /// # Returns
    ///
    /// `Some(SystemTime)` if a timestamp was set, `None` otherwise.
    pub fn timestamp(&self) -> Option<SystemTime> {
        self.timestamp
    }
}

/// Represents the severity level of a task message.
///
/// `MessageLevel` categorizes messages generated during task execution by their importance
/// and purpose. This allows consumers to filter, route, or display messages appropriately
/// based on their severity. The levels follow common logging conventions, from informational
/// messages to debug output.
///
/// # Variants
///
/// * `Info` - Informational messages that describe normal task execution progress or state.
///   These messages provide context about what the task is doing but don't indicate any issues.
///
/// * `Warning` - Warning messages that indicate potential issues or non-ideal conditions that
///   don't prevent task success. These should be reviewed but don't require immediate action.
///
/// * `Error` - Error messages that indicate serious problems, typically associated with task
///   failures. These messages describe what went wrong during execution.
///
/// * `Debug` - Debug messages that provide detailed technical information useful for
///   troubleshooting and development. These are typically more verbose and technical than
///   other message types.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{TaskMessage, MessageLevel};
///
/// let info = TaskMessage::new(MessageLevel::Info, "Starting configuration deployment");
/// let warning = TaskMessage::new(MessageLevel::Warning, "Using deprecated API endpoint");
/// let error = TaskMessage::new(MessageLevel::Error, "Failed to connect to device");
/// let debug = TaskMessage::new(MessageLevel::Debug, "Raw response: {...}");
/// ```
#[derive(Debug, Clone, Serialize)]
pub enum MessageLevel {
    Info,
    Warning,
    Error,
    Debug,
}

/// Categorizes the type of failure that occurred during task execution.
///
/// `TaskFailureKind` provides a classification system for task failures, allowing
/// error handling logic to distinguish between different categories of errors and
/// respond appropriately. This classification helps with error reporting, retry
/// logic, and determining whether failures are transient or permanent.
///
/// # Variants
///
/// * `Connection` - The task failed due to a connection error, such as network
///   unreachability, connection refused, or connection dropped. These failures
///   are often transient and may succeed on retry.
///
/// * `Authentication` - The task failed due to authentication or authorization
///   issues, such as invalid credentials, expired tokens, or insufficient
///   permissions. These typically require credential updates or permission changes.
///
/// * `Validation` - The task failed due to validation errors in input data,
///   configuration, or parameters. This indicates that the task cannot proceed
///   with the provided data and requires correction.
///
/// * `Timeout` - The task failed because it exceeded a time limit. This could
///   indicate slow network conditions, an overloaded target system, or an
///   operation that takes longer than expected. Often retryable.
///
/// * `Command` - The task failed during command execution on the target system,
///   such as a command returning a non-zero exit code or producing unexpected
///   output. This indicates the operation itself failed on the remote system.
///
/// * `Unsupported` - The task failed because the requested operation is not
///   supported by the target system, plugin, or current configuration. This
///   typically indicates a permanent failure that won't succeed on retry.
///
/// * `Internal` - The task failed due to a Genja/framework internal error, such
///   as a programming error, resource exhaustion, or unexpected engine state.
///
/// * `External` - The task failed because a task implementation, plugin, or
///   external dependency returned an error that Genja captured and stored as a
///   host failure.
///
/// # Example
///
/// ```rust
/// use genja_core::task::{TaskFailure, TaskFailureKind};
/// use std::io;
///
/// let connection_failure = TaskFailure::new(
///     io::Error::new(io::ErrorKind::ConnectionRefused, "connection refused")
/// )
/// .with_kind(TaskFailureKind::Connection)
/// .with_retryable(true);
///
/// let auth_failure = TaskFailure::new(
///     io::Error::new(io::ErrorKind::PermissionDenied, "invalid credentials")
/// )
/// .with_kind(TaskFailureKind::Authentication)
/// .with_retryable(false);
///
/// assert!(matches!(connection_failure.kind(), TaskFailureKind::Connection));
/// assert!(matches!(auth_failure.kind(), TaskFailureKind::Authentication));
/// ```
#[derive(Debug, Clone, Serialize)]
pub enum TaskFailureKind {
    Connection,
    Authentication,
    Validation,
    Timeout,
    Command,
    Unsupported,
    Internal,
    External,
}

/// Task-authored idempotency behavior.
///
/// Idempotency is declared by task authors and controls whether Genja should
/// perform convergence checks around normal task execution. It is disabled by
/// default so existing tasks keep their current behavior.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdempotencyMode {
    /// Do not perform idempotency checks.
    #[default]
    Disabled,
    /// Check convergence before invoking the normal task entrypoint.
    Check,
    /// Check convergence before execution and verify convergence after success.
    CheckAndVerify,
}

/// Result of an idempotency convergence check.
///
/// A check reports the host's current convergence state. `Converged` means the
/// desired state is already satisfied. `ChangeRequired` means normal execution
/// should apply the task change. Details are JSON values so they can be
/// serialized in task results and passed through language bindings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdempotencyCheck {
    /// The host is already in the desired state.
    Converged {
        /// Optional human-readable convergence summary.
        summary: Option<String>,
        /// Optional structured convergence details.
        details: Option<Value>,
    },
    /// The host is not yet in the desired state.
    ChangeRequired {
        /// Optional diff describing the remaining change.
        diff: Option<String>,
        /// Optional structured diagnostic details.
        details: Option<Value>,
    },
}

impl IdempotencyCheck {
    /// Create a converged check result with a human-readable summary.
    pub fn converged(summary: impl Into<String>) -> Self {
        Self::Converged {
            summary: Some(summary.into()),
            details: None,
        }
    }

    /// Create a converged check result without a summary.
    pub fn converged_without_summary() -> Self {
        Self::Converged {
            summary: None,
            details: None,
        }
    }

    /// Create a change-required check result with a human-readable diff.
    pub fn change_required(diff: impl Into<String>) -> Self {
        Self::ChangeRequired {
            diff: Some(diff.into()),
            details: None,
        }
    }

    /// Create a change-required check result without a diff.
    pub fn change_required_without_diff() -> Self {
        Self::ChangeRequired {
            diff: None,
            details: None,
        }
    }

    /// Attach structured JSON details to this check result.
    pub fn with_details(mut self, value: Value) -> Self {
        match &mut self {
            Self::Converged { details, .. } | Self::ChangeRequired { details, .. } => {
                *details = Some(value);
            }
        }
        self
    }
}

const IDEMPOTENCY_RETRY_CONVERGED_WARNING: &str = "Task converged after a failed retry attempt; previous attempts may have partially changed state or skipped finalization steps.";

fn converged_check_to_host_result(
    summary: Option<String>,
    details: Option<Value>,
    attempts: usize,
) -> HostTaskResult {
    let mut success = TaskSuccess::new().with_changed(false);
    if let Some(summary) = summary {
        success = success.with_summary(summary);
    }

    if attempts > 1 {
        let mut idempotency = json!({
            "state": "converged",
            "converged_after_retry": true,
            "previous_attempts_may_have_changed_state": true,
            "previous_attempts_may_have_skipped_finalization": true,
        });
        if let Some(details) = details {
            idempotency["details"] = details;
        }
        success = success
            .with_warning(IDEMPOTENCY_RETRY_CONVERGED_WARNING)
            .with_metadata(json!({
                "idempotency": idempotency,
            }));
        return HostTaskResult::passed_with_warnings(success);
    }

    if let Some(details) = details {
        success = success.with_metadata(json!({
            "idempotency": {
                "state": "converged",
                "details": details,
            }
        }));
    }
    HostTaskResult::passed(success)
}

fn failed_verification_check_to_host_result(
    diff: Option<String>,
    details: Option<Value>,
) -> HostTaskResult {
    let failure_details = json!({
        "application_completed": true,
        "configuration_may_have_changed": true,
        "remaining_diff": diff,
        "idempotency": {
            "state": "change_required",
            "details": details,
        },
    });
    HostTaskResult::failed(
        TaskFailure::new(crate::GenjaError::Message(
            "Configuration did not converge after application".to_string(),
        ))
        .with_kind(TaskFailureKind::Validation)
        .with_details(failure_details),
    )
}

/// Build execution metadata for a requested session verification attempt.
fn session_verification_metadata(
    attempts: usize,
    new_session_established: bool,
) -> SessionVerificationMetadata {
    SessionVerificationMetadata::new(true, attempts, new_session_established)
}

/// Build execution metadata for a requested verification that was rejected before attempts.
fn session_verification_not_run_metadata() -> SessionVerificationMetadata {
    session_verification_metadata(0, false)
}

/// Attach session verification metadata to an existing host result.
fn with_session_verification_metadata(
    mut host_result: HostTaskResult,
    metadata: SessionVerificationMetadata,
) -> HostTaskResult {
    *host_result.execution_metadata_mut() = host_result
        .execution_metadata()
        .clone()
        .with_session_verification(metadata);
    host_result
}

/// Build the host-scoped connection failure returned after replacement attempts are exhausted.
fn session_verification_connection_failure(
    attempts: usize,
    new_session_established: bool,
) -> HostTaskResult {
    HostTaskResult::failed(
        TaskFailure::new(crate::GenjaError::Message(
            "a new management session could not be established after applying the change; the original task may already have applied its change and automatic rollback is unavailable"
                .to_string(),
        ))
        .with_kind(TaskFailureKind::Connection)
        .with_retryable(false)
        .with_details(json!({
            "change_may_have_been_applied": true,
            "session_verification_attempts": attempts,
            "new_session_established": new_session_established,
            "rollback_available": false,
        })),
    )
}

/// Preserve typed setup/retirement diagnostics alongside verification failure.
fn session_verification_setup_failure(
    attempts: usize,
    error: Option<&crate::GenjaError>,
) -> HostTaskResult {
    let mut result = session_verification_connection_failure(attempts, false);
    if let Some(crate::GenjaError::ConnectionSetup(error)) = error {
        let failure = match &mut result.outcome {
            HostTaskOutcome::Failed(failure) => failure,
            _ => unreachable!("verification setup failure"),
        };
        let details = failure
            .details
            .as_mut()
            .expect("verification failure details");
        details["connection_setup_error"] =
            json!({"kind": error.kind(), "message": error.message()});
        if let Some(close) = error.cleanup_close() {
            details["connection_close"] = json!(close);
        }
        details["local_termination_confirmed"] = json!(error.local_termination_confirmed());
    }
    result
}

/// Build the host-scoped validation failure returned for invalid manual task metadata.
fn session_verification_validation_failure(message: impl Into<String>) -> HostTaskResult {
    with_session_verification_metadata(
        HostTaskResult::failed(
            TaskFailure::new(crate::GenjaError::Message(message.into()))
                .with_kind(TaskFailureKind::Validation),
        ),
        session_verification_not_run_metadata(),
    )
}

/// Validate session verification metadata that macro-authored tasks normally reject earlier.
fn validate_session_verification_request(
    task: &dyn Task,
    connection_resolver: Option<&dyn TaskConnectionResolver>,
    dry_run: bool,
) -> Option<HostTaskResult> {
    let config = task.session_verification_config()?;

    if dry_run {
        return None;
    }

    if config.max_attempts() == 0 {
        return Some(session_verification_validation_failure(
            "session verification max_attempts must be greater than 0",
        ));
    }

    if task.connection_plugin_name().is_none() {
        return Some(session_verification_validation_failure(
            "session verification requires a connection plugin",
        ));
    }

    if connection_resolver.is_none() {
        return Some(session_verification_validation_failure(
            "session verification requires a task connection resolver",
        ));
    }

    None
}

/// Return whether the final task result requires post-change session verification.
fn should_attempt_session_verification(
    task: &dyn Task,
    host_result: &HostTaskResult,
    dry_run: bool,
) -> bool {
    task.session_verification_config().is_some()
        && !dry_run
        && host_result.is_passed()
        && host_result
            .success()
            .map(TaskSuccess::changed)
            .unwrap_or(false)
}

/// Preserve required-verification failure when shutdown stops further setup.
fn shutdown_verification_failure(attempts: usize) -> HostTaskResult {
    let error =
        crate::GenjaError::Message("manager shutdown prevented session verification".into());
    with_session_verification_metadata(
        session_verification_setup_failure(attempts, Some(&error)),
        session_verification_metadata(attempts, false),
    )
}

/// Replace the task connection until a fresh session is established or attempts are exhausted.
async fn verify_replacement_session(
    task: &dyn Task,
    hostname: &str,
    connection_resolver: &dyn TaskConnectionResolver,
    config: &SessionVerificationConfig,
    task_attempt: usize,
    deadline: Option<TaskDeadline>,
    previous: Option<&ConnectionHandle>,
) -> Result<(SessionVerificationMetadata, Option<ConnectionLease>), HostTaskResult> {
    let max_attempts = config.max_attempts();
    let mut last_error = None;

    for attempt in 1..=max_attempts {
        if connection_resolver.shutdown_requested() {
            return Err(shutdown_verification_failure(attempt - 1));
        }
        if let Some(timeout_result) =
            deadline_failure_if_expired(deadline, "fresh_session_verification", task_attempt, true)
        {
            return Err(with_session_verification_metadata(
                timeout_result,
                session_verification_metadata(attempt - 1, false),
            ));
        }
        if let Some(deadline) = deadline {
            trace!(
                "replacement session attempt {attempt} starts with {}ms remaining",
                deadline.remaining().as_millis()
            );
        }
        match within_deadline(
            deadline,
            connection_resolver.replace_task_connection_lease(task, hostname, previous),
        )
        .await
        {
            Ok(Ok(Some(connection))) => {
                return Ok((
                    session_verification_metadata(attempt, true),
                    Some(connection),
                ));
            }
            Ok(Ok(None)) => {
                last_error = Some(crate::GenjaError::Message(
                    "task connection resolver did not return a replacement connection".to_string(),
                ));
            }
            Ok(Err(error)) => {
                let unsafe_cleanup = matches!(&error,
                    crate::GenjaError::ConnectionSetup(error) if !error.local_termination_confirmed());
                last_error = Some(error);
                if unsafe_cleanup {
                    return Err(with_session_verification_metadata(
                        session_verification_setup_failure(attempt, last_error.as_ref()),
                        session_verification_metadata(attempt, false),
                    ));
                }
            }
            Err(()) => {
                return Err(with_session_verification_metadata(
                    task_deadline_failure(
                        deadline.expect("expired verification requires a deadline"),
                        "fresh_session_verification",
                        task_attempt,
                        false,
                    ),
                    session_verification_metadata(attempt, false),
                ));
            }
        }

        if let Some(timeout_result) =
            deadline_failure_if_expired(deadline, "fresh_session_verification", task_attempt, true)
        {
            return Err(with_session_verification_metadata(
                timeout_result,
                session_verification_metadata(attempt, false),
            ));
        }

        let wait_expired = if attempt < max_attempts && config.delay_ms() > 0 {
            tokio::select! {
                result = within_deadline(deadline, sleep(Duration::from_millis(config.delay_ms()))) => result.is_err(),
                _ = connection_resolver.wait_for_shutdown() => return Err(shutdown_verification_failure(attempt)),
            }
        } else {
            false
        };
        if wait_expired {
            return Err(with_session_verification_metadata(
                task_deadline_failure(
                    deadline.expect("expired verification wait requires a deadline"),
                    "verification_wait",
                    task_attempt,
                    true,
                ),
                session_verification_metadata(attempt, false),
            ));
        }
    }

    if let Some(error) = &last_error {
        warn!(
            "session verification failed for task '{}' on host '{}' after {} attempt(s): {}",
            task.name(),
            hostname,
            max_attempts,
            error
        );
    }

    Err(with_session_verification_metadata(
        session_verification_setup_failure(max_attempts, last_error.as_ref()),
        session_verification_metadata(max_attempts, false),
    ))
}

/// Return whether `CheckAndVerify` post-check should wait for a replacement connection.
fn should_defer_idempotency_post_check(
    task: &dyn Task,
    host_result: &HostTaskResult,
    dry_run: bool,
) -> bool {
    matches!(task.idempotency_mode(), IdempotencyMode::CheckAndVerify)
        && should_attempt_session_verification(task, host_result, dry_run)
}

/// Run the `CheckAndVerify` post-check through the replacement connection.
async fn run_replacement_idempotency_post_check(
    task: Arc<dyn Task>,
    host: &Host,
    original_result: HostTaskResult,
    replacement_connection: Option<ConnectionHandle>,
    execution_context: TaskExecutionContext,
    attempt: usize,
    control: AsyncTaskControl,
) -> HostTaskResult {
    let AsyncTaskControl {
        deadline,
        work_state: async_work_state,
        task_admission,
    } = control;
    if let Some(timeout_result) =
        deadline_failure_if_expired(deadline, "verification_post_check", attempt, true)
    {
        return timeout_result;
    }
    if let Some(deadline) = deadline {
        trace!(
            "replacement post-check starts with {}ms remaining",
            deadline.remaining().as_millis()
        );
    }
    let check_result = match task.execution_mode() {
        TaskExecutionMode::Async => {
            let mut runtime_context =
                TaskRuntimeContext::from_handle(execution_context, replacement_connection)
                    .with_current_attempt(attempt)
                    .with_task_usage(task_admission.as_ref());
            if let Some(state) = async_work_state {
                runtime_context = runtime_context.with_async_work_state(state);
            }
            match within_deadline(deadline, task.check_async(host, &runtime_context)).await {
                Ok(result) => result,
                Err(()) => {
                    return task_deadline_failure(
                        deadline.expect("expired post-check requires a deadline"),
                        "verification_post_check",
                        attempt,
                        false,
                    );
                }
            }
        }
        TaskExecutionMode::Blocking => {
            let execution_usage = match replacement_connection
                .as_ref()
                .map(ConnectionHandle::retain_usage)
                .transpose()
            {
                Ok(usage) => usage,
                Err(error) => return HostTaskResult::failed(TaskFailure::new(error)),
            };
            let blocking_context = BlockingTaskRuntimeContext::from_handle(
                execution_context,
                replacement_connection,
                Handle::current(),
            )
            .with_current_attempt(attempt);
            let host = host.clone();
            match task::spawn_blocking(move || {
                let _execution_usage = execution_usage;
                let _task_admission = task_admission;
                task.check(&host, &blocking_context)
            })
            .await
            {
                Ok(result) => {
                    if let Some(timeout_result) = deadline_failure_if_expired(
                        deadline,
                        "verification_post_check",
                        attempt,
                        true,
                    ) {
                        return timeout_result;
                    }
                    result
                }
                Err(err) => Err(TaskError::new(std::io::Error::other(format!(
                    "blocking task join error: {err}"
                )))),
            }
        }
    };

    match check_result {
        Ok(IdempotencyCheck::Converged { .. }) => original_result,
        Ok(IdempotencyCheck::ChangeRequired { diff, details }) => {
            failed_verification_check_to_host_result(diff, details)
        }
        Err(error) => HostTaskResult::failed(TaskFailure::from_task_error(error)),
    }
}

/// Host and execution state retained across fresh-session verification.
struct VerificationContext<'a> {
    hostname: &'a str,
    host: &'a Host,
    connection_resolver: Option<&'a dyn TaskConnectionResolver>,
    execution: TaskExecutionContext,
    dry_run: bool,
    attempts: usize,
    deadline: Option<TaskDeadline>,
    async_work_state: Option<Arc<AsyncWorkState>>,
    task_admission: Option<crate::inventory::ConnectionTaskGuard>,
}

/// Verify a changed task on a fresh connection after task retries finish.
///
/// Retrying the fresh connection and checking convergence do not rerun the task
/// or change its attempt count. Preserve session-verification metadata if the
/// convergence check produces a new result.
async fn verify_after_retries(
    task: &Arc<dyn Task>,
    mut host_result: HostTaskResult,
    context: VerificationContext<'_>,
    cleanup_connection: &mut Option<ConnectionHandle>,
) -> HostTaskResult {
    let VerificationContext {
        hostname,
        host,
        connection_resolver,
        execution,
        dry_run,
        attempts,
        deadline,
        async_work_state,
        task_admission,
    } = context;
    if is_deadline_timeout_result(&host_result) {
        return host_result;
    }
    if let Some(timeout_result) =
        deadline_failure_if_expired(deadline, "verification", attempts, true)
    {
        return timeout_result;
    }
    if !should_attempt_session_verification(task.as_ref(), &host_result, dry_run) {
        return host_result;
    }

    let config = task
        .session_verification_config()
        .expect("session verification config should exist when verification is required");
    let connection_resolver = connection_resolver
        .expect("session verification request validation should require a resolver");
    match verify_replacement_session(
        task.as_ref(),
        hostname,
        connection_resolver,
        config,
        attempts,
        deadline,
        cleanup_connection.as_ref(),
    )
    .await
    {
        Ok((metadata, replacement_connection)) => {
            *cleanup_connection = replacement_connection.as_ref().map(ConnectionLease::handle);
            host_result = with_session_verification_metadata(host_result, metadata);
            if let Some(timeout_result) =
                deadline_failure_if_expired(deadline, "fresh_session_verification", attempts, true)
            {
                return with_session_verification_metadata(timeout_result, metadata);
            }
            if matches!(task.idempotency_mode(), IdempotencyMode::CheckAndVerify) {
                host_result = run_replacement_idempotency_post_check(
                    Arc::clone(task),
                    host,
                    host_result,
                    cleanup_connection.clone(),
                    execution,
                    attempts,
                    AsyncTaskControl {
                        deadline,
                        work_state: async_work_state,
                        task_admission,
                    },
                )
                .await;
                host_result = with_session_verification_metadata(host_result, metadata);
            }
        }
        Err(failure_result) => {
            host_result = failure_result;
        }
    }

    host_result
}

/// Record a host result after an early exit or the completed retry lifecycle.
enum HostResultCompletion {
    BeforeAttempts,
    ConnectionBeforeAttempts,
    DeadlineBeforeAttempts,
    AfterRetries {
        attempts: usize,
        settings: RetrySettings,
    },
}

/// Shared host, timing, and processor inputs used when recording a result.
#[derive(Clone, Copy)]
struct HostResultRecording<'a> {
    connection_options: &'a ConnectionOpenOptions,
    cleanup_budget: &'a ConnectionCleanupBudget,
    hostname: &'a str,
    started_at: SystemTime,
    processor_context: &'a TaskProcessorContext,
    processors: &'a [Arc<dyn TaskProcessor>],
    dry_run: bool,
    deadline: Option<TaskDeadline>,
}

/// A result finalized before the task-attempt loop begins.
struct EarlyHostResult<'a> {
    result: HostTaskResult,
    finished_at: SystemTime,
    recording: HostResultRecording<'a>,
    completion: HostResultCompletion,
}

/// Inputs retained after the attempt loop for one host's final result.
struct PostRetryFinalization<'a> {
    verification: VerificationContext<'a>,
    recording: HostResultRecording<'a>,
    settings: RetrySettings,
    connection_for_cleanup: Option<ConnectionHandle>,
}

fn record_host_result(
    results: &mut TaskResults,
    mut host_result: HostTaskResult,
    finished_at: SystemTime,
    recording: HostResultRecording<'_>,
    completion: HostResultCompletion,
) -> Result<(), crate::GenjaError> {
    let HostResultRecording {
        connection_options,
        cleanup_budget: _,
        hostname,
        started_at,
        processor_context,
        processors,
        dry_run,
        deadline,
    } = recording;
    let duration_ns = finished_at
        .duration_since(started_at)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    results.record_execution_timing(started_at, finished_at);

    if matches!(completion, HostResultCompletion::AfterRetries { .. }) {
        if let Some(failure) = host_result.failure() {
            warn!(
                "task '{}' failed for host '{}': {}",
                processor_context.task_name(),
                hostname,
                failure.message()
            );
        }
        if let Some(skip) = host_result.skipped_detail() {
            info!(
                "task '{}' skipped for host '{}' reason='{}' message='{}'",
                processor_context.task_name(),
                hostname,
                skip.reason().unwrap_or("none"),
                skip.message().unwrap_or("")
            );
        }
    }

    let status = host_result.status();
    if let Some(connection) = connection_options.execution_metadata() {
        host_result.execution_metadata.connection = Some(connection);
    }
    let (attempts, retry_exhausted) = match completion {
        HostResultCompletion::BeforeAttempts => (1, false),
        HostResultCompletion::DeadlineBeforeAttempts
        | HostResultCompletion::ConnectionBeforeAttempts => (0, false),
        HostResultCompletion::AfterRetries { attempts, settings } => (
            attempts,
            !is_deadline_timeout_result(&host_result)
                && settings.retry_exhausted(&host_result, attempts),
        ),
    };
    host_result = host_result.with_execution_timing(started_at, finished_at, duration_ns);
    *host_result.execution_metadata_mut() = host_result
        .execution_metadata()
        .clone()
        .with_attempts(attempts)
        .with_retried(attempts > 1)
        .with_retry_exhausted(retry_exhausted)
        .with_dry_run(dry_run);

    if matches!(completion, HostResultCompletion::AfterRetries { .. }) {
        let duration_display = host_result
            .execution_metadata()
            .duration_display()
            .unwrap_or_else(|| format_duration_display(duration_ns));
        info!(
            "finished task '{}' for host '{}' with status={} duration_ms={} duration={}",
            processor_context.task_name(),
            hostname,
            status,
            duration_ns / 1_000_000,
            duration_display
        );
    }

    for processor in processors {
        processor.on_instance_finish(processor_context, &mut host_result)?;
    }
    if !is_deadline_timeout_result(&host_result) {
        if let Some(mut timeout_result) =
            deadline_failure_if_expired(deadline, "instance_finish", attempts, true)
        {
            let finished_at = SystemTime::now();
            let duration_ns = finished_at
                .duration_since(started_at)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            results.record_execution_timing(started_at, finished_at);
            timeout_result =
                timeout_result.with_execution_timing(started_at, finished_at, duration_ns);
            *timeout_result.execution_metadata_mut() = host_result
                .execution_metadata()
                .clone()
                .with_started_at(started_at)
                .with_finished_at(finished_at)
                .with_duration_ns(duration_ns)
                .with_retry_exhausted(false);
            host_result = timeout_result;
        }
    }
    results.insert_host_result(hostname, host_result);
    Ok(())
}

/// Execute one task attempt, including dry-run and immediate convergence checks.
async fn run_task_attempt(
    task: Arc<dyn Task>,
    host: &Host,
    connection: Option<ConnectionHandle>,
    execution_context: TaskExecutionContext,
    attempt: usize,
    dry_run: bool,
    control: AsyncTaskControl,
) -> HostTaskResult {
    let AsyncTaskControl {
        deadline,
        work_state: async_work_state,
        task_admission,
    } = control;
    if let Some(deadline) = deadline {
        trace!(
            "task attempt {attempt} starts with {}ms remaining",
            deadline.remaining().as_millis()
        );
    }
    let result = match task.execution_mode() {
        TaskExecutionMode::Async => {
            let phase = std::sync::atomic::AtomicU8::new(if dry_run { 3 } else { 0 });
            let work = async {
                let mut runtime_context =
                    TaskRuntimeContext::from_handle(execution_context, connection)
                        .with_current_attempt(attempt)
                        .with_dry_run(dry_run)
                        .with_task_usage(task_admission.as_ref());
                if let Some(state) = async_work_state {
                    runtime_context = runtime_context.with_async_work_state(state);
                }
                if dry_run {
                    task.dry_run_async(host, &runtime_context).await
                } else {
                    match task.idempotency_mode() {
                        IdempotencyMode::Disabled => task.start_async(host, &runtime_context).await,
                        IdempotencyMode::Check | IdempotencyMode::CheckAndVerify => {
                            phase.store(1, std::sync::atomic::Ordering::Relaxed);
                            match task.check_async(host, &runtime_context).await {
                                Ok(IdempotencyCheck::Converged { summary, details }) => {
                                    Ok(converged_check_to_host_result(summary, details, attempt))
                                }
                                Ok(IdempotencyCheck::ChangeRequired { .. }) => {
                                    if runtime_context
                                        .retain_task_usage()
                                        .is_some_and(|guard| guard.is_shutting_down())
                                    {
                                        return Ok(HostTaskResult::skipped_with_reason(
                                            "manager_shutdown",
                                        ));
                                    }
                                    phase.store(0, std::sync::atomic::Ordering::Relaxed);
                                    match task.start_async(host, &runtime_context).await {
                                        Ok(host_result) => {
                                            if matches!(
                                                task.idempotency_mode(),
                                                IdempotencyMode::CheckAndVerify
                                            ) && host_result.is_passed()
                                                && !should_defer_idempotency_post_check(
                                                    task.as_ref(),
                                                    &host_result,
                                                    dry_run,
                                                )
                                            {
                                                phase
                                                    .store(2, std::sync::atomic::Ordering::Relaxed);
                                                match task.check_async(host, &runtime_context).await
                                                {
                                                    Ok(IdempotencyCheck::Converged { .. }) => {
                                                        Ok(host_result)
                                                    }
                                                    Ok(IdempotencyCheck::ChangeRequired {
                                                        diff,
                                                        details,
                                                    }) => Ok(
                                                        failed_verification_check_to_host_result(
                                                            diff, details,
                                                        ),
                                                    ),
                                                    Err(error) => Err(error),
                                                }
                                            } else {
                                                Ok(host_result)
                                            }
                                        }
                                        Err(error) => Err(error),
                                    }
                                }
                                Err(error) => Err(error),
                            }
                        }
                    }
                }
            };
            match within_deadline(deadline, work).await {
                Ok(result) => result,
                Err(()) => {
                    let phase = match phase.load(std::sync::atomic::Ordering::Relaxed) {
                        1 => "convergence_check",
                        2 => "post_check",
                        3 => "dry_run",
                        _ => "task_attempt",
                    };
                    return task_deadline_failure(
                        deadline.expect("expired work requires a deadline"),
                        phase,
                        attempt,
                        false,
                    );
                }
            }
        }
        TaskExecutionMode::Blocking => {
            let phase = Arc::new(std::sync::atomic::AtomicU8::new(if dry_run {
                3
            } else {
                0
            }));
            let execution_usage = match connection
                .as_ref()
                .map(ConnectionHandle::retain_usage)
                .transpose()
            {
                Ok(usage) => usage,
                Err(error) => return HostTaskResult::failed(TaskFailure::new(error)),
            };
            let work_phase = Arc::clone(&phase);
            let blocking_context = BlockingTaskRuntimeContext::from_handle(
                execution_context,
                connection,
                Handle::current(),
            )
            .with_current_attempt(attempt)
            .with_dry_run(dry_run);
            let host = host.clone();
            match task::spawn_blocking(move || {
                let _execution_usage = execution_usage;
                let _task_admission = task_admission;
                if dry_run {
                    task.dry_run(&host, &blocking_context)
                } else {
                    match task.idempotency_mode() {
                        IdempotencyMode::Disabled => task.start(&host, &blocking_context),
                        IdempotencyMode::Check | IdempotencyMode::CheckAndVerify => {
                            work_phase.store(1, std::sync::atomic::Ordering::Relaxed);
                            match task.check(&host, &blocking_context) {
                                Ok(IdempotencyCheck::Converged { summary, details }) => {
                                    Ok(converged_check_to_host_result(summary, details, attempt))
                                }
                                Ok(IdempotencyCheck::ChangeRequired { .. }) => {
                                    if _task_admission
                                        .as_ref()
                                        .is_some_and(|guard| guard.is_shutting_down())
                                    {
                                        return Ok(HostTaskResult::skipped_with_reason(
                                            "manager_shutdown",
                                        ));
                                    }
                                    if let Some(deadline) = deadline.filter(|d| d.expired()) {
                                        return Ok(task_deadline_failure(
                                            deadline,
                                            "convergence_check",
                                            attempt,
                                            true,
                                        ));
                                    }
                                    work_phase.store(0, std::sync::atomic::Ordering::Relaxed);
                                    let host_result = task.start(&host, &blocking_context)?;
                                    if matches!(
                                        task.idempotency_mode(),
                                        IdempotencyMode::CheckAndVerify
                                    ) && host_result.is_passed()
                                        && !should_defer_idempotency_post_check(
                                            task.as_ref(),
                                            &host_result,
                                            dry_run,
                                        )
                                    {
                                        if let Some(deadline) = deadline.filter(|d| d.expired()) {
                                            return Ok(task_deadline_failure(
                                                deadline,
                                                "task_attempt",
                                                attempt,
                                                true,
                                            ));
                                        }
                                        work_phase.store(2, std::sync::atomic::Ordering::Relaxed);
                                        match task.check(&host, &blocking_context) {
                                            Ok(IdempotencyCheck::Converged { .. }) => {
                                                Ok(host_result)
                                            }
                                            Ok(IdempotencyCheck::ChangeRequired {
                                                diff,
                                                details,
                                            }) => Ok(failed_verification_check_to_host_result(
                                                diff, details,
                                            )),
                                            Err(error) => Err(error),
                                        }
                                    } else {
                                        Ok(host_result)
                                    }
                                }
                                Err(error) => Err(error),
                            }
                        }
                    }
                }
            })
            .await
            {
                Ok(result) => {
                    let phase = match phase.load(std::sync::atomic::Ordering::Relaxed) {
                        1 => "convergence_check",
                        2 => "post_check",
                        3 => "dry_run",
                        _ => "task_attempt",
                    };
                    if let Some(timeout_result) =
                        deadline_failure_if_expired(deadline, phase, attempt, true)
                    {
                        return timeout_result;
                    }
                    result
                }
                Err(err) => Err(TaskError::new(std::io::Error::other(format!(
                    "blocking task join error: {err}"
                )))),
            }
        }
    };

    match result {
        Ok(host_result) => host_result,
        Err(error) => HostTaskResult::failed(TaskFailure::from_task_error(error)),
    }
}

/// Run task attempts with the resolved built-in retry policy for one host.
struct TaskRetryLoop<'a> {
    task: Arc<dyn Task>,
    hostname: &'a str,
    host: &'a Host,
    connection: Option<ConnectionHandle>,
    processor_context: &'a TaskProcessorContext,
    processors: &'a [Arc<dyn TaskProcessor>],
    depth: usize,
    run_options: TaskRunOptions,
    settings: RetrySettings,
    policy: ResolvedRetryPolicy,
    deadline: Option<TaskDeadline>,
    async_work_state: Option<Arc<AsyncWorkState>>,
    task_admission: Option<crate::inventory::ConnectionTaskGuard>,
}

impl TaskRetryLoop<'_> {
    async fn run(self) -> Result<(HostTaskResult, usize), crate::GenjaError> {
        let mut attempts = 0;
        let mut previous_result = None;
        let host_result = loop {
            if self
                .task_admission
                .as_ref()
                .is_some_and(|guard| guard.is_shutting_down())
            {
                break previous_result
                    .take()
                    .unwrap_or_else(|| HostTaskResult::skipped_with_reason("manager_shutdown"));
            }
            let next_attempt = attempts + 1;
            if let Some(timeout_result) = deadline_failure_if_expired(
                self.deadline,
                if attempts == 0 {
                    "task_attempt"
                } else {
                    "retry_wait"
                },
                attempts,
                true,
            ) {
                break timeout_result;
            }
            for processor in self.processors {
                processor.on_instance_start(self.processor_context)?;
            }
            if let Some(timeout_result) =
                deadline_failure_if_expired(self.deadline, "instance_start", attempts, true)
            {
                break timeout_result;
            }
            attempts = next_attempt;

            let host_result = run_task_attempt(
                Arc::clone(&self.task),
                self.host,
                self.connection.clone(),
                TaskExecutionContext::new(self.depth, self.run_options.max_depth()),
                attempts,
                self.run_options.dry_run(),
                AsyncTaskControl {
                    deadline: self.deadline,
                    work_state: self.async_work_state.clone(),
                    task_admission: self.task_admission.clone(),
                },
            )
            .await;
            if is_deadline_timeout_result(&host_result) {
                break host_result;
            }
            if let Some(timeout_result) =
                deadline_failure_if_expired(self.deadline, "task_attempt", attempts, true)
            {
                break timeout_result;
            }

            if self
                .task_admission
                .as_ref()
                .is_some_and(|guard| guard.is_shutting_down())
            {
                break host_result;
            }
            if let TaskRetryDecision::RetryAfter(delay) = self.settings.decide(
                self.policy.as_policy(),
                &host_result,
                attempts,
                self.task.idempotency_mode(),
            ) {
                if let Some(failure) = host_result.failure() {
                    warn!(
                        "retrying task '{}' for host '{}' after attempt {}/{}: {}",
                        self.task.name(),
                        self.hostname,
                        attempts,
                        self.settings.max_attempts(),
                        failure.message()
                    );
                }
                if !delay.is_zero() {
                    if let Some(deadline) = self.deadline {
                        trace!(
                            "retry wait starts with {}ms remaining",
                            deadline.remaining().as_millis()
                        );
                    }
                    let waited = if let Some(guard) = &self.task_admission {
                        tokio::select! { result = within_deadline(self.deadline, sleep(delay)) => result,
                        _ = guard.wait_stopped() => break host_result }
                    } else {
                        within_deadline(self.deadline, sleep(delay)).await
                    };
                    if waited.is_err() {
                        break task_deadline_failure(
                            self.deadline
                                .expect("expired retry wait requires a deadline"),
                            "retry_wait",
                            attempts,
                            true,
                        );
                    }
                }
                previous_result = Some(host_result);
                continue;
            }

            break host_result;
        };

        Ok((host_result, attempts))
    }
}

/// Task metadata required for execution.
///
/// Task authoring macros such as `#[genja_task(...)]` implement this trait
/// automatically. You only need to implement it manually when you are building
/// a `Task` implementation without the macro.
pub trait TaskInfo {
    /// Return the task's name.
    fn name(&self) -> &str;

    /// Return the task's connection plugin name, if the task needs a connection.
    fn connection_plugin_name(&self) -> Option<&str> {
        None
    }

    /// Build the task's connection key for a host, if the task needs a connection.
    fn get_connection_key(&self, hostname: &str) -> Option<crate::inventory::ConnectionKey> {
        self.connection_plugin_name()
            .map(|plugin_name| crate::inventory::ConnectionKey::new(hostname, plugin_name))
    }

    /// Return the task's options payload, if set.
    fn options(&self) -> Option<&Value> {
        None
    }

    /// Return processor plugin names selected for this task.
    fn processor_names(&self) -> Vec<&str> {
        Vec::new()
    }

    /// Return task-specific retry metadata, if set.
    fn retry_config(&self) -> Option<&TaskRetryConfig> {
        None
    }

    /// Return this task's own timeout, if declared.
    ///
    /// This value takes precedence over invocation and runner defaults and is
    /// not inherited by sub-tasks. Blocking tasks with a declared timeout
    /// are rejected before connection setup.
    fn task_timeout(&self) -> Option<Duration> {
        None
    }

    /// Return task-specific post-change session verification metadata, if set.
    fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
        None
    }

    /// Return whether this task declares support for dry-run execution.
    fn supports_dry_run(&self) -> bool {
        false
    }

    /// Return the task-authored idempotency mode.
    fn idempotency_mode(&self) -> IdempotencyMode {
        IdempotencyMode::Disabled
    }
}

/// Sub-task provider interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskExecutionMode {
    Blocking,
    Async,
}

/// Runtime options for executing a task or ordered task list.
///
/// These options represent operator-selected execution behavior for a single
/// invocation. Task metadata declares what a task supports; run options declare
/// what the runtime should request. Use [`TaskRunOptions::with_dry_run`] to
/// request dry-run execution for tasks that declare dry-run support. An optional
/// task timeout overrides the runner default for this invocation. Subtask
/// continuation defaults to [`SubtaskContinuation::OnParentSuccess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRunOptions {
    max_depth: usize,
    dry_run: bool,
    task_timeout: Option<Duration>,
    subtask_continuation: SubtaskContinuation,
}

/// Whether a task's subtasks continue after that task completes on a host.
///
/// This choice applies independently at each parent-subtask boundary and does
/// not control later root tasks in an ordered task list. Deadline and cleanup
/// safeguards take precedence over either mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SubtaskContinuation {
    /// Continue to subtasks after any parent result.
    Always,
    /// Continue only after a final `Passed` or `PassedWithWarnings` parent result.
    /// This is the default; retries or recovery finish before this decision.
    #[default]
    OnParentSuccess,
}

impl SubtaskContinuation {
    fn skip_reason(self, parent: Option<&HostTaskResult>) -> Option<&'static str> {
        match (self, parent.map(HostTaskResult::outcome)) {
            (Self::Always, _) => None,
            (
                Self::OnParentSuccess,
                Some(HostTaskOutcome::Passed(_) | HostTaskOutcome::PassedWithWarnings(_)),
            ) => None,
            (
                Self::OnParentSuccess,
                Some(HostTaskOutcome::Failed(_) | HostTaskOutcome::Skipped(_)),
            ) => Some("parent_not_successful"),
            (Self::OnParentSuccess, None) => Some("parent_result_missing"),
        }
    }
}

/// How an ordered task list treats a host after one of its task deadlines expires.
///
/// This controls later ordinary roots only. Recovery roots may run after
/// confirmed timeout cleanup. Each task and host retains its own timeout,
/// attempt count, and result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskListTimeoutControl {
    /// Do not add a timeout-specific block after a deadline expires.
    Continue,
    /// Skip later ordinary roots after a deadline expires until recovery passes.
    #[default]
    SkipRemainingForHost,
}

/// Whether an ordered task list continues ordinary roots after a host fails.
///
/// This policy applies between root task trees. It is independent of
/// [`SubtaskContinuation`] and [`TaskListTimeoutControl`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskListFailureControl {
    /// Skip later ordinary roots on a host after any result in a root tree fails.
    #[default]
    SkipRemainingForHost,
    /// Continue later roots after ordinary failures, retaining the previous behavior.
    Continue,
}

/// Options for an ordered task list.
///
/// Wraps the options applied to each task and adds list-level control flow.
/// Ordinary failures block later roots on the affected host by default. Use
/// [`Self::with_failure_control`] with [`TaskListFailureControl::Continue`] to
/// retain the previous scheduling behavior. Timeout control independently
/// blocks ordinary roots after a deadline expires by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskListRunOptions {
    task_options: TaskRunOptions,
    failure_control: TaskListFailureControl,
    timeout_control: TaskListTimeoutControl,
}

impl TaskListRunOptions {
    /// Create list options from the options applied to each task.
    pub fn new(task_options: TaskRunOptions) -> Self {
        Self {
            task_options,
            failure_control: TaskListFailureControl::SkipRemainingForHost,
            timeout_control: TaskListTimeoutControl::SkipRemainingForHost,
        }
    }

    /// Return the options applied to each task in the list.
    pub fn task_options(&self) -> TaskRunOptions {
        self.task_options
    }

    /// Return a copy with different options applied to each task in the list.
    pub fn with_task_options(mut self, task_options: TaskRunOptions) -> Self {
        self.task_options = task_options;
        self
    }

    /// Return how ordinary failures affect later roots on the same host.
    pub fn failure_control(&self) -> TaskListFailureControl {
        self.failure_control
    }

    /// Set how ordinary failures affect later roots on the same host.
    pub fn with_failure_control(mut self, failure_control: TaskListFailureControl) -> Self {
        self.failure_control = failure_control;
        self
    }

    /// Return the action taken for later ordinary roots after a host deadline expires.
    pub fn timeout_control(&self) -> TaskListTimeoutControl {
        self.timeout_control
    }

    /// Set the action taken for later ordinary roots after a host deadline expires.
    pub fn with_timeout_control(mut self, timeout_control: TaskListTimeoutControl) -> Self {
        self.timeout_control = timeout_control;
        self
    }
}

impl From<TaskRunOptions> for TaskListRunOptions {
    fn from(task_options: TaskRunOptions) -> Self {
        Self::new(task_options)
    }
}

/// Monotonic budget shared by one task on one host across its full lifecycle.
///
/// A child task creates its own budget; retry attempts and verification retain
/// the original budget of their task node.
#[derive(Debug, Clone, Copy)]
struct TaskDeadline {
    started_at: Instant,
    limit: Duration,
}

#[derive(Clone)]
struct AsyncTaskControl {
    deadline: Option<TaskDeadline>,
    work_state: Option<Arc<AsyncWorkState>>,
    task_admission: Option<crate::inventory::ConnectionTaskGuard>,
}

/// Completion signal for async work scheduled outside the Rust task future.
///
/// A bridge registers before scheduling work and marks completion only after
/// that work has actually returned or acknowledged cancellation.
#[derive(Debug)]
pub struct AsyncWorkState {
    started: std::sync::atomic::AtomicBool,
    finished: tokio::sync::watch::Sender<bool>,
}

impl Default for AsyncWorkState {
    fn default() -> Self {
        Self::new()
    }
}

impl AsyncWorkState {
    /// Create an idle completion signal.
    pub fn new() -> Self {
        let (finished, _) = tokio::sync::watch::channel(true);
        Self {
            started: std::sync::atomic::AtomicBool::new(false),
            finished,
        }
    }

    /// Record that independently scheduled work is now active.
    pub fn mark_started(&self) {
        self.finished.send_replace(false);
        self.started
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Record observed completion of the independently scheduled work.
    pub fn mark_finished(&self) {
        self.finished.send_replace(true);
    }

    fn was_started(&self) -> bool {
        self.started.load(std::sync::atomic::Ordering::Acquire)
    }

    async fn wait_finished(&self) {
        let mut finished = self.finished.subscribe();
        while !*finished.borrow_and_update() {
            if finished.changed().await.is_err() {
                break;
            }
        }
    }
}

impl TaskDeadline {
    fn new(limit: Duration) -> Self {
        Self {
            started_at: Instant::now(),
            limit,
        }
    }

    fn remaining(self) -> Duration {
        self.limit.saturating_sub(self.started_at.elapsed())
    }

    fn expired(self) -> bool {
        self.remaining().is_zero()
    }
}

async fn within_deadline<F: Future>(
    deadline: Option<TaskDeadline>,
    future: F,
) -> Result<F::Output, ()> {
    match deadline {
        Some(deadline) => {
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return Err(());
            }
            timeout(remaining, future).await.map_err(|_| ())
        }
        None => Ok(future.await),
    }
}

fn task_deadline_failure(
    deadline: TaskDeadline,
    phase: &'static str,
    attempt: usize,
    local_completion_observed: bool,
) -> HostTaskResult {
    let verification_incomplete = matches!(
        phase,
        "verification"
            | "fresh_session_verification"
            | "verification_wait"
            | "verification_post_check"
            | "post_check"
    );
    let mut details = json!({
        "configured_limit_seconds": deadline.limit.as_secs_f64(),
        "elapsed_seconds": deadline.started_at.elapsed().as_secs_f64(),
        "deadline_expired": true,
        "phase": phase,
        "attempt": attempt,
        "local_completion_observed": local_completion_observed,
    });
    if verification_incomplete {
        details["verification_incomplete"] = json!(true);
        details["change_may_have_been_applied"] = json!(true);
    }
    HostTaskResult::failed(
        TaskFailure::new(crate::GenjaError::Message(format!(
            "task timeout expired during {phase}"
        )))
        .with_kind(TaskFailureKind::Timeout)
        .with_retryable(false)
        .with_details(details),
    )
}

fn deadline_failure_if_expired(
    deadline: Option<TaskDeadline>,
    phase: &'static str,
    attempt: usize,
    local_completion_observed: bool,
) -> Option<HostTaskResult> {
    deadline
        .filter(|deadline| deadline.expired())
        .map(|deadline| task_deadline_failure(deadline, phase, attempt, local_completion_observed))
}

fn is_deadline_timeout_result(result: &HostTaskResult) -> bool {
    result.failure().is_some_and(|failure| {
        matches!(failure.kind(), TaskFailureKind::Timeout)
            && failure
                .details()
                .and_then(|details| details.get("deadline_expired"))
                .and_then(Value::as_bool)
                == Some(true)
    })
}

/// Return whether this host expired a deadline anywhere in a task subtree.
fn host_deadline_expired_in_tree(results: &TaskResults, hostname: &str) -> bool {
    results
        .host_result(hostname)
        .is_some_and(is_deadline_timeout_result)
        || results
            .sub_tasks()
            .iter()
            .any(|(_, subtask)| host_deadline_expired_in_tree(subtask, hostname))
}

/// Observe connection cleanup after timeout without extending the task deadline.
async fn observe_timeout_cleanup(
    result: &mut HostTaskResult,
    task: &dyn Task,
    hostname: &str,
    resolver: Option<&dyn TaskConnectionResolver>,
    connection: Option<ConnectionHandle>,
    async_work_state: Option<&AsyncWorkState>,
    cleanup_budget: &ConnectionCleanupBudget,
) {
    if !is_deadline_timeout_result(result) {
        return;
    }
    if result
        .failure()
        .and_then(TaskFailure::details)
        .and_then(|details| details.get("cleanup_elapsed_seconds"))
        .is_some()
    {
        return;
    }
    if let Some(resolver) = resolver {
        resolver.mark_host_unavailable_after_timeout(hostname);
    }
    let cleanup_started = Instant::now();
    let external_work_started = async_work_state.is_some_and(AsyncWorkState::was_started);
    let external_work_finished = match async_work_state.filter(|state| state.was_started()) {
        Some(state) => timeout(cleanup_budget.remaining(), state.wait_finished())
            .await
            .is_ok(),
        None => true,
    };
    // Closing a connection while its Python coroutine is still running could
    // race with that coroutine's own connection use.
    let close_handle = external_work_finished
        .then(|| {
            resolver.and_then(|resolver| {
                resolver.request_task_connection_close_handle(task, hostname, connection)
            })
        })
        .flatten();
    let close_requested = close_handle.is_some();
    let close = match close_handle {
        Some(handle) => Some(
            timeout(
                cleanup_budget
                    .remaining()
                    .saturating_sub(cleanup_started.elapsed()),
                handle.wait(),
            )
            .await
            .unwrap_or_else(|_| handle.snapshot()),
        ),
        None => None,
    };
    cleanup_budget.record(cleanup_started.elapsed());
    if external_work_finished
        && (close
            .as_ref()
            .is_some_and(ConnectionCloseMetadata::local_termination_confirmed)
            || task.get_connection_key(hostname).is_none())
    {
        if let Some(resolver) = resolver {
            resolver.clear_host_unavailable_after_timeout(hostname);
        }
    }
    if let HostTaskOutcome::Failed(failure) = &mut result.outcome {
        if let Some(details) = &mut failure.details {
            let completed_before_timeout = details["local_completion_observed"] == true;
            if !completed_before_timeout {
                details["cancellation_method"] = json!(if external_work_started {
                    "python_task_cancel"
                } else {
                    "future_drop"
                });
                details["cancellation_requested"] = json!(true);
                details["future_polling_stopped"] = json!(true);
            }
            details["local_termination_confirmed"] = json!(
                completed_before_timeout || (external_work_started && external_work_finished)
            );
            if external_work_started {
                details["python_coroutine_completion_observed"] = json!(external_work_finished);
            }
            details["connection_close_requested"] = json!(close_requested);
            details["connection_close_observed"] =
                json!(close.as_ref().is_some_and(|close| close.close_returned));
            details["connection_close_success"] =
                json!(close.as_ref().is_some_and(|close| close.close_success));
            if let Some(close) = close {
                details["connection_close"] = json!(close);
            }
            details["cleanup_grace_seconds"] = json!(cleanup_budget.limit().as_secs_f64());
            details["cleanup_elapsed_seconds"] = json!(cleanup_budget.elapsed().as_secs_f64());
            details["external_state_known"] = json!(false);
        }
    }
}

/// Host and services used by one task node.
#[derive(Clone, Copy)]
struct HostExecution<'a> {
    hostname: &'a str,
    host: &'a Host,
    connection_resolver: Option<&'a dyn TaskConnectionResolver>,
    processor_resolver: Option<&'a dyn TaskProcessorResolver>,
}

/// Position and execution options for one node in a task tree.
struct TaskNodeContext<'a> {
    processor_names: Vec<&'a str>,
    parent_task_name: Option<&'a str>,
    depth: usize,
    run_options: TaskRunOptions,
}

/// Retry and timeout inputs inherited or overridden by a task node.
struct TaskPolicyInputs {
    connection_options: ConnectionOpenOptions,
    retry_defaults: RetryDefaults,
    runner_task_timeout: Option<Duration>,
    root_policy_override: Option<Arc<dyn TaskRetryPolicy>>,
    root_retry_config_override: Option<TaskRetryConfig>,
}

/// Parent position and execution defaults passed to each child task.
#[derive(Clone)]
struct SubTaskContext {
    connection_options: ConnectionOpenOptions,
    parent_depth: usize,
    run_options: TaskRunOptions,
    retry_defaults: RetryDefaults,
    runner_task_timeout: Option<Duration>,
}

/// Record a depth-limit failure before processors or task attempts begin.
fn record_depth_overflow(
    task: &dyn Task,
    hostname: &str,
    results: &mut TaskResults,
    depth: usize,
    run_options: TaskRunOptions,
) {
    let max_depth = run_options.max_depth();
    let started_at = SystemTime::now();
    let finished_at = started_at;
    let error = crate::GenjaError::Message(format!("max task depth exceeded: {max_depth}"));
    warn!(
        "max task depth exceeded for task '{}' at depth {} with max_depth {}",
        task.name(),
        depth,
        max_depth
    );
    results.record_execution_timing(started_at, finished_at);
    let mut host_result =
        HostTaskResult::failed(TaskFailure::new(error).with_kind(TaskFailureKind::Internal))
            .with_execution_timing(started_at, finished_at, 0);
    *host_result.execution_metadata_mut() = host_result
        .execution_metadata()
        .clone()
        .with_attempts(1)
        .with_retried(false)
        .with_retry_exhausted(false)
        .with_dry_run(run_options.dry_run());
    results.insert_host_result(hostname, host_result);
}

/// Validate task timeout support and start this node's deadline and work tracking.
fn preflight_task_timeout(
    task: &dyn Task,
    run_options: TaskRunOptions,
    runner_task_timeout: Option<Duration>,
) -> Result<AsyncTaskControl, crate::GenjaError> {
    let explicit_timeout = task.task_timeout().or(run_options.task_timeout());
    if explicit_timeout.is_some() && task.execution_mode() == TaskExecutionMode::Blocking {
        return Err(crate::GenjaError::Message(format!(
            "task '{}' is blocking and cannot use task_timeout; configure a timeout in its connection plugin instead",
            task.name()
        )));
    }
    if task.execution_mode() == TaskExecutionMode::Async
        && explicit_timeout.or(runner_task_timeout).is_some()
        && !task.supports_async_deadline()
    {
        return Err(crate::GenjaError::Message(format!(
            "task '{}' cannot use task_timeout because its async bridge cannot confirm cancellation",
            task.name()
        )));
    }
    let deadline = if task.execution_mode() == TaskExecutionMode::Async {
        explicit_timeout
            .or(runner_task_timeout)
            .map(TaskDeadline::new)
    } else {
        None
    };
    let work_state = (deadline.is_some() && task.uses_external_async_work())
        .then(|| Arc::new(AsyncWorkState::new()));
    Ok(AsyncTaskControl {
        deadline,
        work_state,
        task_admission: None,
    })
}

/// Outcome of initial connection setup before task attempts begin.
enum InitialConnectionResolution {
    Ready(Option<ConnectionLease>),
    Finished {
        result: Box<HostTaskResult>,
        finished_at: SystemTime,
        completion: HostResultCompletion,
    },
}

/// Convert a managed opening failure into its final host result and completion kind.
fn finish_connection_failure(
    error: crate::inventory::ConnectionOpenError,
    deadline: Option<TaskDeadline>,
) -> InitialConnectionResolution {
    let overall_timeout = error.task_deadline_expired;
    let attempt_timeout = error.attempt_timeout;
    let confirmed = error.local_termination_confirmed;
    let attempts = error.attempts;
    let cleanup_elapsed = error.cleanup_elapsed;
    let close = error.cleanup_close().cloned();
    let mut result = if overall_timeout {
        task_deadline_failure(
            deadline.expect("managed task deadline requires a cutoff"),
            "connection_setup",
            0,
            confirmed,
        )
    } else {
        HostTaskResult::failed(
            TaskFailure::new(error)
                .with_kind(if attempt_timeout {
                    TaskFailureKind::Timeout
                } else {
                    TaskFailureKind::Connection
                })
                .with_details(json!({"phase": "connection_setup", "deadline_expired": false})),
        )
    };
    if let HostTaskOutcome::Failed(failure) = &mut result.outcome {
        let details = failure
            .details
            .as_mut()
            .expect("connection failure details");
        details["connection_attempts"] = json!(attempts);
        details["connection_timeout_expired"] = json!(attempt_timeout);
        details["local_termination_confirmed"] = json!(confirmed);
        details["cleanup_elapsed_seconds"] = json!(cleanup_elapsed.as_secs_f64());
        details["external_state_known"] = json!(false);
        if let Some(close) = close {
            details["connection_close"] = json!(close);
        }
    }
    InitialConnectionResolution::Finished {
        result: Box::new(result),
        finished_at: SystemTime::now(),
        completion: if overall_timeout {
            HostResultCompletion::DeadlineBeforeAttempts
        } else {
            HostResultCompletion::ConnectionBeforeAttempts
        },
    }
}

/// Resolve one initial connection and finish deadline or resolver failures.
async fn resolve_initial_connection(
    task: &dyn Task,
    hostname: &str,
    resolver: Option<&dyn TaskConnectionResolver>,
    deadline: Option<TaskDeadline>,
    async_work_state: Option<&AsyncWorkState>,
    options: &ConnectionOpenOptions,
) -> InitialConnectionResolution {
    let connection = if let Some(resolver) = resolver {
        match resolver
            .resolve_task_connection_lease(task, hostname, options)
            .await
        {
            Ok(connection) => connection,
            Err(error) => {
                options.record_failure(&error);
                return finish_connection_failure(error, deadline);
            }
        }
    } else {
        None
    };

    if let Some(mut result) = deadline_failure_if_expired(deadline, "connection_setup", 0, true) {
        let finished_at = SystemTime::now();
        observe_timeout_cleanup(
            &mut result,
            task,
            hostname,
            resolver,
            connection.as_ref().map(ConnectionLease::handle),
            async_work_state,
            &options.cleanup,
        )
        .await;
        return InitialConnectionResolution::Finished {
            result: Box::new(result),
            finished_at,
            completion: HostResultCompletion::DeadlineBeforeAttempts,
        };
    }

    InitialConnectionResolution::Ready(connection)
}

/// Verify, observe cleanup, record, and guard the finalized post-retry host result.
async fn finalize_after_retries(
    task: &Arc<dyn Task>,
    results: &mut TaskResults,
    host_result: HostTaskResult,
    context: PostRetryFinalization<'_>,
) -> Result<bool, crate::GenjaError> {
    let PostRetryFinalization {
        verification,
        recording,
        settings,
        mut connection_for_cleanup,
    } = context;
    let hostname = verification.hostname;
    let resolver = verification.connection_resolver;
    let attempts = verification.attempts;
    let async_work_state = verification.async_work_state.clone();

    let mut host_result =
        verify_after_retries(task, host_result, verification, &mut connection_for_cleanup).await;
    let finished_at = SystemTime::now();
    observe_timeout_cleanup(
        &mut host_result,
        task.as_ref(),
        hostname,
        resolver,
        connection_for_cleanup.clone(),
        async_work_state.as_deref(),
        recording.cleanup_budget,
    )
    .await;

    record_host_result(
        results,
        host_result,
        finished_at,
        recording,
        HostResultCompletion::AfterRetries { attempts, settings },
    )?;

    if let Some(host_result) = results.host_result_mut(hostname) {
        observe_timeout_cleanup(
            host_result,
            task.as_ref(),
            hostname,
            resolver,
            connection_for_cleanup,
            async_work_state.as_deref(),
            recording.cleanup_budget,
        )
        .await;
    }

    Ok(!results
        .host_result(hostname)
        .is_some_and(is_deadline_timeout_result))
}

impl TaskRunOptions {
    /// Create run options for normal task execution with the provided maximum depth.
    pub fn new(max_depth: usize) -> Self {
        Self {
            max_depth,
            dry_run: false,
            task_timeout: None,
            subtask_continuation: SubtaskContinuation::OnParentSuccess,
        }
    }

    /// Return the maximum recursive task depth for this invocation.
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Return whether this invocation should run in dry-run mode.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Return the per-invocation timeout override for async tasks, if set.
    pub fn task_timeout(&self) -> Option<Duration> {
        self.task_timeout
    }

    /// Return the subtask continuation mode for this invocation.
    pub fn subtask_continuation(&self) -> SubtaskContinuation {
        self.subtask_continuation
    }

    /// Resolve the task timeout for this invocation against the runner default.
    ///
    /// The invocation value takes precedence. With neither value set, no timeout
    /// is configured. Blocking tasks reject an invocation timeout and ignore
    /// the runner default.
    pub fn effective_task_timeout(&self, runner: &RunnerConfig) -> Option<Duration> {
        self.task_timeout.or_else(|| runner.task_timeout())
    }

    /// Set the per-invocation timeout override for async tasks.
    pub fn with_task_timeout(mut self, task_timeout: Duration) -> Self {
        assert!(
            !task_timeout.is_zero(),
            "task_timeout must be greater than zero"
        );
        self.task_timeout = Some(task_timeout);
        self
    }

    /// Set when subtasks may continue after their parent completes on a host.
    ///
    /// [`SubtaskContinuation::OnParentSuccess`] accepts `Passed` and
    /// `PassedWithWarnings` parent results. This setting does not affect
    /// ordered root tasks or override deadline and cleanup safeguards.
    pub fn with_subtask_continuation(mut self, continuation: SubtaskContinuation) -> Self {
        self.subtask_continuation = continuation;
        self
    }

    /// Set whether this invocation should run in dry-run mode.
    ///
    /// Dry-run mode requires the target task to report dry-run support. The
    /// runtime validates support before calling the normal task entrypoint.
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Set the maximum recursive task depth for this invocation.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }
}

/// Core task interface required for execution.
///
/// # Example
/// ```rust
/// use genja_core::genja_task;
/// use genja_core::task::{Task, TaskRuntimeContext};
///
/// struct MyTask;
///
/// #[genja_task(name = "my_task", connection_plugin_name = "ssh")]
/// impl MyTask {
///     async fn start_async(
///         &self,
///         _host: &genja_core::inventory::Host,
///         _context: &TaskRuntimeContext,
///     ) -> Result<genja_core::task::HostTaskResult, genja_core::task::TaskError> {
///         Ok(genja_core::task::HostTaskResult::passed(
///             genja_core::task::TaskSuccess::new(),
///         ))
///     }
/// }
/// ```
#[async_trait]
pub trait Task: TaskInfo + Send + Sync {
    /// Start executing a blocking task with runtime execution context.
    fn start(
        &self,
        host: &Host,
        context: &BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "blocking start() not implemented",
        )))
    }

    /// Start executing an async task with runtime execution context.
    async fn start_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "async start_async() not implemented",
        )))
    }

    /// Check current convergence state for a blocking idempotent task.
    ///
    /// Implement this for blocking tasks whose [`TaskInfo::idempotency_mode`]
    /// returns [`IdempotencyMode::Check`] or
    /// [`IdempotencyMode::CheckAndVerify`].
    fn check(
        &self,
        host: &Host,
        context: &BlockingTaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "blocking check() not implemented",
        )))
    }

    /// Check current convergence state for an async idempotent task.
    ///
    /// Implement this for async tasks whose [`TaskInfo::idempotency_mode`]
    /// returns [`IdempotencyMode::Check`] or
    /// [`IdempotencyMode::CheckAndVerify`].
    async fn check_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "async check_async() not implemented",
        )))
    }

    /// Execute a blocking dry run with runtime execution context.
    ///
    /// Implement this for blocking tasks that return `true` from
    /// [`TaskInfo::supports_dry_run`]. Dry-run methods return the same
    /// [`HostTaskResult`] shape as normal execution and should use fields such
    /// as `changed`, `diff`, `summary`, and `metadata` to describe the planned
    /// result.
    fn dry_run(
        &self,
        host: &Host,
        context: &BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "blocking dry_run() not implemented",
        )))
    }

    /// Execute an async dry run with runtime execution context.
    ///
    /// Implement this for async tasks that return `true` from
    /// [`TaskInfo::supports_dry_run`]. Dry-run methods return the same
    /// [`HostTaskResult`] shape as normal execution and should use fields such
    /// as `changed`, `diff`, `summary`, and `metadata` to describe the planned
    /// result.
    async fn dry_run_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let _ = (host, context);
        Err(TaskError::new(std::io::Error::other(
            "async dry_run_async() not implemented",
        )))
    }

    /// Return any sub-tasks for this task.
    fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
        Vec::new()
    }

    /// Declare how the runtime should execute this task.
    fn execution_mode(&self) -> TaskExecutionMode;

    /// Return whether an async deadline can safely stop this task's local future.
    ///
    /// Tasks that bridge to independently scheduled work must return `false`
    /// until that work can be cancelled and its completion observed.
    fn supports_async_deadline(&self) -> bool {
        true
    }

    /// Return whether async work may outlive the Rust future that awaits it.
    ///
    /// Language bridges use this to request an observable completion signal.
    fn uses_external_async_work(&self) -> bool {
        false
    }
}

/// Execution context passed into task implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskExecutionContext {
    current_depth: usize,
    max_depth: usize,
}

impl TaskExecutionContext {
    pub fn new(current_depth: usize, max_depth: usize) -> Self {
        Self {
            current_depth,
            max_depth,
        }
    }

    pub fn current_depth(&self) -> usize {
        self.current_depth
    }

    pub fn max_depth(&self) -> usize {
        self.max_depth
    }
}

/// Runtime context passed into task implementations.
#[derive(Debug, Clone)]
pub struct TaskRuntimeContext {
    execution: TaskExecutionContext,
    connection: Option<ConnectionHandle>,
    owned_lease: Option<Arc<ConnectionLease>>,
    async_work_state: Option<Arc<AsyncWorkState>>,
    task_usage: Option<crate::inventory::ConnectionTaskHandle>,
    current_attempt: usize,
    dry_run: bool,
}

impl TaskRuntimeContext {
    /// Construct a standalone context around an explicitly unmanaged connection.
    ///
    /// High-level execution uses externally owned leases through `from_handle`.
    /// Raw references retained by this constructor's caller remain its responsibility.
    pub fn new(
        execution: TaskExecutionContext,
        connection: Option<Arc<Mutex<dyn Connection>>>,
    ) -> Self {
        let lease = connection.map(|connection| {
            Arc::new(ConnectionLease::unmanaged(
                crate::inventory::ConnectionKey::new("", ""),
                connection,
            ))
        });
        let mut context = Self::from_handle(execution, lease.as_ref().map(|lease| lease.handle()));
        context.owned_lease = lease;
        context
    }

    /// Construct access whose authorization is owned by an execution lease.
    pub fn from_handle(
        execution: TaskExecutionContext,
        connection: Option<ConnectionHandle>,
    ) -> Self {
        Self {
            execution,
            connection,
            owned_lease: None,
            async_work_state: None,
            task_usage: None,
            current_attempt: 1,
            dry_run: false,
        }
    }

    pub fn execution(&self) -> &TaskExecutionContext {
        &self.execution
    }

    pub fn current_depth(&self) -> usize {
        self.execution.current_depth()
    }

    pub fn max_depth(&self) -> usize {
        self.execution.max_depth()
    }

    /// Returns the 1-based execution attempt currently running for this task.
    pub fn current_attempt(&self) -> usize {
        self.current_attempt
    }

    /// Returns true when the current task invocation is a dry run.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    pub(crate) fn with_current_attempt(mut self, current_attempt: usize) -> Self {
        self.current_attempt = current_attempt.max(1);
        self
    }

    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Return revocable access to this execution's connection.
    ///
    /// Clones share authorization and cannot extend the execution's lifetime.
    /// Lock acquisition fails after the execution owner releases its lease.
    pub fn connection(&self) -> Option<&ConnectionHandle> {
        self.connection.as_ref()
    }

    /// Return the completion signal for externally scheduled async work.
    pub fn async_work_state(&self) -> Option<&Arc<AsyncWorkState>> {
        self.async_work_state.as_ref()
    }

    /// Retain actual external task work independently of its waiting future.
    /// Context clones keep only non-owning access and do not extend work lifetime.
    pub fn retain_task_usage(&self) -> Option<crate::inventory::ConnectionTaskGuard> {
        self.task_usage.as_ref().and_then(|handle| handle.retain())
    }

    fn with_task_usage(mut self, guard: Option<&crate::inventory::ConnectionTaskGuard>) -> Self {
        self.task_usage = guard.map(|guard| guard.handle());
        self
    }

    /// Attach the completion signal used by an async language bridge.
    pub fn with_async_work_state(mut self, state: Arc<AsyncWorkState>) -> Self {
        self.async_work_state = Some(state);
        self
    }

    pub fn has_connection(&self) -> bool {
        self.connection.is_some()
    }

    pub fn with_connection<R>(
        &self,
        f: impl FnOnce(&mut dyn Connection) -> Result<R, TaskError>,
    ) -> Result<Option<R>, TaskError> {
        let Some(connection) = &self.connection else {
            return Ok(None);
        };

        let mut guard = connection.blocking_lock().map_err(TaskError::new)?;

        f(&mut *guard).map(Some)
    }

    pub async fn execute_command(&self, command: &str) -> Result<Option<String>, TaskError> {
        let Some(connection) = &self.connection else {
            return Ok(None);
        };

        let mut guard = connection.lock().await.map_err(TaskError::new)?;
        guard
            .execute_command(command)
            .await
            .map(Some)
            .map_err(|err| TaskError::new(std::io::Error::other(err)))
    }
}

#[derive(Clone)]
pub struct BlockingTaskConnection {
    inner: ConnectionHandle,
    _owned_lease: Option<Arc<ConnectionLease>>,
    runtime_handle: Handle,
}

impl fmt::Debug for BlockingTaskConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlockingTaskConnection").finish()
    }
}

impl BlockingTaskConnection {
    /// Adapt an explicitly unmanaged connection for standalone blocking access.
    pub fn new(inner: Arc<Mutex<dyn Connection>>, runtime_handle: Handle) -> Self {
        let lease = Arc::new(ConnectionLease::unmanaged(
            crate::inventory::ConnectionKey::new("", ""),
            inner,
        ));
        Self {
            inner: lease.handle(),
            _owned_lease: Some(lease),
            runtime_handle,
        }
    }

    /// Wrap managed task access for blocking operations.
    pub fn from_handle(inner: ConnectionHandle, runtime_handle: Handle) -> Self {
        Self {
            inner,
            _owned_lease: None,
            runtime_handle,
        }
    }

    /// Clone revocable task access without exposing the backend connection.
    pub fn handle(&self) -> ConnectionHandle {
        self.inner.clone()
    }

    pub fn with_connection<R>(
        &self,
        f: impl FnOnce(&mut dyn Connection) -> Result<R, TaskError>,
    ) -> Result<R, TaskError> {
        let mut guard = self.inner.blocking_lock().map_err(TaskError::new)?;
        f(&mut *guard)
    }

    pub fn execute_command(&self, command: &str) -> Result<String, TaskError> {
        let command = command.to_string();
        let connection = self.inner.clone();
        self.runtime_handle
            .block_on(async move {
                let mut guard = connection.lock().await.map_err(|error| error.to_string())?;
                guard.execute_command(&command).await
            })
            .map_err(|err| TaskError::new(std::io::Error::other(err)))
    }
}

#[derive(Debug, Clone)]
pub struct BlockingTaskRuntimeContext {
    execution: TaskExecutionContext,
    connection: Option<BlockingTaskConnection>,
    current_attempt: usize,
    dry_run: bool,
}

impl BlockingTaskRuntimeContext {
    /// Construct a standalone blocking context around an unmanaged connection.
    pub fn new(
        execution: TaskExecutionContext,
        connection: Option<Arc<Mutex<dyn Connection>>>,
        runtime_handle: Handle,
    ) -> Self {
        Self {
            execution,
            connection: connection
                .map(|connection| BlockingTaskConnection::new(connection, runtime_handle)),
            current_attempt: 1,
            dry_run: false,
        }
    }

    /// Construct blocking access owned by the task-host execution lease.
    pub fn from_handle(
        execution: TaskExecutionContext,
        connection: Option<ConnectionHandle>,
        runtime_handle: Handle,
    ) -> Self {
        Self {
            execution,
            connection: connection
                .map(|connection| BlockingTaskConnection::from_handle(connection, runtime_handle)),
            current_attempt: 1,
            dry_run: false,
        }
    }

    pub fn execution(&self) -> &TaskExecutionContext {
        &self.execution
    }

    pub fn current_depth(&self) -> usize {
        self.execution.current_depth()
    }

    pub fn max_depth(&self) -> usize {
        self.execution.max_depth()
    }

    /// Returns the 1-based execution attempt currently running for this task.
    pub fn current_attempt(&self) -> usize {
        self.current_attempt
    }

    /// Returns true when the current task invocation is a dry run.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    pub(crate) fn with_current_attempt(mut self, current_attempt: usize) -> Self {
        self.current_attempt = current_attempt.max(1);
        self
    }

    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    pub fn connection(&self) -> Option<&BlockingTaskConnection> {
        self.connection.as_ref()
    }

    pub fn has_connection(&self) -> bool {
        self.connection.is_some()
    }

    pub fn with_connection<R>(
        &self,
        f: impl FnOnce(&mut dyn Connection) -> Result<R, TaskError>,
    ) -> Result<Option<R>, TaskError> {
        let Some(connection) = &self.connection else {
            return Ok(None);
        };

        connection.with_connection(f).map(Some)
    }

    pub fn execute_command(&self, command: &str) -> Result<Option<String>, TaskError> {
        let Some(connection) = &self.connection else {
            return Ok(None);
        };

        connection.execute_command(command).map(Some)
    }
}

/// Execution context passed to task processors.
///
/// Processors receive this context for both aggregate task lifecycle events and
/// per-host task instance events. Each task selects processors with
/// [`TaskInfo::processor_names`], so deeply nested sub-tasks can opt into their
/// own processing without relying on parent-name rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskProcessorContext {
    task_name: String,
    parent_task_name: Option<String>,
    depth: usize,
    hostname: Option<String>,
}

impl TaskProcessorContext {
    pub fn new(
        task_name: impl Into<String>,
        parent_task_name: Option<impl Into<String>>,
        depth: usize,
        hostname: Option<impl Into<String>>,
    ) -> Self {
        Self {
            task_name: task_name.into(),
            parent_task_name: parent_task_name.map(Into::into),
            depth,
            hostname: hostname.map(Into::into),
        }
    }

    pub fn task_name(&self) -> &str {
        &self.task_name
    }

    pub fn parent_task_name(&self) -> Option<&str> {
        self.parent_task_name.as_deref()
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    pub fn hostname(&self) -> Option<&str> {
        self.hostname.as_deref()
    }

    pub fn is_sub_task(&self) -> bool {
        self.parent_task_name.is_some()
    }
}

/// Processes task results during aggregate and per-host task lifecycles.
///
/// All methods are no-ops by default. Implementers can override only the hooks
/// they need. Returning an error aborts the current runner path.
pub trait TaskProcessor: Send + Sync {
    /// Called when a task result tree starts.
    fn on_task_start(
        &self,
        _context: &TaskProcessorContext,
        _results: &mut TaskResults,
    ) -> Result<(), crate::GenjaError> {
        Ok(())
    }

    /// Called after a task result tree is complete.
    fn on_task_finish(
        &self,
        _context: &TaskProcessorContext,
        _results: &mut TaskResults,
    ) -> Result<(), crate::GenjaError> {
        Ok(())
    }

    /// Called immediately before a task runs on a host.
    fn on_instance_start(&self, _context: &TaskProcessorContext) -> Result<(), crate::GenjaError> {
        Ok(())
    }

    /// Called after a task has produced its host result and execution timing has
    /// been attached, before that result is inserted into [`TaskResults`].
    fn on_instance_finish(
        &self,
        _context: &TaskProcessorContext,
        _result: &mut HostTaskResult,
    ) -> Result<(), crate::GenjaError> {
        Ok(())
    }
}

impl fmt::Debug for dyn TaskProcessor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TaskProcessor")
    }
}

/// Resolves named task processors at execution time.
///
/// This keeps `genja-core` independent from the plugin manager while allowing
/// the runtime to pass its existing plugin registry into a [`TaskDefinition`].
pub trait TaskProcessorResolver: Send + Sync {
    fn resolve_task_processor(&self, name: &str) -> Option<Arc<dyn TaskProcessor>>;
}

/// Opens, verifies, or replaces task-scoped connections during execution.
///
/// The full runtime can implement this trait to ensure the connection selected by
/// a task is available before the task body runs. Core task execution remains
/// generic by depending only on this trait rather than on a concrete runtime type.
///
/// Session verification uses [`TaskConnectionResolver::replace_task_connection`]
/// after a task has successfully changed a host. Resolver implementations that
/// own connection caches should evict the old connection, close it on a
/// best-effort basis, create a new connection instance, and authenticate that new
/// connection before returning it.
#[async_trait]
pub trait TaskConnectionResolver: Send + Sync {
    /// Admit one task-host execution before setup, including connection-free work.
    /// Managed runtimes reject queued work after their shared admission stop.
    fn admit_task_execution(
        &self,
        _task: &dyn Task,
        _hostname: &str,
    ) -> Result<Option<crate::inventory::ConnectionTaskGuard>, crate::inventory::ConnectionOpenError>
    {
        Ok(None)
    }

    /// Whether this runtime's shared manager has stopped admitting work.
    fn shutdown_requested(&self) -> bool {
        false
    }

    /// Observe the shared admission stop for interruptible retry/setup waits.
    /// Custom unmanaged resolvers may retain the default pending implementation.
    async fn wait_for_shutdown(&self) {
        if !self.shutdown_requested() {
            std::future::pending::<()>().await;
        }
    }

    /// Open or retrieve the connection required by `task` for `hostname`.
    ///
    /// Implementations should return `Ok(None)` when the task does not declare a
    /// connection. When a connection is declared, the returned connection should be
    /// ready for the task runtime context to use. Preserve backend failure
    /// classification; use `ConnectionOpenError::from(message)` when unknown.
    ///
    /// Enforce the supplied opening limits and overall deadline, excluding lock
    /// waits and cache reuse from per-attempt budgets. Retain ownership of opening
    /// and cleanup work after timeout or caller cancellation. Delegate managed
    /// opening to `ConnectionManager::open_connection_with_options`; preserve its
    /// errors and mark the host unavailable when local termination is unconfirmed.
    /// Task execution relies on this method to enforce setup deadlines so it does
    /// not interrupt bounded cleanup with a second timeout wrapper.
    async fn resolve_task_connection(
        &self,
        task: &dyn Task,
        hostname: &str,
        options: &crate::inventory::ConnectionOpenOptions,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::inventory::ConnectionOpenError>;

    /// Resolve execution-owned access. Built-in resolvers use an isolated managed cache.
    ///
    /// This compatibility default wraps a custom resolver's unmanaged connection.
    /// The resolver remains responsible for raw references retained outside Genja.
    async fn resolve_task_connection_lease(
        &self,
        task: &dyn Task,
        hostname: &str,
        options: &ConnectionOpenOptions,
    ) -> Result<Option<ConnectionLease>, crate::inventory::ConnectionOpenError> {
        Ok(self
            .resolve_task_connection(task, hostname, options)
            .await?
            .map(|connection| {
                ConnectionLease::unmanaged(
                    task.get_connection_key(hostname)
                        .unwrap_or_else(|| crate::inventory::ConnectionKey::new(hostname, "")),
                    connection,
                )
            }))
    }

    /// Replace the connection required by `task` for `hostname`.
    ///
    /// Implementations that support replacement should not call `open()` on the
    /// existing cached connection. A successful replacement requires a newly
    /// created and authenticated connection instance, returned to the runtime so
    /// post-change verification can run through the fresh session.
    ///
    /// The default implementation returns an explicit unsupported-operation error so
    /// custom resolvers remain source-compatible until they opt in to replacement.
    async fn replace_task_connection(
        &self,
        task: &dyn Task,
        hostname: &str,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::GenjaError> {
        let _ = (task, hostname);
        Err(crate::GenjaError::NotImplemented(
            "task connection replacement is not supported by this resolver",
        ))
    }

    /// Replace a generation and revoke the requesting execution's old access.
    async fn replace_task_connection_lease(
        &self,
        task: &dyn Task,
        hostname: &str,
        previous: Option<&ConnectionHandle>,
    ) -> Result<Option<ConnectionLease>, crate::GenjaError> {
        if let Some(previous) = previous {
            previous.revoke();
        }
        Ok(self
            .replace_task_connection(task, hostname)
            .await?
            .map(|connection| {
                ConnectionLease::unmanaged(
                    task.get_connection_key(hostname)
                        .unwrap_or_else(|| crate::inventory::ConnectionKey::new(hostname, "")),
                    connection,
                )
            }))
    }

    /// Request closure of a timed-out task's connection without blocking the caller.
    ///
    /// The returned handle distinguishes backend success, returned failure, pending
    /// work, and unconfirmed completion. Observers share one terminal record.
    /// Resolvers with a connection cache should evict its entry before closing it.
    fn request_task_connection_close(
        &self,
        task: &dyn Task,
        hostname: &str,
        connection: Option<Arc<Mutex<dyn Connection>>>,
    ) -> Option<ConnectionCloseHandle> {
        let connection = connection?;
        let key = task
            .get_connection_key(hostname)
            .unwrap_or_else(|| crate::inventory::ConnectionKey::new(hostname, ""));
        let handle = ConnectionCloseHandle::new(&key, None, ConnectionCloseReason::TaskTimeout);
        handle.request();
        let worker = handle.clone();
        std::thread::spawn(move || {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                connection.blocking_lock().close().map(|_| ())
            })) {
                Ok(result) => worker.complete(result),
                Err(_) => worker
                    .unconfirmed("connection close worker panicked; local cleanup is unconfirmed"),
            }
        });
        Some(handle)
    }

    /// Retire a timeout target after its execution authorization is revoked.
    ///
    /// Managed resolvers must additionally wait for other leases and admitted work.
    fn request_task_connection_close_handle(
        &self,
        task: &dyn Task,
        hostname: &str,
        connection: Option<ConnectionHandle>,
    ) -> Option<ConnectionCloseHandle> {
        let connection = connection?;
        connection.revoke();
        self.request_task_connection_close(task, hostname, Some(connection.legacy_connection()))
    }

    /// Return whether local cleanup left this host unsafe for further work.
    ///
    /// Resolvers shared across invocations should track hosts marked by
    /// [`Self::mark_host_unavailable_after_timeout`].
    fn host_unavailable_after_timeout(&self, _hostname: &str) -> bool {
        false
    }

    /// Keep a host unavailable when timed-out local cleanup is unconfirmed.
    ///
    /// The runtime resolver keeps this state across invocations sharing the runtime.
    fn mark_host_unavailable_after_timeout(&self, _hostname: &str) {}

    /// Clear a timeout cleanup guard after local cleanup is confirmed.
    fn clear_host_unavailable_after_timeout(&self, _hostname: &str) {}
}

impl fmt::Debug for dyn TaskProcessorResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TaskProcessorResolver")
    }
}

impl fmt::Debug for dyn TaskConnectionResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TaskConnectionResolver")
    }
}

/// A wrapper around a task implementation that enforces the task trait flow.
///
/// `TaskDefinition` encapsulates a task that implements the `Task` trait, providing
/// a unified interface for task execution and management. This wrapper enables
/// polymorphic task handling while maintaining type safety through trait objects.
///
/// The wrapper provides access to the underlying task through trait object references,
/// allowing the task to be executed and queried without knowing its concrete type.
/// This is particularly useful for storing heterogeneous collections of tasks and
/// executing them uniformly.
///
/// # Fields
///
/// * `inner` - A boxed trait object containing the actual task implementation.
///   The task must implement the `Task` trait, providing metadata, execution
///   logic, and sub-task management.
///
/// # Example
///
/// ```rust
/// use genja_core::genja_task;
/// use genja_core::inventory::Host;
/// use genja_core::task::{
///     HostTaskResult, Task, TaskDefinition, TaskInfo, TaskRuntimeContext, TaskSuccess,
/// };
///
/// struct MyTask;
///
/// #[genja_task(name = "deploy", connection_plugin_name = "ssh")]
/// impl MyTask {
///     async fn start_async(
///         &self,
///         _host: &Host,
///         _context: &TaskRuntimeContext,
///     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
///         Ok(HostTaskResult::passed(TaskSuccess::new()))
///     }
/// }
///
/// let task = MyTask;
/// let definition = TaskDefinition::new(task);
/// assert_eq!(definition.name(), "deploy");
/// ```
#[derive(Clone)]
pub struct TaskDefinition {
    inner: Arc<dyn Task>,
    recovery_root: bool,
    processor_resolver: Option<Arc<dyn TaskProcessorResolver>>,
    processor_names: Arc<Vec<String>>,
    retry_config_override: Option<TaskRetryConfig>,
    retry_policy_override: Option<Arc<dyn TaskRetryPolicy>>,
    retry_policy_fallback: Option<Arc<dyn TaskRetryPolicy>>,
    session_verification_config_override: Option<SessionVerificationConfig>,
}

impl fmt::Debug for TaskDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskDefinition")
            .field("name", &self.name())
            .field("recovery_root", &self.recovery_root)
            .field("execution_mode", &self.inner.execution_mode())
            .field("connection_plugin_name", &self.connection_plugin_name())
            .field("processor_names", &self.processor_names())
            .field("has_processor_resolver", &self.processor_resolver.is_some())
            .field("retry_config_override", &self.retry_config_override)
            .field(
                "has_retry_policy_override",
                &self.retry_policy_override.is_some(),
            )
            .field(
                "has_retry_policy_fallback",
                &self.retry_policy_fallback.is_some(),
            )
            .field(
                "session_verification_config_override",
                &self.session_verification_config_override,
            )
            .finish()
    }
}

impl TaskDefinition {
    /// Wrap a user-defined task that implements the Task trait.
    pub fn new<T: Task + 'static>(task: T) -> Self {
        Self {
            inner: Arc::new(task),
            recovery_root: false,
            processor_resolver: None,
            processor_names: Arc::new(Vec::new()),
            retry_config_override: None,
            retry_policy_override: None,
            retry_policy_fallback: None,
            session_verification_config_override: None,
        }
    }

    /// Borrow the inner task as a trait object.
    pub fn as_task(&self) -> &dyn Task {
        self.inner.as_ref()
    }

    /// Designate this definition as a recovery root in an ordered task list.
    ///
    /// A recovery root may run on a host blocked by an earlier ordinary task
    /// tree failure. Its full tree must pass to restore that host's eligibility.
    /// This marker has no effect on single-task execution or subtasks.
    pub fn with_recovery_root(mut self) -> Self {
        self.recovery_root = true;
        self
    }

    /// Return whether this definition is designated as a recovery root.
    pub fn is_recovery_root(&self) -> bool {
        self.recovery_root
    }

    /// Select a processor for the root task definition.
    ///
    /// Sub-tasks do not inherit this selection. They select processors through
    /// their own [`TaskInfo::processor_names`] implementation.
    pub fn with_processor(mut self, processor_name: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.processor_names).push(processor_name.into());
        self
    }

    /// Select multiple processors for the root task definition.
    pub fn with_processors<I, S>(mut self, processor_names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Arc::make_mut(&mut self.processor_names)
            .extend(processor_names.into_iter().map(Into::into));
        self
    }

    /// Attach the processor resolver used during execution.
    pub fn with_processor_resolver(
        mut self,
        processor_resolver: Arc<dyn TaskProcessorResolver>,
    ) -> Self {
        self.processor_resolver = Some(processor_resolver);
        self
    }

    /// Override the root task's retry policy for this task definition.
    ///
    /// This is a per-definition runtime policy override. It does not mutate the
    /// authored task metadata and does not apply to sub-tasks.
    pub fn with_retry_config_override(mut self, retry_config: TaskRetryConfig) -> Self {
        self.retry_config_override = Some(retry_config);
        self
    }

    /// Select a custom Rust retry algorithm for this root task tree.
    ///
    /// The root uses this policy even if its metadata selects a built-in
    /// algorithm. Subtasks inherit it unless they select their own built-in
    /// algorithm. Each task still resolves its own authorization, attempt
    /// limit, base delay, and per-host attempt count.
    pub fn with_retry_policy<P: TaskRetryPolicy + 'static>(mut self, policy: P) -> Self {
        self.retry_policy_override = Some(Arc::new(policy));
        self
    }

    /// Select an already shared custom retry algorithm for this root tree.
    pub fn with_shared_retry_policy(mut self, policy: Arc<dyn TaskRetryPolicy>) -> Self {
        self.retry_policy_override = Some(policy);
        self
    }

    /// Supply a custom algorithm when this root has no explicit selection.
    ///
    /// This is useful for an invocation-wide fallback. Root retry metadata
    /// and `TaskSpec` overrides still take precedence. Subtasks inherit the
    /// selected algorithm unless they select their own.
    pub fn with_retry_policy_fallback(mut self, policy: Arc<dyn TaskRetryPolicy>) -> Self {
        self.retry_policy_fallback = Some(policy);
        self
    }

    /// Return whether this definition needs a runner to support custom retry policies.
    pub fn uses_custom_retry_policy(&self) -> bool {
        self.retry_policy_override.is_some()
            || (self.retry_policy_fallback.is_some()
                && self
                    .retry_config()
                    .and_then(TaskRetryConfig::policy)
                    .is_none())
    }

    /// Override the root task's post-change session verification policy.
    ///
    /// This is a per-definition runtime policy override. It does not mutate the
    /// authored task metadata and does not apply to sub-tasks.
    pub fn with_session_verification_config_override(
        mut self,
        session_verification_config: SessionVerificationConfig,
    ) -> Self {
        self.session_verification_config_override = Some(session_verification_config);
        self
    }

    /// Returns the root task's selected processor names.
    pub fn processor_names(&self) -> Vec<&str> {
        if self.processor_names.is_empty() {
            self.inner.processor_names()
        } else {
            self.processor_names.iter().map(String::as_str).collect()
        }
    }

    fn processors_for(
        &self,
        task: &dyn Task,
    ) -> Result<Vec<Arc<dyn TaskProcessor>>, crate::GenjaError> {
        Self::resolve_processors(
            self.processor_resolver.as_deref(),
            &self.processor_names_for(task),
        )
    }

    fn processor_names_for<'a>(&'a self, task: &'a dyn Task) -> Vec<&'a str> {
        if std::ptr::eq(task, self.inner.as_ref()) && !self.processor_names.is_empty() {
            self.processor_names.iter().map(String::as_str).collect()
        } else {
            task.processor_names()
        }
    }

    fn resolve_processors(
        processor_resolver: Option<&dyn TaskProcessorResolver>,
        processor_names: &[&str],
    ) -> Result<Vec<Arc<dyn TaskProcessor>>, crate::GenjaError> {
        let Some(processor_resolver) = processor_resolver else {
            if processor_names.is_empty() {
                return Ok(Vec::new());
            }

            return Err(crate::GenjaError::PluginNotFound(
                processor_names[0].to_string(),
            ));
        };

        processor_names
            .iter()
            .map(|name| {
                processor_resolver
                    .resolve_task_processor(name)
                    .ok_or_else(|| crate::GenjaError::PluginNotFound((*name).to_string()))
            })
            .collect()
    }
}

impl TaskDefinition {
    /// Execute this task and all its sub-tasks recursively up to a maximum depth.
    ///
    /// This method starts the task execution by calling the task's `start()` method,
    /// then considers sub-tasks returned by `sub_tasks()`. By default, each subtask
    /// runs on a host only after its parent's final result there is `Passed` or
    /// `PassedWithWarnings`. The recursion is limited by the `max_depth` parameter
    /// to prevent infinite loops or excessive nesting.
    ///
    /// # Parameters
    ///
    /// * `max_depth` - The maximum depth of task nesting allowed. Depth is zero-based:
    ///   the root task runs at depth `0`, its immediate sub-tasks at depth `1`, and so on.
    ///   This means `max_depth = 0` allows only the root task, `max_depth = 1` allows
    ///   the root task plus one level of sub-tasks, and so on.
    ///
    /// # Returns
    ///
    /// Inserts the provided host's result into the shared `TaskResults` tree and
    /// recursively does the same for any sub-tasks. The parent task result is recorded
    /// before sub-task execution starts.
    ///
    /// # Errors
    ///
    /// This method currently does not return an error for depth overflow. When task
    /// nesting exceeds `max_depth`, it records an internal failed host result for that
    /// task node and returns `Ok(())`.
    pub async fn start(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        max_depth: usize,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_options(hostname, host, results, TaskRunOptions::new(max_depth))
            .await
    }

    /// Execute this task and all its sub-tasks with explicit runtime options.
    pub async fn start_with_options(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        run_options: TaskRunOptions,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_retry_defaults(
            hostname,
            host,
            results,
            None,
            run_options,
            RetryDefaults::default(),
            None,
            ConnectionOpenOptions::default(),
        )
        .await
    }

    /// Executes this task definition while ensuring task-scoped connections are opened.
    pub async fn start_with_connection_resolver(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        connection_resolver: Option<&dyn TaskConnectionResolver>,
        max_depth: usize,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_connection_resolver_and_options(
            hostname,
            host,
            results,
            connection_resolver,
            TaskRunOptions::new(max_depth),
        )
        .await
    }

    /// Executes this task definition with explicit runtime options and task-scoped connections.
    pub async fn start_with_connection_resolver_and_options(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        connection_resolver: Option<&dyn TaskConnectionResolver>,
        run_options: TaskRunOptions,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_retry_defaults(
            hostname,
            host,
            results,
            connection_resolver,
            run_options,
            RetryDefaults::default(),
            None,
            ConnectionOpenOptions::default(),
        )
        .await
    }

    /// Executes this task definition with runner-supplied retry defaults.
    pub async fn start_with_connection_resolver_and_runner_config(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        connection_resolver: Option<&dyn TaskConnectionResolver>,
        runner_config: &RunnerConfig,
        max_depth: usize,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_connection_resolver_runner_config_and_options(
            hostname,
            host,
            results,
            connection_resolver,
            runner_config,
            TaskRunOptions::new(max_depth),
        )
        .await
    }

    /// Executes this task definition with runner retry defaults and explicit runtime options.
    pub async fn start_with_connection_resolver_runner_config_and_options(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        connection_resolver: Option<&dyn TaskConnectionResolver>,
        runner_config: &RunnerConfig,
        run_options: TaskRunOptions,
    ) -> Result<(), crate::GenjaError> {
        self.start_with_retry_defaults(
            hostname,
            host,
            results,
            connection_resolver,
            run_options,
            RetryDefaults::from(runner_config),
            runner_config.task_timeout(),
            ConnectionOpenOptions {
                max_attempts: runner_config.max_connection_attempts(),
                timeout: runner_config.connection_timeout(),
                cleanup: Arc::new(ConnectionCleanupBudget::new(
                    runner_config.cleanup_timeout(),
                )),
                ..Default::default()
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_with_retry_defaults(
        &self,
        hostname: &str,
        host: &Host,
        results: &mut TaskResults,
        connection_resolver: Option<&dyn TaskConnectionResolver>,
        run_options: TaskRunOptions,
        mut retry_defaults: RetryDefaults,
        runner_task_timeout: Option<Duration>,
        connection_options: ConnectionOpenOptions,
    ) -> Result<(), crate::GenjaError> {
        if let Some(policy) = &self.retry_policy_fallback {
            retry_defaults =
                retry_defaults.with_policy(ResolvedRetryPolicy::Custom(Arc::clone(policy)));
        }
        Self::start_with_depth(
            Arc::clone(&self.inner),
            HostExecution {
                hostname,
                host,
                connection_resolver,
                processor_resolver: self.processor_resolver.as_deref(),
            },
            results,
            TaskNodeContext {
                processor_names: self.processor_names(),
                parent_task_name: None,
                depth: 0,
                run_options,
            },
            TaskPolicyInputs {
                connection_options,
                retry_defaults,
                runner_task_timeout,
                root_policy_override: self.retry_policy_override.as_ref().map(Arc::clone),
                root_retry_config_override: self.retry_config_override,
            },
        )
        .await
    }

    /// Run aggregate task-start processors for this definition.
    pub fn process_task_start(&self, results: &mut TaskResults) -> Result<(), crate::GenjaError> {
        let context = TaskProcessorContext::new(self.name(), None::<&str>, 0, None::<&str>);
        for processor in self.processors_for(self.inner.as_ref())? {
            processor.on_task_start(&context, results)?;
        }
        Ok(())
    }

    /// Run aggregate task-finish processors for this definition.
    pub fn process_task_finish(&self, results: &mut TaskResults) -> Result<(), crate::GenjaError> {
        let context = TaskProcessorContext::new(self.name(), None::<&str>, 0, None::<&str>);
        for processor in self.processors_for(self.inner.as_ref())? {
            processor.on_task_finish(&context, results)?;
        }
        Ok(())
    }

    /// Recursively executes a task and its sub-tasks with depth tracking.
    ///
    /// This internal method checks depth and timeout support, resolves the initial
    /// connection, runs task attempts, finalizes the host result after retries,
    /// then applies subtask continuation to that finalized result. Early setup
    /// results use the same recording and continuation boundary.
    ///
    /// Sub-tasks are executed in iteration order. Results are grouped by task name, so
    /// a sub-task named `"validate"` produces a single `TaskResults` node containing
    /// host results for every host on which that sub-task ran.
    ///
    /// The method ensures that task nesting doesn't exceed the specified maximum
    /// depth, preventing infinite recursion or excessive nesting that could lead
    /// to stack overflow or performance issues.
    ///
    /// # Parameters
    ///
    /// * `task` - A reference to the task to execute, provided as a trait object.
    ///   This allows handling any type that implements the `Task` trait.
    ///
    /// * `host_execution` - The target host and connection and processor services.
    ///
    /// * `results` - A mutable reference to the `TaskResults` structure where
    ///   execution results for this task and its sub-tasks will be stored.
    ///
    /// * `node` - The task-tree position, processor names, and run options.
    ///
    /// * `policy` - Retry defaults and timeout inherited by this node, plus root
    ///   retry overrides. If the node depth exceeds the configured maximum, the
    ///   method records a failed host result.
    ///   Because the check is `depth > max_depth`, a task at depth exactly equal
    ///   to `max_depth` is still allowed to run.
    ///
    /// # Returns
    ///
    /// * `Ok(())` if the task and all its sub-tasks executed successfully within
    ///   the depth limit, or if any depth overflow was captured as a failed host result.
    ///
    /// # Errors
    ///
    /// Processor resolution and processor hooks may return an error. Depth overflow
    /// is handled by inserting a failed host result with [`TaskFailureKind::Internal`].
    #[async_recursion]
    async fn start_with_depth<'a: 'async_recursion>(
        task: Arc<dyn Task>,
        host_execution: HostExecution<'a>,
        results: &mut TaskResults,
        node: TaskNodeContext<'a>,
        policy: TaskPolicyInputs,
    ) -> Result<(), crate::GenjaError> {
        let HostExecution {
            hostname,
            host,
            connection_resolver,
            processor_resolver,
        } = host_execution;
        let TaskNodeContext {
            processor_names,
            parent_task_name,
            depth,
            run_options,
        } = node;
        let TaskPolicyInputs {
            mut connection_options,
            retry_defaults,
            runner_task_timeout,
            root_policy_override,
            root_retry_config_override,
        } = policy;
        if connection_resolver
            .is_some_and(|resolver| resolver.host_unavailable_after_timeout(hostname))
        {
            results.insert_host_result(
                hostname,
                HostTaskResult::skipped_with_reason("timeout_cleanup_unconfirmed"),
            );
            return Ok(());
        }
        let max_depth = run_options.max_depth();
        if depth > max_depth {
            record_depth_overflow(task.as_ref(), hostname, results, depth, run_options);
            return Ok(());
        }

        let task_admission = if let Some(resolver) = connection_resolver {
            match resolver.admit_task_execution(task.as_ref(), hostname) {
                Ok(guard) => guard,
                Err(_) if resolver.shutdown_requested() => {
                    Self::record_skipped_subtree(
                        task.as_ref(),
                        results,
                        hostname,
                        "manager_shutdown",
                        depth,
                        max_depth,
                    );
                    return Ok(());
                }
                Err(error) => return Err(crate::GenjaError::ConnectionSetup(Box::new(error))),
            }
        } else {
            None
        };

        let AsyncTaskControl {
            deadline,
            work_state: async_work_state,
            task_admission: _,
        } = preflight_task_timeout(task.as_ref(), run_options, runner_task_timeout)?;
        connection_options.deadline =
            deadline.map(|deadline| (deadline.started_at + deadline.limit).into_std());
        connection_options.cleanup = Arc::new(ConnectionCleanupBudget::new(
            connection_options.cleanup.limit(),
        ));
        connection_options.metadata = Arc::default();
        let started_at = SystemTime::now();
        if let Some(deadline) = deadline {
            trace!(
                "task '{}' for host '{}' starts with {}ms remaining",
                task.name(),
                hostname,
                deadline.remaining().as_millis()
            );
        }
        let parent_task = parent_task_name.unwrap_or("none");
        debug!(
            "starting task '{}' for host '{}' parent_task='{}' depth={} max_depth={} has_connection={}",
            task.name(),
            hostname,
            parent_task,
            depth,
            max_depth,
            connection_resolver.is_some()
        );
        let retry_config = root_retry_config_override
            .as_ref()
            .or_else(|| task.retry_config());
        let retry_settings = RetrySettings::for_config(retry_config, &retry_defaults);
        let retry_policy = root_policy_override
            .map(ResolvedRetryPolicy::Custom)
            .unwrap_or_else(|| ResolvedRetryPolicy::for_config(retry_config, &retry_defaults));
        let sub_task_context = SubTaskContext {
            connection_options: connection_options.clone(),
            parent_depth: depth,
            run_options,
            retry_defaults: retry_defaults.with_policy(retry_policy.clone()),
            runner_task_timeout,
        };
        let processor_context =
            TaskProcessorContext::new(task.name(), parent_task_name, depth, Some(hostname));
        let processors = Self::resolve_processors(processor_resolver, &processor_names)?;
        let recording = HostResultRecording {
            connection_options: &connection_options,
            cleanup_budget: &connection_options.cleanup,
            hostname,
            started_at,
            processor_context: &processor_context,
            processors: &processors,
            dry_run: run_options.dry_run(),
            deadline,
        };

        if let Some(mut host_result) = deadline_failure_if_expired(deadline, "task_setup", 0, true)
        {
            let finished_at = SystemTime::now();
            observe_timeout_cleanup(
                &mut host_result,
                task.as_ref(),
                hostname,
                connection_resolver,
                None,
                async_work_state.as_deref(),
                &connection_options.cleanup,
            )
            .await;
            Self::finish_early_result(
                task.as_ref(),
                host_execution,
                results,
                EarlyHostResult {
                    result: host_result,
                    finished_at,
                    recording,
                    completion: HostResultCompletion::DeadlineBeforeAttempts,
                },
                sub_task_context.clone(),
            )
            .await?;
            return Ok(());
        }

        if let Some(host_result) = validate_session_verification_request(
            task.as_ref(),
            connection_resolver,
            run_options.dry_run(),
        ) {
            let finished_at = SystemTime::now();
            let mut host_result =
                deadline_failure_if_expired(deadline, "task_setup", 0, true).unwrap_or(host_result);
            observe_timeout_cleanup(
                &mut host_result,
                task.as_ref(),
                hostname,
                connection_resolver,
                None,
                async_work_state.as_deref(),
                &connection_options.cleanup,
            )
            .await;
            let completion = if is_deadline_timeout_result(&host_result) {
                HostResultCompletion::DeadlineBeforeAttempts
            } else {
                HostResultCompletion::BeforeAttempts
            };
            Self::finish_early_result(
                task.as_ref(),
                host_execution,
                results,
                EarlyHostResult {
                    result: host_result,
                    finished_at,
                    recording,
                    completion,
                },
                sub_task_context.clone(),
            )
            .await?;
            return Ok(());
        }

        let connection = match resolve_initial_connection(
            task.as_ref(),
            hostname,
            connection_resolver,
            deadline,
            async_work_state.as_deref(),
            &connection_options,
        )
        .await
        {
            InitialConnectionResolution::Ready(connection) => connection,
            InitialConnectionResolution::Finished {
                result,
                finished_at,
                completion,
            } => {
                Self::finish_early_result(
                    task.as_ref(),
                    host_execution,
                    results,
                    EarlyHostResult {
                        result: *result,
                        finished_at,
                        recording,
                        completion,
                    },
                    sub_task_context.clone(),
                )
                .await?;
                return Ok(());
            }
        };

        if run_options.dry_run() && !task.supports_dry_run() {
            let finished_at = SystemTime::now();
            let host_result = HostTaskResult::failed(
                TaskFailure::new(crate::GenjaError::Message(format!(
                    "task '{}' does not support dry-run execution",
                    task.name()
                )))
                .with_kind(TaskFailureKind::Unsupported),
            );
            Self::finish_early_result(
                task.as_ref(),
                host_execution,
                results,
                EarlyHostResult {
                    result: host_result,
                    finished_at,
                    recording,
                    completion: HostResultCompletion::BeforeAttempts,
                },
                sub_task_context.clone(),
            )
            .await?;
            return Ok(());
        }

        let connection_lease = connection;
        let connection = connection_lease.as_ref().map(ConnectionLease::handle);
        let connection_for_cleanup = connection.clone();
        let (host_result, attempts) = TaskRetryLoop {
            task: Arc::clone(&task),
            hostname,
            host,
            connection,
            processor_context: &processor_context,
            processors: &processors,
            depth,
            run_options,
            settings: retry_settings,
            policy: retry_policy.clone(),
            deadline,
            async_work_state: async_work_state.clone(),
            task_admission: task_admission.clone(),
        }
        .run()
        .await?;

        let may_continue = finalize_after_retries(
            &task,
            results,
            host_result,
            PostRetryFinalization {
                verification: VerificationContext {
                    hostname,
                    host,
                    connection_resolver,
                    execution: TaskExecutionContext::new(depth, run_options.max_depth()),
                    dry_run: run_options.dry_run(),
                    attempts,
                    deadline,
                    async_work_state: async_work_state.clone(),
                    task_admission: task_admission.clone(),
                },
                recording,
                settings: retry_settings,
                connection_for_cleanup,
            },
        )
        .await?;
        drop(connection_lease);
        Self::continue_after_host_result(
            task.as_ref(),
            host_execution,
            results,
            sub_task_context,
            may_continue,
        )
        .await?;

        Ok(())
    }

    /// Record a pre-attempt result, then apply continuation to its final host outcome.
    async fn finish_early_result(
        task: &dyn Task,
        host_execution: HostExecution<'_>,
        results: &mut TaskResults,
        early: EarlyHostResult<'_>,
        sub_task_context: SubTaskContext,
    ) -> Result<(), crate::GenjaError> {
        let EarlyHostResult {
            result,
            finished_at,
            recording,
            completion,
        } = early;
        let may_continue = matches!(
            completion,
            HostResultCompletion::BeforeAttempts | HostResultCompletion::ConnectionBeforeAttempts
        );
        record_host_result(results, result, finished_at, recording, completion)?;
        let may_continue = may_continue
            && !results
                .host_result(host_execution.hostname)
                .is_some_and(is_deadline_timeout_result);
        Self::continue_after_host_result(
            task,
            host_execution,
            results,
            sub_task_context,
            may_continue,
        )
        .await
    }

    /// Apply subtask continuation after the parent's host result is finalized.
    async fn continue_after_host_result(
        task: &dyn Task,
        host_execution: HostExecution<'_>,
        results: &mut TaskResults,
        sub_task_context: SubTaskContext,
        may_continue: bool,
    ) -> Result<(), crate::GenjaError> {
        if may_continue {
            Self::run_sub_tasks(task, host_execution, results, sub_task_context).await?;
        }
        Ok(())
    }

    /// Run child task trees after recording the parent's host result.
    ///
    /// Each child re-enters the full host execution path so it resolves its own
    /// connection, retry settings, attempt count, verification, timing, and results.
    /// The existing aggregate processor hooks surround each executed recursive
    /// call. Skipped children and descendants receive results without hooks.
    async fn run_sub_tasks(
        task: &dyn Task,
        host_execution: HostExecution<'_>,
        results: &mut TaskResults,
        sub_task_context: SubTaskContext,
    ) -> Result<(), crate::GenjaError> {
        let SubTaskContext {
            connection_options,
            parent_depth,
            run_options,
            retry_defaults,
            runner_task_timeout,
        } = sub_task_context;
        let child_depth = parent_depth + 1;
        let mut deadline_expired = false;
        let policy_skip_reason = run_options
            .subtask_continuation()
            .skip_reason(results.host_result(host_execution.hostname));
        for sub in task.sub_tasks() {
            let sub_task_name = sub.name().to_string();
            if results.sub_task(&sub_task_name).is_none() {
                results.insert_sub_task(sub_task_name.clone(), TaskResults::new(&sub_task_name));
            }
            let sub_results = results
                .sub_task_mut(&sub_task_name)
                .expect("sub task results should exist after insertion");
            if host_execution
                .connection_resolver
                .is_some_and(|resolver| resolver.shutdown_requested())
            {
                Self::record_skipped_subtree(
                    sub.as_ref(),
                    sub_results,
                    host_execution.hostname,
                    "manager_shutdown",
                    child_depth,
                    run_options.max_depth(),
                );
                continue;
            }
            if deadline_expired {
                Self::record_skipped_subtree(
                    sub.as_ref(),
                    sub_results,
                    host_execution.hostname,
                    "previous_subtask_deadline_expired",
                    child_depth,
                    run_options.max_depth(),
                );
                continue;
            }
            if host_execution.connection_resolver.is_some_and(|resolver| {
                resolver.host_unavailable_after_timeout(host_execution.hostname)
            }) {
                Self::record_skipped_subtree(
                    sub.as_ref(),
                    sub_results,
                    host_execution.hostname,
                    "timeout_cleanup_unconfirmed",
                    child_depth,
                    run_options.max_depth(),
                );
                continue;
            }
            if let Some(reason) = policy_skip_reason {
                Self::record_skipped_subtree(
                    sub.as_ref(),
                    sub_results,
                    host_execution.hostname,
                    reason,
                    child_depth,
                    run_options.max_depth(),
                );
                continue;
            }
            let sub_processor_names = sub.processor_names();
            let sub_processors =
                Self::resolve_processors(host_execution.processor_resolver, &sub_processor_names)?;
            let mut sub_task_started = false;
            if !sub_processors.is_empty() && sub_results.started_at().is_none() {
                let sub_context = TaskProcessorContext::new(
                    sub_task_name.as_str(),
                    Some(task.name()),
                    child_depth,
                    None::<&str>,
                );
                for processor in &sub_processors {
                    processor.on_task_start(&sub_context, sub_results)?;
                }
                sub_task_started = true;
            }
            Self::start_with_depth(
                Arc::clone(&sub),
                host_execution,
                sub_results,
                TaskNodeContext {
                    processor_names: sub_processor_names,
                    parent_task_name: Some(task.name()),
                    depth: child_depth,
                    run_options,
                },
                TaskPolicyInputs {
                    connection_options: connection_options.clone(),
                    retry_defaults: retry_defaults.clone(),
                    runner_task_timeout,
                    root_policy_override: None,
                    root_retry_config_override: None,
                },
            )
            .await?;
            deadline_expired = host_deadline_expired_in_tree(sub_results, host_execution.hostname);
            if sub_task_started {
                let sub_context = TaskProcessorContext::new(
                    sub_task_name.as_str(),
                    Some(task.name()),
                    child_depth,
                    None::<&str>,
                );
                for processor in &sub_processors {
                    processor.on_task_finish(&sub_context, sub_results)?;
                }
            }
            deadline_expired |= host_deadline_expired_in_tree(sub_results, host_execution.hostname);
        }

        Ok(())
    }

    /// Record one omitted task tree for a host without entering task execution.
    fn record_skipped_subtree(
        task: &dyn Task,
        results: &mut TaskResults,
        hostname: &str,
        reason: &str,
        depth: usize,
        max_depth: usize,
    ) {
        results.insert_host_result(hostname, HostTaskResult::skipped_with_reason(reason));
        if depth > max_depth {
            return;
        }
        for child in task.sub_tasks() {
            let child_name = child.name();
            if results.sub_task(child_name).is_none() {
                results.insert_sub_task(child_name, TaskResults::new(child_name));
            }
            let child_results = results
                .sub_task_mut(child_name)
                .expect("subtask results should exist after insertion");
            Self::record_skipped_subtree(
                child.as_ref(),
                child_results,
                hostname,
                reason,
                depth + 1,
                max_depth,
            );
        }
    }
}

impl TaskInfo for TaskDefinition {
    /// Returns the name of the task.
    ///
    /// This method delegates to the inner task's `name()` implementation, providing
    /// access to the task's identifier through the `TaskDefinition` wrapper.
    ///
    /// # Returns
    ///
    /// A string slice containing the task's name.
    fn name(&self) -> &str {
        self.inner.name()
    }

    /// Returns the name of the plugin associated with this task.
    ///
    /// This method delegates to the inner task's `connection_plugin_name()` implementation,
    /// providing access to the plugin identifier that will handle the task's execution.
    ///
    /// # Returns
    ///
    /// A string slice containing the connection plugin's name (e.g., "ssh", "netconf", "restconf").
    fn connection_plugin_name(&self) -> Option<&str> {
        self.inner.connection_plugin_name()
    }

    /// Builds a connection key for the specified host.
    ///
    /// This method delegates to the inner task's `get_connection_key()` implementation,
    /// constructing a unique identifier that combines the hostname with the plugin name
    /// to identify the connection to be used for task execution.
    ///
    /// # Parameters
    ///
    /// * `hostname` - The name of the host for which to build the connection key.
    ///
    /// # Returns
    ///
    /// An optional `ConnectionKey` that uniquely identifies the connection to the
    /// specified host when this task declares a connection plugin.
    fn get_connection_key(&self, hostname: &str) -> Option<crate::inventory::ConnectionKey> {
        self.inner.get_connection_key(hostname)
    }

    /// Returns the task's options payload, if available.
    ///
    /// This method delegates to the inner task's `options()` implementation, providing
    /// access to any structured configuration or parameters associated with the task.
    ///
    /// # Returns
    ///
    /// `Some(&Value)` if the task has options configured, `None` otherwise.
    fn options(&self) -> Option<&Value> {
        self.inner.options()
    }

    fn processor_names(&self) -> Vec<&str> {
        self.processor_names()
    }

    fn retry_config(&self) -> Option<&TaskRetryConfig> {
        self.retry_config_override
            .as_ref()
            .or_else(|| self.inner.retry_config())
    }

    fn task_timeout(&self) -> Option<Duration> {
        self.inner.task_timeout()
    }

    fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
        self.session_verification_config_override
            .as_ref()
            .or_else(|| self.inner.session_verification_config())
    }

    fn supports_dry_run(&self) -> bool {
        self.inner.supports_dry_run()
    }

    fn idempotency_mode(&self) -> IdempotencyMode {
        self.inner.idempotency_mode()
    }
}

/// A collection of task definitions that can be executed together.
///
/// `Tasks` is a wrapper around a vector of [`TaskDefinition`] instances, providing
/// a convenient way to manage and organize multiple tasks. It implements `Deref` and
/// `DerefMut` to allow direct access to the underlying vector's methods.
///
/// This type is particularly useful when building a sequence of tasks to be executed
/// as part of a larger workflow or playbook. Use [`add_task`](Tasks::add_task)
/// for ordinary tasks or [`add_task_with_retry_policy`](Tasks::add_task_with_retry_policy)
/// to select a retry algorithm for one root task tree.
///
/// # Example
///
/// ```rust
/// use genja_core::genja_task;
/// use genja_core::inventory::Host;
/// use genja_core::task::{HostTaskResult, Task, TaskRuntimeContext, TaskSuccess, Tasks};
///
/// struct MyTask;
///
/// #[genja_task(name = "task")]
/// impl MyTask {
///     async fn start_async(
///         &self,
///         _host: &Host,
///         _context: &TaskRuntimeContext,
///     ) -> Result<HostTaskResult, genja_core::task::TaskError> {
///         Ok(HostTaskResult::passed(TaskSuccess::new()))
///     }
/// }
///
/// let mut tasks = Tasks::new();
/// tasks.add_task(MyTask);
/// tasks.add_task(MyTask);
/// assert_eq!(tasks.len(), 2);
/// ```
#[derive(Default)]
pub struct Tasks(Vec<TaskDefinition>);

impl Tasks {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn add_task<T: Task + 'static>(&mut self, task: T) {
        self.0.push(TaskDefinition::new(task));
    }

    /// Add an explicitly designated recovery root to this ordered list.
    ///
    /// Recovery may restore a host blocked by an earlier ordinary failure only
    /// when the root and every descendant pass on that host.
    pub fn add_recovery_task<T: Task + 'static>(&mut self, task: T) {
        self.0.push(TaskDefinition::new(task).with_recovery_root());
    }

    /// Add a task tree with a retry policy for this root and its subtasks.
    ///
    /// A subtask can select its own built-in policy. The policy does not enable
    /// retries or change any task's attempt limit, base delay, or per-host
    /// attempt count. It is stored in the task definition used by the runner.
    pub fn add_task_with_retry_policy<T, P>(&mut self, task: T, policy: P)
    where
        T: Task + 'static,
        P: TaskRetryPolicy + 'static,
    {
        self.0
            .push(TaskDefinition::new(task).with_retry_policy(policy));
    }
}

impl Deref for Tasks {
    type Target = Vec<TaskDefinition>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Tasks {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::{
        BaseBuilderHost, Connection, ConnectionKey, Host, ResolvedConnectionParams,
    };
    use async_trait::async_trait;
    use log::{LevelFilter, Log, Metadata, Record};
    use serde_json::json;
    use std::fmt;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;
    use tokio::runtime::Builder;

    fn run_async<F: Future>(future: F) -> F::Output {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(future)
    }

    #[derive(Debug)]
    struct TestTaskFailureError;

    impl fmt::Display for TestTaskFailureError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "task failure test error")
        }
    }

    impl Error for TestTaskFailureError {}

    #[derive(Debug)]
    struct ExternalFailurePayload {
        code: u16,
    }

    impl fmt::Display for ExternalFailurePayload {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "external failure code {}", self.code)
        }
    }

    struct TestTask {
        name: &'static str,
        subs: Vec<Arc<dyn Task>>,
        counter: Arc<AtomicUsize>,
    }

    struct ContinuationTask {
        name: &'static str,
        result: HostTaskResult,
        router2_result: Option<HostTaskResult>,
        children: Vec<Arc<dyn Task>>,
        starts: Arc<AtomicUsize>,
        processors: Vec<String>,
    }

    impl ContinuationTask {
        fn new(name: &'static str, result: HostTaskResult) -> Self {
            Self {
                name,
                result,
                router2_result: None,
                children: Vec::new(),
                starts: Arc::new(AtomicUsize::new(0)),
                processors: Vec::new(),
            }
        }
    }

    struct ProcessorTask {
        name: &'static str,
        processors: Vec<String>,
    }

    struct CountingProcessor {
        calls: Arc<AtomicUsize>,
    }

    struct RecoveringProcessor;

    struct SlowFinishProcessor;

    struct TestProcessorResolver {
        processor: Arc<dyn TaskProcessor>,
    }

    struct FailingTask;

    struct SkippingTask;

    struct DryRunInfoTask;

    struct IdempotencyInfoTask;

    struct SessionVerificationInfoTask {
        config: SessionVerificationConfig,
    }

    struct SessionVerificationRuntimeTask {
        start_calls: Arc<AtomicUsize>,
        result: HostTaskResult,
        config: SessionVerificationConfig,
        connection_plugin_name: Option<&'static str>,
        supports_dry_run: bool,
    }

    struct FlakyTask {
        name: &'static str,
        attempts: Arc<AtomicUsize>,
        succeed_on_attempt: usize,
    }

    struct RetryConfiguredFlakyTask {
        inner: FlakyTask,
        retry_config: TaskRetryConfig,
    }

    struct RecordingFlakyTask {
        name: &'static str,
        attempts: Arc<AtomicUsize>,
        attempt_times: Arc<Mutex<Vec<Instant>>>,
        succeed_on_attempt: usize,
    }

    struct AttemptRecordingFlakyTask {
        name: &'static str,
        attempts: Arc<AtomicUsize>,
        current_attempts: Arc<Mutex<Vec<usize>>>,
        succeed_on_attempt: usize,
    }

    struct IdempotentAsyncRuntimeTask {
        check_calls: Arc<AtomicUsize>,
        start_calls: Arc<AtomicUsize>,
        check_result: IdempotencyCheck,
    }

    struct IdempotentBlockingRuntimeTask {
        check_calls: Arc<AtomicUsize>,
        start_calls: Arc<AtomicUsize>,
        check_result: IdempotencyCheck,
    }

    struct DryRunIdempotentRuntimeTask {
        check_calls: Arc<AtomicUsize>,
        dry_run_calls: Arc<AtomicUsize>,
        start_calls: Arc<AtomicUsize>,
    }

    struct CheckAndVerifyAsyncRuntimeTask {
        check_calls: Arc<AtomicUsize>,
        start_calls: Arc<AtomicUsize>,
        check_results: Arc<Mutex<Vec<IdempotencyCheck>>>,
        start_result: HostTaskResult,
    }

    struct CheckAndVerifySessionRuntimeTask {
        check_calls: Arc<AtomicUsize>,
        start_calls: Arc<AtomicUsize>,
        check_results: Arc<Mutex<Vec<IdempotencyCheck>>>,
        check_sessions: Arc<Mutex<Vec<String>>>,
        config: SessionVerificationConfig,
    }

    struct RecordingSessionVerificationResolver {
        resolve_calls: Arc<AtomicUsize>,
        replace_calls: Arc<AtomicUsize>,
        fail_until_attempt: usize,
    }

    struct TaggedSessionVerificationResolver {
        replace_calls: Arc<AtomicUsize>,
    }

    #[derive(Debug)]
    struct TestConnection {
        key: ConnectionKey,
        alive: bool,
    }

    #[derive(Debug)]
    struct TaggedTestConnection {
        key: ConnectionKey,
        tag: &'static str,
        alive: bool,
    }

    #[async_trait]
    impl Connection for TestConnection {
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
        ) -> Result<(), crate::inventory::ConnectionOpenError> {
            self.alive = true;
            Ok(())
        }

        fn close(&mut self) -> Result<ConnectionKey, crate::inventory::ConnectionCloseError> {
            self.alive = false;
            Ok(self.key.clone())
        }
    }

    #[async_trait]
    impl Connection for TaggedTestConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
            Box::new(Self {
                key: key.clone(),
                tag: self.tag,
                alive: false,
            })
        }

        fn is_alive(&self) -> bool {
            self.alive
        }

        async fn open(
            &mut self,
            _params: &ResolvedConnectionParams,
        ) -> Result<(), crate::inventory::ConnectionOpenError> {
            self.alive = true;
            Ok(())
        }

        async fn execute_command(&mut self, _command: &str) -> Result<String, String> {
            Ok(self.tag.to_string())
        }

        fn close(&mut self) -> Result<ConnectionKey, crate::inventory::ConnectionCloseError> {
            self.alive = false;
            Ok(self.key.clone())
        }
    }

    struct UnsupportedConnectionReplacementResolver;

    #[async_trait]
    impl TaskConnectionResolver for UnsupportedConnectionReplacementResolver {
        async fn resolve_task_connection(
            &self,
            _task: &dyn Task,
            _hostname: &str,
            _options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<
            Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
            crate::inventory::ConnectionOpenError,
        > {
            Ok(None)
        }
    }

    #[async_trait]
    impl TaskConnectionResolver for RecordingSessionVerificationResolver {
        async fn resolve_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
            _options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<
            Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
            crate::inventory::ConnectionOpenError,
        > {
            self.resolve_calls.fetch_add(1, Ordering::SeqCst);
            let Some(key) = task.get_connection_key(hostname) else {
                return Ok(None);
            };
            Ok(Some(Arc::new(tokio::sync::Mutex::new(TestConnection {
                key,
                alive: true,
            }))))
        }

        async fn replace_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
        ) -> Result<Option<Arc<tokio::sync::Mutex<dyn Connection>>>, crate::GenjaError> {
            let attempt = self.replace_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt <= self.fail_until_attempt {
                return Err(crate::GenjaError::Message(format!(
                    "replacement attempt {attempt} failed"
                )));
            }

            let Some(key) = task.get_connection_key(hostname) else {
                return Ok(None);
            };
            Ok(Some(Arc::new(tokio::sync::Mutex::new(TestConnection {
                key,
                alive: true,
            }))))
        }
    }

    #[async_trait]
    impl TaskConnectionResolver for TaggedSessionVerificationResolver {
        async fn resolve_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
            _options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<
            Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
            crate::inventory::ConnectionOpenError,
        > {
            let Some(key) = task.get_connection_key(hostname) else {
                return Ok(None);
            };
            Ok(Some(Arc::new(tokio::sync::Mutex::new(
                TaggedTestConnection {
                    key,
                    tag: "initial",
                    alive: true,
                },
            ))))
        }

        async fn replace_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
        ) -> Result<Option<Arc<tokio::sync::Mutex<dyn Connection>>>, crate::GenjaError> {
            self.replace_calls.fetch_add(1, Ordering::SeqCst);
            let Some(key) = task.get_connection_key(hostname) else {
                return Ok(None);
            };
            Ok(Some(Arc::new(tokio::sync::Mutex::new(
                TaggedTestConnection {
                    key,
                    tag: "replacement",
                    alive: true,
                },
            ))))
        }
    }

    impl TaskInfo for TestTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    impl TaskInfo for ContinuationTask {
        fn name(&self) -> &str {
            self.name
        }

        fn processor_names(&self) -> Vec<&str> {
            self.processors.iter().map(String::as_str).collect()
        }
    }

    #[async_trait]
    impl Task for ContinuationTask {
        async fn start_async(
            &self,
            host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(if host.hostname() == Some("router2") {
                self.router2_result.as_ref().unwrap_or(&self.result).clone()
            } else {
                self.result.clone()
            })
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            self.children.clone()
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for TestTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.counter.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(TaskSuccess::new()))
        }

        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            self.subs.clone()
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for ProcessorTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }

        fn processor_names(&self) -> Vec<&str> {
            self.processors.iter().map(String::as_str).collect()
        }
    }

    impl TaskInfo for DryRunInfoTask {
        fn name(&self) -> &str {
            "dry-run-info"
        }

        fn supports_dry_run(&self) -> bool {
            true
        }
    }

    impl TaskInfo for IdempotencyInfoTask {
        fn name(&self) -> &str {
            "idempotency-info"
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::CheckAndVerify
        }
    }

    impl TaskInfo for SessionVerificationInfoTask {
        fn name(&self) -> &str {
            "session-verification-info"
        }

        fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
            Some(&self.config)
        }
    }

    impl TaskInfo for SessionVerificationRuntimeTask {
        fn name(&self) -> &str {
            "session-verification-runtime"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            self.connection_plugin_name
        }

        fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
            Some(&self.config)
        }

        fn supports_dry_run(&self) -> bool {
            self.supports_dry_run
        }
    }

    #[async_trait]
    impl Task for SessionVerificationInfoTask {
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

    #[async_trait]
    impl Task for SessionVerificationRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }

        async fn dry_run_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for IdempotentAsyncRuntimeTask {
        fn name(&self) -> &str {
            "idempotent-async-runtime"
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::Check
        }
    }

    #[async_trait]
    impl Task for IdempotentAsyncRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("applied"),
            ))
        }

        async fn check_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.check_result.clone())
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for IdempotentBlockingRuntimeTask {
        fn name(&self) -> &str {
            "idempotent-blocking-runtime"
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::Check
        }
    }

    #[async_trait]
    impl Task for IdempotentBlockingRuntimeTask {
        fn start(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("applied"),
            ))
        }

        fn check(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.check_result.clone())
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Blocking
        }
    }

    impl TaskInfo for DryRunIdempotentRuntimeTask {
        fn name(&self) -> &str {
            "dry-run-idempotent-runtime"
        }

        fn supports_dry_run(&self) -> bool {
            true
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::Check
        }
    }

    impl TaskInfo for CheckAndVerifyAsyncRuntimeTask {
        fn name(&self) -> &str {
            "check-and-verify-async-runtime"
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::CheckAndVerify
        }
    }

    impl TaskInfo for CheckAndVerifySessionRuntimeTask {
        fn name(&self) -> &str {
            "check-and-verify-session-runtime"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn idempotency_mode(&self) -> IdempotencyMode {
            IdempotencyMode::CheckAndVerify
        }

        fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
            Some(&self.config)
        }
    }

    #[async_trait]
    impl Task for CheckAndVerifyAsyncRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.start_result.clone())
        }

        async fn check_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            let mut check_results = self
                .check_results
                .lock()
                .expect("check results lock should not be poisoned");
            Ok(check_results.remove(0))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for CheckAndVerifySessionRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("applied"),
            ))
        }

        async fn check_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            let session = context
                .execute_command("session")
                .await?
                .unwrap_or_else(|| "none".to_string());
            self.check_sessions
                .lock()
                .expect("check sessions lock should not be poisoned")
                .push(session);
            let mut check_results = self
                .check_results
                .lock()
                .expect("check results lock should not be poisoned");
            Ok(check_results.remove(0))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for DryRunIdempotentRuntimeTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new().with_changed(true),
            ))
        }

        async fn dry_run_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.dry_run_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary(format!("dry_run={}", context.dry_run())),
            ))
        }

        async fn check_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            Ok(IdempotencyCheck::converged("already converged"))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for IdempotencyInfoTask {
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

    #[async_trait]
    impl Task for DryRunInfoTask {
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

    #[async_trait]
    impl Task for ProcessorTask {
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

    impl TaskProcessor for CountingProcessor {
        fn on_task_start(
            &self,
            _context: &TaskProcessorContext,
            _results: &mut TaskResults,
        ) -> Result<(), crate::GenjaError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_task_finish(
            &self,
            _context: &TaskProcessorContext,
            _results: &mut TaskResults,
        ) -> Result<(), crate::GenjaError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_instance_start(
            &self,
            _context: &TaskProcessorContext,
        ) -> Result<(), crate::GenjaError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_instance_finish(
            &self,
            _context: &TaskProcessorContext,
            _result: &mut HostTaskResult,
        ) -> Result<(), crate::GenjaError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    impl TaskProcessor for RecoveringProcessor {
        fn on_instance_finish(
            &self,
            _context: &TaskProcessorContext,
            result: &mut HostTaskResult,
        ) -> Result<(), crate::GenjaError> {
            if result.is_failed() {
                *result = HostTaskResult::passed(TaskSuccess::new());
            }
            Ok(())
        }
    }

    impl TaskProcessor for SlowFinishProcessor {
        fn on_instance_finish(
            &self,
            _context: &TaskProcessorContext,
            _result: &mut HostTaskResult,
        ) -> Result<(), crate::GenjaError> {
            std::thread::sleep(Duration::from_millis(20));
            Ok(())
        }
    }

    impl TaskProcessorResolver for TestProcessorResolver {
        fn resolve_task_processor(&self, name: &str) -> Option<Arc<dyn TaskProcessor>> {
            (name == "selected").then(|| Arc::clone(&self.processor))
        }
    }

    impl TaskInfo for FailingTask {
        fn name(&self) -> &str {
            "failing"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for FailingTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Ok(HostTaskResult::failed(TaskFailure::new(
                TestTaskFailureError,
            )))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    impl TaskInfo for SkippingTask {
        fn name(&self) -> &str {
            "skipping"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for SkippingTask {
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

    impl TaskInfo for FlakyTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    impl TaskInfo for RetryConfiguredFlakyTask {
        fn name(&self) -> &str {
            self.inner.name()
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            self.inner.connection_plugin_name()
        }

        fn options(&self) -> Option<&Value> {
            self.inner.options()
        }

        fn retry_config(&self) -> Option<&TaskRetryConfig> {
            Some(&self.retry_config)
        }
    }

    impl TaskInfo for RecordingFlakyTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    impl TaskInfo for AttemptRecordingFlakyTask {
        fn name(&self) -> &str {
            self.name
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for RetryConfiguredFlakyTask {
        async fn start_async(
            &self,
            host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.inner.start_async(host, context).await
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for RecordingFlakyTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.attempt_times
                .lock()
                .expect("attempt times lock should not be poisoned")
                .push(Instant::now());
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt >= self.succeed_on_attempt {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            } else {
                Ok(HostTaskResult::failed(
                    TaskFailure::new(TestTaskFailureError)
                        .with_kind(TaskFailureKind::External)
                        .with_retryable(true),
                ))
            }
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for AttemptRecordingFlakyTask {
        async fn start_async(
            &self,
            _host: &Host,
            context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.current_attempts
                .lock()
                .expect("current attempts lock should not be poisoned")
                .push(context.current_attempt());
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt >= self.succeed_on_attempt {
                Ok(HostTaskResult::passed(TaskSuccess::new()))
            } else {
                Ok(HostTaskResult::failed(
                    TaskFailure::new(TestTaskFailureError)
                        .with_kind(TaskFailureKind::External)
                        .with_retryable(true),
                ))
            }
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[async_trait]
    impl Task for FlakyTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt >= self.succeed_on_attempt {
                Ok(HostTaskResult::passed(
                    TaskSuccess::new().with_summary(format!("passed on attempt {attempt}")),
                ))
            } else {
                Ok(HostTaskResult::failed(
                    TaskFailure::new(TestTaskFailureError)
                        .with_kind(TaskFailureKind::Connection)
                        .with_retryable(true)
                        .with_message(TaskMessage::new(
                            MessageLevel::Warning,
                            format!("attempt {attempt} failed"),
                        )),
                ))
            }
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[derive(Default)]
    struct TestLogger {
        entries: Mutex<Vec<String>>,
    }

    impl TestLogger {
        fn clear(&self) {
            self.entries
                .lock()
                .expect("logger lock should not be poisoned")
                .clear();
        }

        fn entries(&self) -> Vec<String> {
            self.entries
                .lock()
                .expect("logger lock should not be poisoned")
                .clone()
        }
    }

    impl Log for TestLogger {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &Record<'_>) {
            if self.enabled(record.metadata()) {
                self.entries
                    .lock()
                    .expect("logger lock should not be poisoned")
                    .push(format!("{} {}", record.level(), record.args()));
            }
        }

        fn flush(&self) {}
    }

    fn test_logger() -> &'static TestLogger {
        static LOGGER: OnceLock<&'static TestLogger> = OnceLock::new();
        LOGGER.get_or_init(|| {
            let logger = Box::leak(Box::new(TestLogger::default()));
            let _ = log::set_logger(logger);
            log::set_max_level(LevelFilter::Debug);
            logger
        })
    }

    fn log_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn chain(depth: usize, counter: Arc<AtomicUsize>) -> Arc<dyn Task> {
        if depth == 1 {
            return Arc::new(TestTask {
                name: "leaf",
                subs: Vec::new(),
                counter,
            });
        }

        let child = chain(depth - 1, counter.clone());
        Arc::new(TestTask {
            name: "node",
            subs: vec![child],
            counter,
        })
    }

    #[test]
    fn start_runs_within_max_depth() {
        let counter = Arc::new(AtomicUsize::new(0));
        let root = chain(3, counter.clone());
        let task = TaskDefinition::new(TestTask {
            name: "root",
            subs: vec![root],
            counter: counter.clone(),
        });
        let host = Host::builder().hostname("router1").build();

        let mut results = TaskResults::new("root");
        run_async(task.start("router1", &host, &mut results, 4)).expect("start should succeed");
        assert_eq!(counter.load(Ordering::SeqCst), 4);
        assert!(results.host_result("router1").is_some());
        assert!(results.sub_task("node").is_some());
        assert!(results.started_at().is_some());
        assert!(results.finished_at().is_some());
        assert!(results.duration_display().is_some());
        let node_results = results
            .sub_task("node")
            .expect("sub-task results should exist after execution");
        assert!(node_results.started_at().is_some());
        assert!(node_results.finished_at().is_some());
        assert!(node_results.duration_display().is_some());
    }

    #[test]
    fn subtask_continuation_uses_final_parent_outcome_and_skips_without_hooks() {
        let cases = [
            (HostTaskResult::passed(TaskSuccess::new()), true),
            (
                HostTaskResult::passed_with_warnings(TaskSuccess::new()),
                true,
            ),
            (
                HostTaskResult::failed(TaskFailure::new(TestTaskFailureError)),
                false,
            ),
            (HostTaskResult::skipped_with_reason("authored_skip"), false),
        ];
        for (parent_result, should_continue) in cases {
            for mode in [
                SubtaskContinuation::OnParentSuccess,
                SubtaskContinuation::Always,
            ] {
                let mut child =
                    ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
                child.processors.push("selected".to_string());
                let child_starts = Arc::clone(&child.starts);
                let mut root = ContinuationTask::new("root", parent_result.clone());
                root.children.push(Arc::new(child));
                let processor_calls = Arc::new(AtomicUsize::new(0));
                let resolver = Arc::new(TestProcessorResolver {
                    processor: Arc::new(CountingProcessor {
                        calls: Arc::clone(&processor_calls),
                    }),
                });
                let task = TaskDefinition::new(root).with_processor_resolver(resolver);
                let host = Host::builder().hostname("router1").build();
                let mut results = TaskResults::new("root");
                let options = TaskRunOptions::new(1).with_subtask_continuation(mode);
                run_async(task.start_with_options("router1", &host, &mut results, options))
                    .expect("task tree should complete");

                let child_result = results
                    .sub_task("child")
                    .and_then(|subtask| subtask.host_result("router1"))
                    .expect("child should have a host result");
                let child_runs = mode == SubtaskContinuation::Always || should_continue;
                assert_eq!(child_starts.load(Ordering::SeqCst), usize::from(child_runs));
                assert_eq!(
                    processor_calls.load(Ordering::SeqCst),
                    if child_runs { 4 } else { 0 }
                );
                if child_runs {
                    assert!(child_result.is_passed());
                } else {
                    assert_eq!(
                        child_result.skipped_detail().and_then(TaskSkip::reason),
                        Some("parent_not_successful")
                    );
                }
            }
        }
    }

    #[test]
    fn subtask_continuation_is_per_host_and_recurses_into_skipped_descendants() {
        let grandchild =
            ContinuationTask::new("grandchild", HostTaskResult::passed(TaskSuccess::new()));
        let grandchild_starts = Arc::clone(&grandchild.starts);
        let mut child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        child.processors.push("selected".to_string());
        child.children.push(Arc::new(grandchild));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new("root", HostTaskResult::passed(TaskSuccess::new()));
        root.router2_result = Some(HostTaskResult::failed(TaskFailure::new(
            TestTaskFailureError,
        )));
        root.children.push(Arc::new(child));
        let processor_calls = Arc::new(AtomicUsize::new(0));
        let task =
            TaskDefinition::new(root).with_processor_resolver(Arc::new(TestProcessorResolver {
                processor: Arc::new(CountingProcessor {
                    calls: Arc::clone(&processor_calls),
                }),
            }));
        let mut results = TaskResults::new("root");
        for hostname in ["router2", "router1"] {
            let host = Host::builder().hostname(hostname).build();
            run_async(task.start_with_options(
                hostname,
                &host,
                &mut results,
                TaskRunOptions::new(2),
            ))
            .expect("host task tree should complete");
        }

        assert_eq!(child_starts.load(Ordering::SeqCst), 1);
        assert_eq!(grandchild_starts.load(Ordering::SeqCst), 1);
        assert_eq!(processor_calls.load(Ordering::SeqCst), 4);
        let child_results = results.sub_task("child").expect("child results");
        let grandchild_results = child_results
            .sub_task("grandchild")
            .expect("grandchild results");
        for subtask in [child_results, grandchild_results] {
            assert!(
                subtask
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert_eq!(
                subtask
                    .host_result("router2")
                    .and_then(HostTaskResult::skipped_detail)
                    .and_then(TaskSkip::reason),
                Some("parent_not_successful")
            );
        }
    }

    #[test]
    fn subtask_continuation_applies_at_nested_boundaries() {
        let grandchild =
            ContinuationTask::new("grandchild", HostTaskResult::passed(TaskSuccess::new()));
        let grandchild_starts = Arc::clone(&grandchild.starts);
        let mut child = ContinuationTask::new(
            "child",
            HostTaskResult::failed(TaskFailure::new(TestTaskFailureError)),
        );
        child.children.push(Arc::new(grandchild));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new("root", HostTaskResult::passed(TaskSuccess::new()));
        root.children.push(Arc::new(child));
        let task = TaskDefinition::new(root);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");
        run_async(task.start_with_options("router1", &host, &mut results, TaskRunOptions::new(2)))
            .expect("task tree should complete");

        assert_eq!(child_starts.load(Ordering::SeqCst), 1);
        assert_eq!(grandchild_starts.load(Ordering::SeqCst), 0);
        assert_eq!(
            results
                .sub_task("child")
                .and_then(|child| child.sub_task("grandchild"))
                .and_then(|grandchild| grandchild.host_result("router1"))
                .and_then(HostTaskResult::skipped_detail)
                .and_then(TaskSkip::reason),
            Some("parent_not_successful")
        );
    }

    #[test]
    fn recovered_final_parent_result_allows_subtasks() {
        let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new(
            "root",
            HostTaskResult::failed(TaskFailure::new(TestTaskFailureError)),
        );
        root.processors.push("selected".to_string());
        root.children.push(Arc::new(child));
        let task =
            TaskDefinition::new(root).with_processor_resolver(Arc::new(TestProcessorResolver {
                processor: Arc::new(RecoveringProcessor),
            }));
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");
        run_async(task.start_with_options("router1", &host, &mut results, TaskRunOptions::new(1)))
            .expect("task tree should complete");

        assert!(
            results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_passed)
        );
        assert_eq!(child_starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn parent_success_after_retry_allows_subtasks_by_default() {
        struct RetryingParent {
            attempts: Arc<AtomicUsize>,
            child: Arc<dyn Task>,
            retry: TaskRetryConfig,
        }

        impl TaskInfo for RetryingParent {
            fn name(&self) -> &str {
                "retrying_parent"
            }

            fn retry_config(&self) -> Option<&TaskRetryConfig> {
                Some(&self.retry)
            }
        }

        #[async_trait]
        impl Task for RetryingParent {
            async fn start_async(
                &self,
                _host: &Host,
                _context: &TaskRuntimeContext,
            ) -> Result<HostTaskResult, TaskError> {
                let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
                if attempt == 1 {
                    Ok(HostTaskResult::failed(
                        TaskFailure::new(TestTaskFailureError).with_retryable(true),
                    ))
                } else {
                    Ok(HostTaskResult::passed(TaskSuccess::new()))
                }
            }

            fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
                vec![Arc::clone(&self.child)]
            }

            fn execution_mode(&self) -> TaskExecutionMode {
                TaskExecutionMode::Async
            }
        }

        let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        let child_starts = Arc::clone(&child.starts);
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(RetryingParent {
            attempts: Arc::clone(&attempts),
            child: Arc::new(child),
            retry: TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(2)
                .build(),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("retrying_parent");

        run_async(task.start_with_options("router1", &host, &mut results, TaskRunOptions::new(1)))
            .expect("parent should succeed after retry");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let parent = results.host_result("router1").expect("parent result");
        assert!(parent.is_passed());
        assert_eq!(parent.execution_metadata().attempts(), 2);
        assert_eq!(child_starts.load(Ordering::SeqCst), 1);
        assert!(
            results
                .sub_task("child")
                .and_then(|child| child.host_result("router1"))
                .is_some_and(HostTaskResult::is_passed)
        );
    }

    #[test]
    fn early_parent_failure_records_policy_skips_without_starting_children() {
        let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new("root", HostTaskResult::passed(TaskSuccess::new()));
        root.children.push(Arc::new(child));
        let task = TaskDefinition::new(root);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");
        run_async(task.start_with_options(
            "router1",
            &host,
            &mut results,
            TaskRunOptions::new(1).with_dry_run(true),
        ))
        .expect("unsupported dry-run should produce a host result");

        assert!(
            results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_failed)
        );
        assert_eq!(child_starts.load(Ordering::SeqCst), 0);
        assert_eq!(
            results
                .sub_task("child")
                .and_then(|child| child.host_result("router1"))
                .and_then(HostTaskResult::skipped_detail)
                .and_then(TaskSkip::reason),
            Some("parent_not_successful")
        );
    }

    #[test]
    fn initial_connection_error_records_failure_and_applies_continuation() {
        struct FailingInitialResolver {
            calls: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl TaskConnectionResolver for FailingInitialResolver {
            async fn resolve_task_connection(
                &self,
                task: &dyn Task,
                _hostname: &str,
                _options: &crate::inventory::ConnectionOpenOptions,
            ) -> Result<
                Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
                crate::inventory::ConnectionOpenError,
            > {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if task.name() == "parent" {
                    Err(crate::inventory::ConnectionOpenError::from(
                        "initial connection failed",
                    ))
                } else {
                    Ok(None)
                }
            }
        }

        for mode in [
            SubtaskContinuation::OnParentSuccess,
            SubtaskContinuation::Always,
        ] {
            let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
            let child_starts = Arc::clone(&child.starts);
            let mut parent =
                ContinuationTask::new("parent", HostTaskResult::passed(TaskSuccess::new()));
            let parent_starts = Arc::clone(&parent.starts);
            parent.children.push(Arc::new(child));
            let calls = Arc::new(AtomicUsize::new(0));
            let resolver = FailingInitialResolver {
                calls: Arc::clone(&calls),
            };
            let task = TaskDefinition::new(parent);
            let host = Host::builder().hostname("router1").build();
            let mut results = TaskResults::new("parent");

            run_async(task.start_with_connection_resolver_and_options(
                "router1",
                &host,
                &mut results,
                Some(&resolver),
                TaskRunOptions::new(1).with_subtask_continuation(mode),
            ))
            .expect("connection failure should be recorded as a host result");

            let parent_result = results.host_result("router1").expect("parent result");
            let failure = parent_result.failure().expect("connection failure");
            assert!(matches!(failure.kind(), TaskFailureKind::Connection));
            assert!(failure.message().contains("initial connection failed"));
            assert_eq!(parent_result.execution_metadata().attempts(), 0);
            assert!(!parent_result.execution_metadata().retried());
            assert!(!parent_result.execution_metadata().retry_exhausted());
            assert!(parent_result.execution_metadata().started_at().is_some());
            assert!(parent_result.execution_metadata().finished_at().is_some());
            assert_eq!(parent_starts.load(Ordering::SeqCst), 0);

            let child_result = results
                .sub_task("child")
                .and_then(|child| child.host_result("router1"))
                .expect("child result");
            if mode == SubtaskContinuation::Always {
                assert!(child_result.is_passed());
                assert_eq!(child_starts.load(Ordering::SeqCst), 1);
                assert_eq!(calls.load(Ordering::SeqCst), 2);
            } else {
                assert_eq!(
                    child_result.skipped_detail().and_then(TaskSkip::reason),
                    Some("parent_not_successful")
                );
                assert_eq!(child_starts.load(Ordering::SeqCst), 0);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
            }
        }
    }

    #[test]
    fn early_failure_deadline_prevents_always_subtask_continuation() {
        let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new("root", HostTaskResult::passed(TaskSuccess::new()));
        root.processors.push("selected".to_string());
        root.children.push(Arc::new(child));
        let task =
            TaskDefinition::new(root).with_processor_resolver(Arc::new(TestProcessorResolver {
                processor: Arc::new(SlowFinishProcessor),
            }));
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");
        let options = TaskRunOptions::new(1)
            .with_dry_run(true)
            .with_task_timeout(Duration::from_millis(5))
            .with_subtask_continuation(SubtaskContinuation::Always);
        run_async(task.start_with_options("router1", &host, &mut results, options))
            .expect("deadline should be recorded");

        assert!(
            results
                .host_result("router1")
                .is_some_and(is_deadline_timeout_result)
        );
        assert_eq!(child_starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn post_retry_finish_deadline_observes_cleanup_and_stops_subtasks() {
        let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
        let child_starts = Arc::clone(&child.starts);
        let mut root = ContinuationTask::new("root", HostTaskResult::passed(TaskSuccess::new()));
        let root_starts = Arc::clone(&root.starts);
        root.processors.push("selected".to_string());
        root.children.push(Arc::new(child));
        let task =
            TaskDefinition::new(root).with_processor_resolver(Arc::new(TestProcessorResolver {
                processor: Arc::new(SlowFinishProcessor),
            }));
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");
        let options = TaskRunOptions::new(1)
            .with_task_timeout(Duration::from_millis(5))
            .with_subtask_continuation(SubtaskContinuation::Always);

        run_async(task.start_with_options("router1", &host, &mut results, options))
            .expect("finish-hook deadline should be recorded");

        let result = results.host_result("router1").expect("root result");
        assert!(is_deadline_timeout_result(result));
        assert_eq!(root_starts.load(Ordering::SeqCst), 1);
        assert_eq!(result.execution_metadata().attempts(), 1);
        let details = result
            .failure()
            .and_then(TaskFailure::details)
            .expect("deadline details");
        assert_eq!(details["phase"], "instance_finish");
        assert!(details.get("cleanup_elapsed_seconds").is_some());
        assert_eq!(child_starts.load(Ordering::SeqCst), 0);
        assert!(results.sub_task("child").is_none());
    }

    #[test]
    fn unconfirmed_cleanup_guard_skips_subtasks_in_both_modes() {
        struct CleanupGuardResolver {
            unavailable: AtomicUsize,
        }

        #[async_trait]
        impl TaskConnectionResolver for CleanupGuardResolver {
            async fn resolve_task_connection(
                &self,
                _task: &dyn Task,
                _hostname: &str,
                _options: &crate::inventory::ConnectionOpenOptions,
            ) -> Result<
                Option<Arc<tokio::sync::Mutex<dyn Connection>>>,
                crate::inventory::ConnectionOpenError,
            > {
                self.unavailable.store(1, Ordering::SeqCst);
                Ok(None)
            }

            fn host_unavailable_after_timeout(&self, _hostname: &str) -> bool {
                self.unavailable.load(Ordering::SeqCst) != 0
            }
        }

        for mode in [
            SubtaskContinuation::OnParentSuccess,
            SubtaskContinuation::Always,
        ] {
            let child = ContinuationTask::new("child", HostTaskResult::passed(TaskSuccess::new()));
            let child_starts = Arc::clone(&child.starts);
            let mut parent =
                ContinuationTask::new("parent", HostTaskResult::passed(TaskSuccess::new()));
            parent.children.push(Arc::new(child));
            let task = TaskDefinition::new(parent);
            let resolver = CleanupGuardResolver {
                unavailable: AtomicUsize::new(0),
            };
            let host = Host::builder().hostname("router1").build();
            let mut results = TaskResults::new("parent");

            run_async(task.start_with_connection_resolver_and_options(
                "router1",
                &host,
                &mut results,
                Some(&resolver),
                TaskRunOptions::new(1).with_subtask_continuation(mode),
            ))
            .expect("cleanup guard should skip the child");

            assert!(
                results
                    .host_result("router1")
                    .is_some_and(HostTaskResult::is_passed)
            );
            assert_eq!(child_starts.load(Ordering::SeqCst), 0);
            assert_eq!(
                results
                    .sub_task("child")
                    .and_then(|child| child.host_result("router1"))
                    .and_then(HostTaskResult::skipped_detail)
                    .and_then(TaskSkip::reason),
                Some("timeout_cleanup_unconfirmed")
            );
        }
    }

    #[test]
    fn start_captures_host_failure_when_depth_exceeds_limit() {
        let counter = Arc::new(AtomicUsize::new(0));
        let root = chain(5, counter.clone());
        let task = TaskDefinition::new(TestTask {
            name: "root",
            subs: vec![root],
            counter: counter.clone(),
        });
        let host = Host::builder().hostname("router1").build();

        let mut results = TaskResults::new("root");
        run_async(task.start("router1", &host, &mut results, 4))
            .expect("start should capture depth overflow as a host failure");

        assert_eq!(counter.load(Ordering::SeqCst), 5);

        let level_one = results
            .sub_task("node")
            .expect("first nested node should exist");
        let level_two = level_one
            .sub_task("node")
            .expect("second nested node should exist");
        let level_three = level_two
            .sub_task("node")
            .expect("third nested node should exist");
        let level_four = level_three
            .sub_task("node")
            .expect("fourth nested node should exist");
        let level_five = level_four
            .sub_task("leaf")
            .expect("leaf task should capture failure");

        let host_result = level_five
            .host_result("router1")
            .expect("depth overflow host result should exist");
        let failure = host_result
            .failure()
            .expect("depth overflow should be recorded as a host failure");
        assert!(failure.message().contains("max task depth exceeded"));
        assert!(matches!(failure.kind(), TaskFailureKind::Internal));
        assert!(host_result.execution_metadata().started_at().is_some());
        assert_eq!(
            host_result.execution_metadata().started_at(),
            host_result.execution_metadata().finished_at()
        );
        assert_eq!(host_result.execution_metadata().duration_ns(), Some(0));
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
        assert!(!host_result.execution_metadata().dry_run());
        assert_eq!(
            level_five.started_at(),
            host_result.execution_metadata().started_at()
        );
        assert_eq!(
            level_five.finished_at(),
            host_result.execution_metadata().finished_at()
        );
    }

    #[test]
    fn start_attaches_timing_to_passed_host_results() {
        let counter = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(TestTask {
            name: "root",
            subs: Vec::new(),
            counter,
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");

        run_async(task.start("router1", &host, &mut results, 0)).expect("start should succeed");

        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_passed());
        assert!(host_result.execution_metadata().started_at().is_some());
        assert!(host_result.execution_metadata().finished_at().is_some());
        assert!(host_result.execution_metadata().duration_ns().is_some());
        assert!(
            host_result
                .execution_metadata()
                .duration_display()
                .is_some()
        );
    }

    #[test]
    fn start_attaches_timing_to_failed_host_results() {
        let task = TaskDefinition::new(FailingTask);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("failing");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should record a failed result");

        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_failed());
        assert!(host_result.execution_metadata().started_at().is_some());
        assert!(host_result.execution_metadata().finished_at().is_some());
        assert!(host_result.execution_metadata().duration_ns().is_some());
        assert!(
            host_result
                .execution_metadata()
                .duration_display()
                .is_some()
        );
    }

    #[test]
    fn start_does_not_attach_timing_to_skipped_host_results() {
        let task = TaskDefinition::new(SkippingTask);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("skipping");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should record a skipped result");

        let skip = results
            .host_result("router1")
            .and_then(HostTaskResult::skipped_detail)
            .expect("host result should be skipped");
        assert_eq!(skip.reason(), Some("filtered"));
        assert_eq!(skip.message(), None);
    }

    #[test]
    fn idempotent_async_converged_check_skips_start_and_passes_unchanged() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(IdempotentAsyncRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_result: IdempotencyCheck::converged("already configured")
                .with_details(json!({"current": "desired"})),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("idempotent-async-runtime");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("converged check should pass");

        assert_eq!(check_calls.load(Ordering::SeqCst), 1);
        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        let host_result = results.host_result("router1").expect("host should pass");
        assert_eq!(host_result.status(), "passed");
        let success = host_result.success().expect("host should pass");
        assert!(!success.changed());
        assert_eq!(success.summary(), Some("already configured"));
        assert_eq!(
            success.metadata(),
            Some(&json!({
                "idempotency": {
                    "state": "converged",
                    "details": {
                        "current": "desired",
                    }
                }
            }))
        );
    }

    #[test]
    fn idempotent_blocking_change_required_invokes_start_once() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(IdempotentBlockingRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_result: IdempotencyCheck::change_required("+configured")
                .with_details(json!({"desired": "configured"})),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("idempotent-blocking-runtime");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("change-required check should invoke start");

        assert_eq!(check_calls.load(Ordering::SeqCst), 1);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        let success = results
            .host_result("router1")
            .and_then(HostTaskResult::success)
            .expect("host should pass");
        assert!(success.changed());
        assert_eq!(success.summary(), Some("applied"));
    }

    #[test]
    fn dry_run_does_not_invoke_idempotency_check() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let dry_run_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(DryRunIdempotentRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            dry_run_calls: Arc::clone(&dry_run_calls),
            start_calls: Arc::clone(&start_calls),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("dry-run-idempotent-runtime");

        run_async(task.start_with_options(
            "router1",
            &host,
            &mut results,
            TaskRunOptions::new(0).with_dry_run(true),
        ))
        .expect("dry-run should execute without idempotency check");

        assert_eq!(check_calls.load(Ordering::SeqCst), 0);
        assert_eq!(dry_run_calls.load(Ordering::SeqCst), 1);
        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.execution_metadata().dry_run());
        let success = host_result.success().expect("host should pass");
        assert!(success.changed());
        assert_eq!(success.summary(), Some("dry_run=true"));
    }

    #[test]
    fn check_and_verify_preserves_successful_application_result_after_convergence() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(CheckAndVerifyAsyncRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::converged("verified")
                    .with_details(json!({"current": "configured"})),
            ])),
            start_result: HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("applied")
                    .with_diff("+configured"),
            ),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-async-runtime");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("check-and-verify should preserve successful application");

        assert_eq!(check_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        let success = results
            .host_result("router1")
            .and_then(HostTaskResult::success)
            .expect("host should pass");
        assert!(success.changed());
        assert_eq!(success.summary(), Some("applied"));
        assert_eq!(success.diff(), Some("+configured"));
    }

    #[test]
    fn check_and_verify_change_required_post_check_returns_validation_failure() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(CheckAndVerifyAsyncRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::change_required("+remaining")
                    .with_details(json!({"desired": "remaining"})),
            ])),
            start_result: HostTaskResult::passed(
                TaskSuccess::new()
                    .with_changed(true)
                    .with_summary("applied"),
            ),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-async-runtime");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("validation failure should be captured as a host result");

        assert_eq!(check_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        let failure = results
            .host_result("router1")
            .and_then(HostTaskResult::failure)
            .expect("host should fail validation");
        assert!(matches!(failure.kind(), TaskFailureKind::Validation));
        assert_eq!(
            failure.message(),
            "Configuration did not converge after application"
        );
        assert_eq!(
            failure.details(),
            Some(&json!({
                "application_completed": true,
                "configuration_may_have_changed": true,
                "remaining_diff": "+remaining",
                "idempotency": {
                    "state": "change_required",
                    "details": {
                        "desired": "remaining",
                    },
                },
            }))
        );
    }

    #[test]
    fn check_and_verify_does_not_verify_after_failed_application_result() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(CheckAndVerifyAsyncRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::converged("would not be called"),
            ])),
            start_result: HostTaskResult::failed(
                TaskFailure::new(crate::GenjaError::Message("apply failed".to_string()))
                    .with_kind(TaskFailureKind::Command),
            ),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-async-runtime");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("application failure should be captured");

        assert_eq!(check_calls.load(Ordering::SeqCst), 1);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        let failure = results
            .host_result("router1")
            .and_then(HostTaskResult::failure)
            .expect("host should preserve application failure");
        assert!(matches!(failure.kind(), TaskFailureKind::Command));
        assert_eq!(failure.message(), "apply failed");
    }

    #[test]
    fn check_and_verify_with_session_verification_uses_replacement_connection_for_post_check() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let check_sessions = Arc::new(Mutex::new(Vec::new()));
        let task = TaskDefinition::new(CheckAndVerifySessionRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::converged("configured"),
            ])),
            check_sessions: Arc::clone(&check_sessions),
            config: SessionVerificationConfig::new(1, 0),
        });
        let resolver = TaggedSessionVerificationResolver {
            replace_calls: Arc::clone(&replace_calls),
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-session-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("combined verification should succeed");

        assert_eq!(check_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *check_sessions
                .lock()
                .expect("check sessions lock should not be poisoned"),
            vec!["initial".to_string(), "replacement".to_string()]
        );
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_passed());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            Some(SessionVerificationMetadata::new(true, 1, true))
        );
    }

    #[test]
    fn check_and_verify_with_session_verification_returns_validation_failure_after_replacement() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let check_sessions = Arc::new(Mutex::new(Vec::new()));
        let task = TaskDefinition::new(CheckAndVerifySessionRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::change_required("+remaining")
                    .with_details(json!({"desired": "remaining"})),
            ])),
            check_sessions: Arc::clone(&check_sessions),
            config: SessionVerificationConfig::new(1, 0),
        });
        let resolver = TaggedSessionVerificationResolver {
            replace_calls: Arc::clone(&replace_calls),
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-session-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("combined verification failure should be captured");

        assert_eq!(check_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *check_sessions
                .lock()
                .expect("check sessions lock should not be poisoned"),
            vec!["initial".to_string(), "replacement".to_string()]
        );
        let host_result = results.host_result("router1").expect("host result");
        let failure = host_result.failure().expect("host should fail validation");
        assert!(matches!(failure.kind(), TaskFailureKind::Validation));
        assert_eq!(
            failure.details(),
            Some(&json!({
                "application_completed": true,
                "configuration_may_have_changed": true,
                "remaining_diff": "+remaining",
                "idempotency": {
                    "state": "change_required",
                    "details": {
                        "desired": "remaining",
                    },
                },
            }))
        );
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            Some(SessionVerificationMetadata::new(true, 1, true))
        );
    }

    #[test]
    fn retry_converged_pre_check_returns_passed_with_warnings() {
        let check_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(CheckAndVerifyAsyncRuntimeTask {
            check_calls: Arc::clone(&check_calls),
            start_calls: Arc::clone(&start_calls),
            check_results: Arc::new(Mutex::new(vec![
                IdempotencyCheck::change_required("+configured"),
                IdempotencyCheck::converged("already configured after retry")
                    .with_details(json!({"current": "configured"})),
            ])),
            start_result: HostTaskResult::failed(
                TaskFailure::new(crate::GenjaError::Message("apply failed".to_string()))
                    .with_kind(TaskFailureKind::Command)
                    .with_retryable(true),
            ),
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(2)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("check-and-verify-async-runtime");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("retry should finish with a warning-bearing pass");

        assert_eq!(check_calls.load(Ordering::SeqCst), 2);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        let host_result = results.host_result("router1").expect("host result");
        assert_eq!(host_result.status(), "passed_with_warnings");
        assert!(matches!(
            host_result.outcome(),
            HostTaskOutcome::PassedWithWarnings(_)
        ));
        assert_eq!(host_result.execution_metadata().attempts(), 2);
        assert!(host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
        let success = host_result.success().expect("host should pass");
        assert!(!success.changed());
        assert_eq!(success.summary(), Some("already configured after retry"));
        assert_eq!(success.warnings(), [IDEMPOTENCY_RETRY_CONVERGED_WARNING]);
        assert_eq!(
            success.metadata(),
            Some(&json!({
                "idempotency": {
                    "state": "converged",
                    "details": {
                        "current": "configured",
                    },
                    "converged_after_retry": true,
                    "previous_attempts_may_have_changed_state": true,
                    "previous_attempts_may_have_skipped_finalization": true,
                },
            }))
        );
    }

    #[test]
    fn start_retries_retryable_failures_when_enabled_by_runner_config() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(FlakyTask {
            name: "flaky",
            attempts: Arc::clone(&attempts),
            succeed_on_attempt: 2,
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(3)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("flaky");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should succeed after retry");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_passed());
        assert_eq!(host_result.execution_metadata().attempts(), 2);
        assert!(host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn task_runtime_context_exposes_current_retry_attempt() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let current_attempts = Arc::new(Mutex::new(Vec::new()));
        let task = TaskDefinition::new(AttemptRecordingFlakyTask {
            name: "attempt_recording",
            attempts: Arc::clone(&attempts),
            current_attempts: Arc::clone(&current_attempts),
            succeed_on_attempt: 3,
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(3)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("attempt_recording");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should expose the current attempt during retries");

        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(
            *current_attempts
                .lock()
                .expect("current attempts lock should not be poisoned"),
            vec![1, 2, 3]
        );
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_passed());
        assert_eq!(host_result.execution_metadata().attempts(), 3);
    }

    #[test]
    fn retry_config_builder_sets_optional_task_retry_metadata() {
        let retry_config = TaskRetryConfig::builder()
            .allow(true)
            .max_attempts(3)
            .delay_ms(250)
            .build();

        assert_eq!(retry_config.allow(), Some(true));
        assert_eq!(retry_config.max_attempts(), Some(3));
        assert_eq!(retry_config.delay_ms(), Some(250));

        let clamped_retry_config = TaskRetryConfig::builder().max_attempts(0).build();
        assert_eq!(clamped_retry_config.max_attempts(), Some(1));
    }

    #[test]
    fn retry_config_validates_all_exponential_parameters_and_preserves_existing_shape() {
        let error = serde_json::from_str::<TaskRetryConfig>(
            r#"{"policy":"exponential","factor":1,"max_delay_ms":0}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("factor must be at least 2"));
        assert!(error.contains("max_delay_ms must be between 1 and 86400000"));

        let selected = TaskRetryConfig::builder()
            .policy(TaskRetryPolicyKind::Exponential)
            .factor(3)
            .max_delay_ms(60_000)
            .build();
        assert_eq!(selected.policy(), Some(TaskRetryPolicyKind::Exponential));
        assert_eq!(selected.factor(), Some(3));
        assert_eq!(selected.max_delay_ms(), Some(60_000));
        assert_eq!(
            serde_json::to_value(TaskRetryConfig::new(Some(true), Some(3), Some(250))).unwrap(),
            json!({"allow": true, "max_attempts": 3, "delay_ms": 250})
        );
    }

    #[test]
    fn start_uses_task_retry_config_over_default_policy() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(RetryConfiguredFlakyTask {
            inner: FlakyTask {
                name: "task_retry_override",
                attempts: Arc::clone(&attempts),
                succeed_on_attempt: 2,
            },
            retry_config: TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(3)
                .build(),
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("task_retry_override");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should use task retry config");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_passed());
        assert_eq!(host_result.execution_metadata().attempts(), 2);
        assert!(host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_merges_task_retry_config_over_runner_retry_config_field_by_field() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(RetryConfiguredFlakyTask {
            inner: FlakyTask {
                name: "field_by_field_retry",
                attempts: Arc::clone(&attempts),
                succeed_on_attempt: 3,
            },
            retry_config: TaskRetryConfig::builder().allow(true).build(),
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(TaskRetryConfig::builder().max_attempts(3).build())
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("field_by_field_retry");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should merge task retry config over runner retry config");

        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_passed());
        assert_eq!(host_result.execution_metadata().attempts(), 3);
        assert!(host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_delays_before_retry_attempts() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempt_times = Arc::new(Mutex::new(Vec::new()));
        let task = TaskDefinition::new(RecordingFlakyTask {
            name: "delayed_retry",
            attempts: Arc::clone(&attempts),
            attempt_times: Arc::clone(&attempt_times),
            succeed_on_attempt: 2,
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(2)
                    .delay_ms(20)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("delayed_retry");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should delay before the retry attempt");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let attempt_times = attempt_times
            .lock()
            .expect("attempt times lock should not be poisoned");
        assert_eq!(attempt_times.len(), 2);
        assert!(attempt_times[1].duration_since(attempt_times[0]) >= Duration::from_millis(20));
    }

    #[test]
    fn start_marks_retry_exhausted_after_final_retryable_failure() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(FlakyTask {
            name: "always_fails",
            attempts: Arc::clone(&attempts),
            succeed_on_attempt: usize::MAX,
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(3)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("always_fails");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should capture exhausted retries");

        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_failed());
        assert_eq!(host_result.execution_metadata().attempts(), 3);
        assert!(host_result.execution_metadata().retried());
        assert!(host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_does_not_retry_without_effective_retry_policy() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(FlakyTask {
            name: "no_retry",
            attempts: Arc::clone(&attempts),
            succeed_on_attempt: 2,
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("no_retry");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should record first failure without retry");

        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_failed());
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_does_not_retry_or_delay_when_max_attempts_is_one() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(FlakyTask {
            name: "single_attempt",
            attempts: Arc::clone(&attempts),
            succeed_on_attempt: 2,
        });
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(1)
                    .delay_ms(20)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("single_attempt");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should record first failure without retry");

        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_failed());
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_does_not_retry_or_delay_non_retryable_failures() {
        let task = TaskDefinition::new(FailingTask);
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(3)
                    .delay_ms(20)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("failing");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should record non-retryable failure without retry");

        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_failed());
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_does_not_retry_or_delay_skipped_results() {
        let task = TaskDefinition::new(SkippingTask);
        let runner_config = RunnerConfig::builder()
            .task_retry(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(3)
                    .delay_ms(20)
                    .build(),
            )
            .build();
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("skipping");

        run_async(task.start_with_connection_resolver_and_runner_config(
            "router1",
            &host,
            &mut results,
            None,
            &runner_config,
            0,
        ))
        .expect("start should record skipped result without retry");

        let host_result = results
            .host_result("router1")
            .expect("host result should exist");
        assert!(host_result.is_skipped());
        assert_eq!(host_result.execution_metadata().attempts(), 1);
        assert!(!host_result.execution_metadata().retried());
        assert!(!host_result.execution_metadata().retry_exhausted());
    }

    #[test]
    fn start_logs_per_host_finish_for_passed_results() {
        let _guard = log_lock().lock().expect("log lock should not be poisoned");
        let logger = test_logger();
        logger.clear();

        let counter = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(TestTask {
            name: "root",
            subs: Vec::new(),
            counter,
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");

        run_async(task.start("router1", &host, &mut results, 0)).expect("start should succeed");

        let entries = logger.entries();
        assert!(entries.iter().any(|entry| {
            entry.contains(
                "DEBUG starting task 'root' for host 'router1' parent_task='none' depth=0",
            )
        }));
        assert!(entries.iter().any(|entry| {
            entry.contains(
                "INFO finished task 'root' for host 'router1' with status=passed duration_ms=",
            ) && entry.contains(" duration=")
        }));
    }

    #[test]
    fn start_logs_per_host_failure_warning_and_finish() {
        let _guard = log_lock().lock().expect("log lock should not be poisoned");
        let logger = test_logger();
        logger.clear();

        let task = TaskDefinition::new(FailingTask);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("failing");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should record a failed result");

        let entries = logger.entries();
        assert!(entries.iter().any(|entry| {
            entry == "WARN task 'failing' failed for host 'router1': task failure test error"
        }));
        assert!(entries.iter().any(|entry| {
            entry.contains(
                "INFO finished task 'failing' for host 'router1' with status=failed duration_ms=",
            ) && entry.contains(" duration=")
        }));
    }

    #[test]
    fn start_logs_per_host_skip_event_and_finish() {
        let _guard = log_lock().lock().expect("log lock should not be poisoned");
        let logger = test_logger();
        logger.clear();

        let task = TaskDefinition::new(SkippingTask);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("skipping");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should record a skipped result");

        let entries = logger.entries();
        assert!(entries.iter().any(|entry| {
            entry == "INFO task 'skipping' skipped for host 'router1' reason='filtered' message=''"
        }));
        assert!(entries.iter().any(|entry| {
            entry.contains(
                "INFO finished task 'skipping' for host 'router1' with status=skipped duration_ms=",
            ) && entry.contains(" duration=")
        }));
    }

    #[test]
    fn task_failure_preserves_metadata_and_supports_downcast() {
        let failure = TaskFailure::new(TestTaskFailureError)
            .with_kind(TaskFailureKind::Connection)
            .with_retryable(true)
            .with_details(json!({"port": 22}))
            .with_warning("intermittent reachability")
            .with_message(TaskMessage::new(MessageLevel::Error, "ssh session failed"));

        assert_eq!(failure.message(), "task failure test error");
        assert_eq!(failure.error().to_string(), "task failure test error");
        assert!(matches!(failure.kind(), TaskFailureKind::Connection));
        assert!(failure.retryable());
        assert_eq!(failure.details(), Some(&json!({"port": 22})));
        assert_eq!(failure.warnings(), ["intermittent reachability"]);
        assert_eq!(failure.messages()[0].text(), "ssh session failed");
        assert!(
            failure
                .error_type()
                .ends_with("task::tests::TestTaskFailureError")
        );
        assert!(failure.downcast_ref::<TestTaskFailureError>().is_some());
    }

    #[test]
    fn task_failure_capture_supports_non_error_payloads() {
        let failure = TaskFailure::capture(ExternalFailurePayload { code: 42 })
            .with_kind(TaskFailureKind::Internal);

        assert_eq!(failure.message(), "external failure code 42");
        assert!(
            failure
                .error()
                .to_string()
                .contains("external failure code 42")
        );
        assert!(
            failure
                .error_type()
                .ends_with("task::tests::ExternalFailurePayload")
        );
        let payload = failure
            .downcast_ref::<ExternalFailurePayload>()
            .expect("captured payload should be downcastable");
        assert_eq!(payload.code, 42);
    }

    #[derive(Debug)]
    struct ExternalTaskError;

    impl fmt::Display for ExternalTaskError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "external task error")
        }
    }

    impl Error for ExternalTaskError {}

    struct ErroringTask;

    impl TaskInfo for ErroringTask {
        fn name(&self) -> &str {
            "erroring"
        }

        fn connection_plugin_name(&self) -> Option<&str> {
            Some("ssh")
        }

        fn options(&self) -> Option<&Value> {
            None
        }
    }

    #[async_trait]
    impl Task for ErroringTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            Err(TaskError::new(ExternalTaskError))
        }

        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
    }

    #[test]
    fn start_captures_task_errors_as_external_failures() {
        let task = TaskDefinition::new(ErroringTask);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("erroring");

        run_async(task.start("router1", &host, &mut results, 0))
            .expect("start should capture task error as host failure");

        let failure = results
            .host_result("router1")
            .and_then(HostTaskResult::failure)
            .expect("task error should be recorded as failure");
        assert_eq!(failure.message(), "external task error");
        assert!(matches!(failure.kind(), TaskFailureKind::External));
        assert!(
            failure
                .error_type()
                .ends_with("task::tests::ExternalTaskError")
        );
    }

    #[test]
    fn task_success_builders_expose_extended_metadata() {
        let success = TaskSuccess::new()
            .with_result(json!({"ok": true}))
            .with_changed(true)
            .with_diff("updated config")
            .with_summary("task completed")
            .with_warning("minor drift")
            .with_message(
                TaskMessage::new(MessageLevel::Info, "commit complete").with_code("commit_ok"),
            )
            .with_metadata(json!({"version": 1}));

        assert_eq!(success.result(), Some(&json!({"ok": true})));
        assert!(success.changed());
        assert_eq!(success.diff(), Some("updated config"));
        assert_eq!(success.summary(), Some("task completed"));
        assert_eq!(success.warnings(), ["minor drift"]);
        assert_eq!(success.messages()[0].text(), "commit complete");
        assert_eq!(success.messages()[0].code(), Some("commit_ok"));
        assert!(matches!(success.messages()[0].level(), MessageLevel::Info));
        assert_eq!(success.metadata(), Some(&json!({"version": 1})));
    }

    #[test]
    fn passed_with_warnings_is_successful_and_serializes_distinct_outcome() {
        let result = HostTaskResult::passed_with_warnings(
            TaskSuccess::new()
                .with_changed(false)
                .with_summary("state appears converged")
                .with_warning("previous attempt may have skipped finalization"),
        );

        assert!(result.is_passed());
        assert!(!result.is_failed());
        assert_eq!(result.status(), "passed_with_warnings");
        assert!(matches!(
            result.outcome(),
            HostTaskOutcome::PassedWithWarnings(_)
        ));
        assert_eq!(
            result
                .success()
                .expect("warning success payload should be accessible")
                .warnings(),
            ["previous attempt may have skipped finalization"]
        );

        let mut results = TaskResults::new("warning-success");
        results.insert_host_result("router1", result);

        assert_eq!(results.passed_hosts(), vec![&NatString::from("router1")]);
        assert_eq!(results.host_summary().passed(), 1);

        let json = results
            .to_json_string()
            .expect("human json should serialize passed-with-warnings");
        assert!(json.contains("\"passed_with_warnings\""));
        assert!(json.contains("previous attempt may have skipped finalization"));
    }

    #[test]
    fn task_skip_and_host_task_result_expose_skip_metadata() {
        let skipped = HostTaskResult {
            outcome: HostTaskOutcome::Skipped(
                TaskSkip::new()
                    .with_reason("filtered")
                    .with_message("host excluded by selector"),
            ),
            execution_metadata: HostExecutionMetadata::new(),
        };

        assert!(skipped.is_skipped());
        assert_eq!(
            skipped.skipped_detail().and_then(TaskSkip::reason),
            Some("filtered")
        );
        assert_eq!(
            skipped.skipped_detail().and_then(TaskSkip::message),
            Some("host excluded by selector")
        );

        let skipped_with_reason = HostTaskResult::skipped_with_reason("parent_failed");
        assert_eq!(
            skipped_with_reason
                .skipped_detail()
                .and_then(TaskSkip::reason),
            Some("parent_failed")
        );
    }

    #[test]
    fn task_message_builders_expose_message_metadata() {
        let timestamp = SystemTime::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(1))
            .expect("valid timestamp");
        let message = TaskMessage::new(MessageLevel::Warning, "latency threshold exceeded")
            .with_code("latency_warn")
            .with_timestamp(timestamp);

        assert!(matches!(message.level(), MessageLevel::Warning));
        assert_eq!(message.text(), "latency threshold exceeded");
        assert_eq!(message.code(), Some("latency_warn"));
        assert_eq!(message.timestamp(), Some(timestamp));
    }

    #[test]
    fn task_results_builders_expose_summary_and_timing_metadata() {
        let started_at = SystemTime::UNIX_EPOCH;
        let finished_at = SystemTime::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(3))
            .expect("valid timestamp");
        let results = TaskResults::new("deploy")
            .with_summary("deploy finished")
            .with_started_at(started_at)
            .with_finished_at(finished_at)
            .with_duration_ms(3000);

        assert_eq!(results.task_name(), "deploy");
        assert_eq!(results.summary(), Some("deploy finished"));
        assert_eq!(results.started_at(), Some(started_at));
        assert_eq!(results.finished_at(), Some(finished_at));
        assert_eq!(results.duration_ns(), Some(3_000_000_000));
        assert_eq!(results.duration_ms(), Some(3000));
        assert_eq!(
            results.started_at_display(),
            Some("1970-01-01T00:00:00Z".to_string())
        );
        assert_eq!(
            results.finished_at_display(),
            Some("1970-01-01T00:00:03Z".to_string())
        );
        assert_eq!(results.duration_display(), Some("3s".to_string()));

        let json = results
            .to_json_string()
            .expect("human json should serialize");
        assert!(json.contains("\"started_at\":\"1970-01-01T00:00:00Z\""));
        assert!(json.contains("\"finished_at\":\"1970-01-01T00:00:03Z\""));
        assert!(json.contains("\"duration\":\"3s\""));
        assert!(!json.contains("\"duration_ns\":"));
        assert!(!json.contains("\"duration_ms\":"));

        let raw_json = results
            .to_raw_json_string()
            .expect("raw json should serialize");
        assert!(!raw_json.contains("\"duration\":\"3s\""));
        assert!(raw_json.contains("\"duration_ns\":3000000000"));
    }

    #[test]
    fn task_results_human_json_serializes_recursive_sub_tasks() {
        let child = TaskResults::new("child").with_duration_ms(250);
        let mut root = TaskResults::new("root").with_duration_ms(2000);
        root.insert_sub_task("child", child);

        let json = root
            .to_json_string()
            .expect("human json should serialize recursively");

        assert!(json.contains("\"task_name\":\"root\""));
        assert!(json.contains("\"sub_tasks\":{\"child\":{\"task_name\":\"child\""));
        assert!(json.contains("\"duration\":\"2s\""));
        assert!(json.contains("\"duration\":\"250ms\""));
    }

    #[test]
    fn sub_task_results_human_json_includes_aggregate_timing() {
        let counter = Arc::new(AtomicUsize::new(0));
        let root = chain(2, counter.clone());
        let task = TaskDefinition::new(TestTask {
            name: "root",
            subs: vec![root],
            counter,
        });
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");

        run_async(task.start("router1", &host, &mut results, 3)).expect("start should succeed");

        let json = results
            .to_json_string()
            .expect("human json should serialize sub-task timing");

        assert!(json.contains("\"sub_tasks\":{\"node\":{"));
        assert!(json.contains("\"started_at\":\""));
        assert!(json.contains("\"finished_at\":\""));
        assert!(json.contains("\"duration\":\""));
    }

    #[test]
    fn processors_are_selected_per_task_not_inherited_by_sub_tasks() {
        let task_counter = Arc::new(AtomicUsize::new(0));
        let processor_calls = Arc::new(AtomicUsize::new(0));
        let child = Arc::new(ProcessorTask {
            name: "child",
            processors: vec!["selected".to_string()],
        });
        let root = TestTask {
            name: "root",
            subs: vec![child],
            counter: task_counter,
        };
        let processor = Arc::new(CountingProcessor {
            calls: Arc::clone(&processor_calls),
        });
        let resolver = Arc::new(TestProcessorResolver { processor });
        let task = TaskDefinition::new(root).with_processor_resolver(resolver);
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("root");

        run_async(task.start("router1", &host, &mut results, 3))
            .expect("task execution should succeed");

        assert_eq!(processor_calls.load(Ordering::SeqCst), 4);
        assert!(results.host_result("router1").is_some());
        assert!(results.sub_task("child").is_some());
    }

    #[test]
    fn task_results_human_json_formats_host_timing_uniformly() {
        let started_at = SystemTime::UNIX_EPOCH;
        let finished_at = SystemTime::UNIX_EPOCH
            .checked_add(std::time::Duration::from_millis(2))
            .expect("valid timestamp");
        let mut results = TaskResults::new("deploy");
        let mut passed = HostTaskResult::passed(TaskSuccess::new().with_summary("ok"));
        *passed.execution_metadata_mut() = passed
            .execution_metadata()
            .clone()
            .with_started_at(started_at)
            .with_finished_at(finished_at)
            .with_duration_ns(2_000_000);
        results.insert_host_result("router1", passed);
        let mut failed = HostTaskResult::failed(TaskFailure::new(TestTaskFailureError));
        *failed.execution_metadata_mut() = failed
            .execution_metadata()
            .clone()
            .with_started_at(started_at)
            .with_finished_at(finished_at)
            .with_duration_ns(250_000);
        results.insert_host_result("router2", failed);
        results.insert_host_result("router3", HostTaskResult::skipped_with_reason("filtered"));

        let json = results
            .to_json_string()
            .expect("human json should serialize host timing");

        assert!(json.contains("\"router1\":{\"outcome\":{\"passed\":{"));
        assert!(json.contains("\"summary\":\"ok\""));
        assert!(json.contains("\"execution_metadata\":{\"started_at\":\"1970-01-01T00:00:00Z\",\"finished_at\":\"1970-01-01T00:00:00Z\",\"duration\":\"2ms\",\"attempts\":1,\"retried\":false,\"retry_exhausted\":false,\"dry_run\":false,\"session_verification\":null}"));
        assert!(json.contains("\"router2\":{\"outcome\":{\"failed\":"));
        assert!(json.contains("\"execution_metadata\":{\"started_at\":\"1970-01-01T00:00:00Z\",\"finished_at\":\"1970-01-01T00:00:00Z\",\"duration\":\"250us\",\"attempts\":1,\"retried\":false,\"retry_exhausted\":false,\"dry_run\":false,\"session_verification\":null}"));
        assert!(json.contains("\"router3\":{\"outcome\":{\"skipped\":{\"reason\":\"filtered\""));
        assert!(json.contains("\"router3\":{\"outcome\":{\"skipped\":{\"reason\":\"filtered\",\"message\":null}},\"execution_metadata\":{\"started_at\":null,\"finished_at\":null,\"duration\":null,\"attempts\":1,\"retried\":false,\"retry_exhausted\":false,\"dry_run\":false,\"session_verification\":null}}"));
        assert!(!json.contains("\"passed\":{\"result\":null,\"changed\":false,\"diff\":null,\"summary\":\"ok\",\"warnings\":[],\"messages\":[],\"metadata\":null,\"started_at\""));
        assert!(!json.contains("\"failed\":{\"kind\":\"Internal\",\"error_type\":\"genja_core::task::tests::TestTaskFailureError\",\"message\":\"task failure test error\",\"retryable\":false,\"details\":null,\"warnings\":[],\"messages\":[],\"started_at\""));
        assert!(!json.contains("\"duration_ns\""));
        assert!(!json.contains("\"duration_ms\""));
    }

    #[test]
    fn host_execution_metadata_tracks_dry_run_state() {
        let metadata = HostExecutionMetadata::new();
        assert!(!metadata.dry_run());

        let metadata = metadata.with_dry_run(true);
        assert!(metadata.dry_run());

        let mut results = TaskResults::new("plan");
        let mut passed = HostTaskResult::passed(TaskSuccess::new().with_changed(true));
        *passed.execution_metadata_mut() = passed.execution_metadata().clone().with_dry_run(true);
        results.insert_host_result("router1", passed);

        let raw_json = results
            .to_raw_json_string()
            .expect("raw json should serialize dry-run metadata");
        assert!(raw_json.contains("\"dry_run\":true"));

        let human_json = results
            .to_json_string()
            .expect("human json should serialize dry-run metadata");
        assert!(human_json.contains("\"dry_run\":true"));
    }

    #[test]
    fn host_execution_metadata_tracks_session_verification() {
        let metadata = HostExecutionMetadata::new();
        assert_eq!(metadata.session_verification(), None);

        let session_verification = SessionVerificationMetadata::new(true, 2, true);
        let metadata = metadata.with_session_verification(session_verification);
        assert_eq!(metadata.session_verification(), Some(session_verification));
        assert!(session_verification.requested());
        assert_eq!(session_verification.attempts(), 2);
        assert!(session_verification.new_session_established());

        let mut results = TaskResults::new("verify-session");
        let mut passed = HostTaskResult::passed(TaskSuccess::new().with_changed(true));
        *passed.execution_metadata_mut() = passed
            .execution_metadata()
            .clone()
            .with_session_verification(session_verification);
        results.insert_host_result("router1", passed);

        let raw_json = results
            .to_raw_json_string()
            .expect("raw json should serialize session verification metadata");
        assert!(raw_json.contains("\"session_verification\":{\"requested\":true,\"attempts\":2,\"new_session_established\":true}"));

        let human_json = results
            .to_json_string()
            .expect("human json should serialize session verification metadata");
        assert!(human_json.contains("\"session_verification\":{\"requested\":true,\"attempts\":2,\"new_session_established\":true}"));
    }

    #[test]
    fn task_results_duration_display_preserves_sub_millisecond_precision() {
        let micros = TaskResults::new("micros").with_duration_ns(250_000);
        let nanos = TaskResults::new("nanos").with_duration_ns(250);
        let millis = TaskResults::new("millis").with_duration_ns(2_500_000);
        let seconds = TaskResults::new("seconds").with_duration_ns(1_500_587_737);

        assert_eq!(micros.duration_ns(), Some(250_000));
        assert_eq!(micros.duration_ms(), Some(0));
        assert_eq!(micros.duration_display(), Some("250us".to_string()));

        assert_eq!(nanos.duration_ns(), Some(250));
        assert_eq!(nanos.duration_ms(), Some(0));
        assert_eq!(nanos.duration_display(), Some("250ns".to_string()));

        assert_eq!(millis.duration_display(), Some("2.5ms".to_string()));
        assert_eq!(seconds.duration_display(), Some("1.5s".to_string()));
    }

    #[test]
    fn task_runtime_context_helpers_expose_execution_and_connection() {
        let execution = TaskExecutionContext::new(2, 5);
        let key = ConnectionKey::new("router1", "ssh");
        let connection = Arc::new(tokio::sync::Mutex::new(TestConnection {
            key: key.clone(),
            alive: true,
        }));
        let context = TaskRuntimeContext::new(execution.clone(), Some(connection));

        assert_eq!(context.execution(), &execution);
        assert_eq!(context.current_depth(), 2);
        assert_eq!(context.max_depth(), 5);
        assert_eq!(context.current_attempt(), 1);
        assert!(!context.dry_run());
        assert!(context.has_connection());
        assert!(context.connection().is_some());

        let is_alive = context
            .with_connection(|connection| Ok(connection.is_alive()))
            .expect("connection helper should not fail");
        assert_eq!(is_alive, Some(true));
    }

    #[test]
    fn task_runtime_context_exposes_dry_run_state() {
        let context =
            TaskRuntimeContext::new(TaskExecutionContext::new(0, 1), None).with_dry_run(true);
        assert!(context.dry_run());

        run_async(async {
            let blocking_context = BlockingTaskRuntimeContext::new(
                TaskExecutionContext::new(0, 1),
                None,
                Handle::current(),
            )
            .with_dry_run(true);
            assert!(blocking_context.dry_run());
        });
    }

    #[test]
    fn task_info_defaults_to_no_dry_run_support() {
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };

        assert!(!task.supports_dry_run());
    }

    #[test]
    fn idempotency_mode_defaults_to_disabled() {
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };

        assert_eq!(task.idempotency_mode(), IdempotencyMode::Disabled);
    }

    #[test]
    fn session_verification_config_defaults_to_single_immediate_max_attempt() {
        let config = SessionVerificationConfig::default();

        assert_eq!(config.max_attempts(), 1);
        assert_eq!(config.delay_ms(), 0);
    }

    #[test]
    fn task_info_defaults_to_no_session_verification_config() {
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };

        assert!(task.session_verification_config().is_none());
    }

    #[test]
    fn task_connection_resolver_rejects_replacement_by_default() {
        let resolver = UnsupportedConnectionReplacementResolver;
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };

        let err = run_async(resolver.replace_task_connection(&task, "router1"))
            .expect_err("default replacement hook should be unsupported");

        assert!(matches!(err, crate::GenjaError::NotImplemented(_)));
        assert!(
            err.to_string()
                .contains("task connection replacement is not supported")
        );
    }

    #[test]
    fn session_verification_replaces_connection_after_changed_passed_result() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(1, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("session verification should succeed");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 1);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_passed());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            Some(SessionVerificationMetadata::new(true, 1, true))
        );
    }

    #[test]
    fn session_verification_does_not_replace_after_unchanged_result() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(false)),
            config: SessionVerificationConfig::new(1, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("unchanged result should succeed without replacement");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 0);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_passed());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            None
        );
    }

    #[test]
    fn session_verification_does_not_replace_after_failed_result() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::failed(
                TaskFailure::new(crate::GenjaError::Message("apply failed".to_string()))
                    .with_kind(TaskFailureKind::Command),
            ),
            config: SessionVerificationConfig::new(1, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("failed result should be preserved");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 0);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_failed());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            None
        );
    }

    #[test]
    fn session_verification_does_not_replace_during_dry_run() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(1, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: true,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver_and_options(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            TaskRunOptions::new(0).with_dry_run(true),
        ))
        .expect("dry-run should not replace the connection");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 0);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_passed());
        assert!(host_result.execution_metadata().dry_run());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            None
        );
    }

    #[test]
    fn session_verification_succeeds_after_configured_retry_without_rerunning_task() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(2, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: 1,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("session verification should retry replacement");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 2);
        let host_result = results.host_result("router1").expect("host result");
        assert!(host_result.is_passed());
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            Some(SessionVerificationMetadata::new(true, 2, true))
        );
    }

    #[test]
    fn session_verification_exhaustion_returns_connection_failure_without_rerunning_task() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let replace_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(3, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::clone(&replace_calls),
            fail_until_attempt: usize::MAX,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("session verification failure should be captured");

        assert_eq!(start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(replace_calls.load(Ordering::SeqCst), 3);
        let host_result = results.host_result("router1").expect("host result");
        let failure = host_result.failure().expect("host should fail");
        assert!(matches!(failure.kind(), TaskFailureKind::Connection));
        assert!(!failure.retryable());
        assert!(failure.message().contains("may already have applied"));
        assert!(
            failure
                .message()
                .contains("automatic rollback is unavailable")
        );
        assert_eq!(
            failure.details(),
            Some(&json!({
                "change_may_have_been_applied": true,
                "session_verification_attempts": 3,
                "new_session_established": false,
                "rollback_available": false,
            }))
        );
        assert_eq!(
            host_result.execution_metadata().session_verification(),
            Some(SessionVerificationMetadata::new(true, 3, false))
        );
    }

    #[test]
    fn session_verification_rejects_zero_max_attempts_before_task_execution() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(0, 0),
            connection_plugin_name: Some("ssh"),
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::new(AtomicUsize::new(0)),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("invalid session verification metadata should be captured");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        let failure = results
            .host_result("router1")
            .and_then(HostTaskResult::failure)
            .expect("host should fail validation");
        assert!(matches!(failure.kind(), TaskFailureKind::Validation));
        assert_eq!(
            failure.message(),
            "session verification max_attempts must be greater than 0"
        );
    }

    #[test]
    fn session_verification_rejects_missing_connection_before_task_execution() {
        let start_calls = Arc::new(AtomicUsize::new(0));
        let task = TaskDefinition::new(SessionVerificationRuntimeTask {
            start_calls: Arc::clone(&start_calls),
            result: HostTaskResult::passed(TaskSuccess::new().with_changed(true)),
            config: SessionVerificationConfig::new(1, 0),
            connection_plugin_name: None,
            supports_dry_run: false,
        });
        let resolver = RecordingSessionVerificationResolver {
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            replace_calls: Arc::new(AtomicUsize::new(0)),
            fail_until_attempt: 0,
        };
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new("session-verification-runtime");

        run_async(task.start_with_connection_resolver(
            "router1",
            &host,
            &mut results,
            Some(&resolver),
            0,
        ))
        .expect("invalid session verification metadata should be captured");

        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        let failure = results
            .host_result("router1")
            .and_then(HostTaskResult::failure)
            .expect("host should fail validation");
        assert!(matches!(failure.kind(), TaskFailureKind::Validation));
        assert_eq!(
            failure.message(),
            "session verification requires a connection plugin"
        );
    }

    #[test]
    fn task_definition_delegates_dry_run_support() {
        let task = TaskDefinition::new(DryRunInfoTask);

        assert!(task.supports_dry_run());
    }

    #[test]
    fn task_definition_retry_override_wins_over_authored_metadata() {
        let task = TaskDefinition::new(RetryConfiguredFlakyTask {
            inner: FlakyTask {
                name: "retry-override",
                attempts: Arc::new(AtomicUsize::new(0)),
                succeed_on_attempt: 1,
            },
            retry_config: TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(3)
                .delay_ms(100)
                .policy(TaskRetryPolicyKind::Exponential)
                .build(),
        })
        .with_retry_config_override(
            TaskRetryConfig::builder()
                .allow(false)
                .max_attempts(2)
                .delay_ms(250)
                .policy(TaskRetryPolicyKind::Fixed)
                .build(),
        );

        let retry_config = task
            .retry_config()
            .expect("retry override should be present");
        assert_eq!(retry_config.allow(), Some(false));
        assert_eq!(retry_config.max_attempts(), Some(2));
        assert_eq!(retry_config.delay_ms(), Some(250));
        assert_eq!(retry_config.policy(), Some(TaskRetryPolicyKind::Fixed));
    }

    #[test]
    fn root_retry_override_controls_runtime_settings_and_algorithm() {
        for (policy, expected_attempts) in [
            (TaskRetryPolicyKind::Fixed, 2),
            (TaskRetryPolicyKind::NoRetry, 1),
        ] {
            let attempts = Arc::new(AtomicUsize::new(0));
            let task = TaskDefinition::new(RetryConfiguredFlakyTask {
                inner: FlakyTask {
                    name: "override-runtime",
                    attempts: Arc::clone(&attempts),
                    succeed_on_attempt: 2,
                },
                retry_config: TaskRetryConfig::builder()
                    .allow(false)
                    .policy(TaskRetryPolicyKind::Exponential)
                    .build(),
            })
            .with_retry_config_override(
                TaskRetryConfig::builder()
                    .allow(true)
                    .max_attempts(2)
                    .policy(policy)
                    .build(),
            );
            let host = Host::builder().hostname("router1").build();
            let mut results = TaskResults::new("override-runtime");

            run_async(task.start("router1", &host, &mut results, 0))
                .expect("root retry override should be applied");
            assert_eq!(attempts.load(Ordering::SeqCst), expected_attempts);
            assert_eq!(
                results
                    .host_result("router1")
                    .unwrap()
                    .execution_metadata()
                    .attempts(),
                expected_attempts
            );
        }
    }

    #[test]
    fn task_definition_session_verification_override_wins_over_authored_metadata() {
        let task = TaskDefinition::new(SessionVerificationInfoTask {
            config: SessionVerificationConfig::new(3, 5_000),
        })
        .with_session_verification_config_override(SessionVerificationConfig::new(2, 1_000));

        let config = task
            .session_verification_config()
            .expect("session verification override should be present");
        assert_eq!(config.max_attempts(), 2);
        assert_eq!(config.delay_ms(), 1_000);
    }

    #[test]
    fn task_definition_debug_includes_metadata_only() {
        let task = TaskDefinition::new(ProcessorTask {
            name: "processor-root",
            processors: vec!["audit".to_string()],
        });

        let debug = format!("{task:?}");

        assert!(debug.contains("TaskDefinition"));
        assert!(debug.contains("processor-root"));
        assert!(debug.contains("Async"));
        assert!(debug.contains("audit"));
        assert!(debug.contains("has_processor_resolver: false"));
    }

    #[test]
    fn task_definition_delegates_idempotency_mode() {
        let task = TaskDefinition::new(IdempotencyInfoTask);

        assert_eq!(task.idempotency_mode(), IdempotencyMode::CheckAndVerify);
    }

    #[test]
    fn task_definition_delegates_session_verification_config() {
        let config = SessionVerificationConfig::new(3, 5_000);
        let task = TaskDefinition::new(SessionVerificationInfoTask { config });

        assert_eq!(task.session_verification_config(), Some(&config));
    }

    #[test]
    fn idempotency_check_serializes_convergence_states() {
        let converged = IdempotencyCheck::converged("already configured")
            .with_details(json!({"current": "ntp server 192.0.2.10"}));
        let converged_json =
            serde_json::to_value(&converged).expect("converged check should serialize");
        assert_eq!(
            converged_json,
            json!({
                "Converged": {
                    "summary": "already configured",
                    "details": {
                        "current": "ntp server 192.0.2.10"
                    }
                }
            })
        );

        let change_required = IdempotencyCheck::change_required("+ntp server 192.0.2.10")
            .with_details(json!({"desired": "ntp server 192.0.2.10"}));
        let change_required_json =
            serde_json::to_value(&change_required).expect("change check should serialize");
        assert_eq!(
            change_required_json,
            json!({
                "ChangeRequired": {
                    "diff": "+ntp server 192.0.2.10",
                    "details": {
                        "desired": "ntp server 192.0.2.10"
                    }
                }
            })
        );
    }

    #[test]
    fn task_default_dry_run_methods_report_not_implemented() {
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };
        let host = Host::builder().hostname("router1").build();

        run_async(async {
            let async_context =
                TaskRuntimeContext::new(TaskExecutionContext::new(0, 1), None).with_dry_run(true);
            let error = task
                .dry_run_async(&host, &async_context)
                .await
                .expect_err("default async dry-run should fail");
            assert!(
                error
                    .to_string()
                    .contains("dry_run_async() not implemented")
            );

            let blocking_context = BlockingTaskRuntimeContext::new(
                TaskExecutionContext::new(0, 1),
                None,
                Handle::current(),
            )
            .with_dry_run(true);
            let error = task
                .dry_run(&host, &blocking_context)
                .expect_err("default blocking dry-run should fail");
            assert!(error.to_string().contains("dry_run() not implemented"));
        });
    }

    #[test]
    fn task_default_idempotency_check_methods_report_not_implemented() {
        let task = TestTask {
            name: "default",
            subs: Vec::new(),
            counter: Arc::new(AtomicUsize::new(0)),
        };
        let host = Host::builder().hostname("router1").build();

        run_async(async {
            let async_context = TaskRuntimeContext::new(TaskExecutionContext::new(0, 1), None);
            let error = task
                .check_async(&host, &async_context)
                .await
                .expect_err("default async check should fail");
            assert!(
                error
                    .to_string()
                    .contains("async check_async() not implemented")
            );

            let blocking_context = BlockingTaskRuntimeContext::new(
                TaskExecutionContext::new(0, 1),
                None,
                Handle::current(),
            );
            let error = task
                .check(&host, &blocking_context)
                .expect_err("default blocking check should fail");
            assert!(
                error
                    .to_string()
                    .contains("blocking check() not implemented")
            );
        });
    }

    #[test]
    fn task_runtime_context_with_connection_returns_none_without_connection() {
        let context = TaskRuntimeContext::new(TaskExecutionContext::new(0, 1), None);

        let result = context
            .with_connection(|connection| Ok(connection.is_alive()))
            .expect("missing connection should not fail");

        assert_eq!(result, None);
        assert!(!context.has_connection());
    }

    #[test]
    fn task_results_store_recursive_host_and_sub_task_results() {
        let mut root = TaskResults::new("deploy").with_summary("deploy completed");
        root.insert_host_result(
            "router1",
            HostTaskResult::passed(
                TaskSuccess::new()
                    .with_result(json!({"deployed": true}))
                    .with_changed(true)
                    .with_summary("config deployed")
                    .with_warning("candidate config had comments")
                    .with_message(TaskMessage::new(
                        MessageLevel::Info,
                        "candidate config committed",
                    ))
                    .with_metadata(json!({"version": "1.2.3"})),
            ),
        );
        root.insert_host_result(
            "router2",
            HostTaskResult::failed(
                TaskFailure::new(TestTaskFailureError)
                    .with_kind(TaskFailureKind::Connection)
                    .with_retryable(true),
            ),
        );

        let mut validate = TaskResults::new("validate");
        validate.insert_host_result(
            "router1",
            HostTaskResult::passed(TaskSuccess::new().with_result(json!({"valid": true}))),
        );
        validate.insert_host_result(
            "router2",
            HostTaskResult {
                outcome: HostTaskOutcome::Skipped(
                    TaskSkip::new()
                        .with_reason("parent_failed")
                        .with_message("validation skipped because deploy failed"),
                ),
                execution_metadata: HostExecutionMetadata::new(),
            },
        );

        let mut collect_logs = TaskResults::new("collect_logs");
        collect_logs.insert_host_result(
            "router1",
            HostTaskResult::passed(TaskSuccess::new().with_diff("captured logs")),
        );
        collect_logs.insert_host_result(
            "router2",
            HostTaskResult::skipped_with_reason("parent_failed"),
        );

        validate.insert_sub_task("collect_logs", collect_logs);
        root.insert_sub_task("validate", validate);

        assert_eq!(root.task_name(), "deploy");
        assert_eq!(
            root.passed_hosts()
                .into_iter()
                .map(|host| host.as_str())
                .collect::<Vec<_>>(),
            vec!["router1"]
        );
        assert_eq!(
            root.failed_hosts()
                .into_iter()
                .map(|host| host.as_str())
                .collect::<Vec<_>>(),
            vec!["router2"]
        );

        let validate = root
            .sub_task("validate")
            .expect("validate sub task should exist");
        assert_eq!(validate.task_name(), "validate");
        assert_eq!(root.summary(), Some("deploy completed"));
        assert_eq!(
            root.host_result("router1")
                .and_then(HostTaskResult::success)
                .and_then(TaskSuccess::summary),
            Some("config deployed")
        );
        assert_eq!(
            root.host_result("router1")
                .and_then(HostTaskResult::success)
                .map(TaskSuccess::warnings)
                .map(|warnings| warnings.len()),
            Some(1)
        );
        assert!(
            validate
                .host_result("router2")
                .expect("router2 validate result should exist")
                .is_skipped()
        );
        assert_eq!(
            validate
                .host_result("router2")
                .and_then(HostTaskResult::skipped_detail)
                .and_then(TaskSkip::reason),
            Some("parent_failed")
        );

        let collect_logs = validate
            .sub_task("collect_logs")
            .expect("collect_logs sub task should exist");
        assert_eq!(collect_logs.task_name(), "collect_logs");
        assert_eq!(
            collect_logs
                .host_result("router1")
                .and_then(HostTaskResult::success)
                .and_then(TaskSuccess::diff),
            Some("captured logs")
        );
        assert_eq!(
            root.host_result("router2")
                .and_then(HostTaskResult::failure)
                .map(TaskFailure::retryable),
            Some(true)
        );

        let root_summary = root.task_summary();
        assert_eq!(root_summary.task_name(), "deploy");
        assert_eq!(root_summary.hosts().passed(), 1);
        assert_eq!(root_summary.hosts().failed(), 1);
        assert_eq!(root_summary.hosts().skipped(), 0);
        assert_eq!(root_summary.hosts().total(), 2);
        assert_eq!(root_summary.duration_ms(), None);

        let validate_summary = root_summary
            .sub_tasks()
            .get("validate")
            .expect("validate summary should exist");
        assert_eq!(validate_summary.task_name(), "validate");
        assert_eq!(validate_summary.hosts().passed(), 1);
        assert_eq!(validate_summary.hosts().failed(), 0);
        assert_eq!(validate_summary.hosts().skipped(), 1);
        assert_eq!(validate_summary.duration_ms(), None);

        let collect_logs_summary = validate_summary
            .sub_tasks()
            .get("collect_logs")
            .expect("collect_logs summary should exist");
        assert_eq!(collect_logs_summary.task_name(), "collect_logs");
        assert_eq!(collect_logs_summary.hosts().passed(), 1);
        assert_eq!(collect_logs_summary.hosts().failed(), 0);
        assert_eq!(collect_logs_summary.hosts().skipped(), 1);
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use crate::inventory::{BaseBuilderHost, ConnectionKey, ResolvedConnectionParams};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::runtime::Builder;

    struct TimedTask {
        name: &'static str,
        mode: TaskExecutionMode,
        start_delay: Duration,
        check_delay: Duration,
        idempotency: IdempotencyMode,
        result: HostTaskResult,
        starts: Arc<AtomicUsize>,
        checks: Arc<AtomicUsize>,
        retry: Option<TaskRetryConfig>,
        verification: Option<SessionVerificationConfig>,
        timeout: Option<Duration>,
        children: Vec<Arc<dyn Task>>,
    }

    impl TimedTask {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                mode: TaskExecutionMode::Async,
                start_delay: Duration::ZERO,
                check_delay: Duration::ZERO,
                idempotency: IdempotencyMode::Disabled,
                result: HostTaskResult::passed(TaskSuccess::new()),
                starts: Arc::new(AtomicUsize::new(0)),
                checks: Arc::new(AtomicUsize::new(0)),
                retry: None,
                verification: None,
                timeout: None,
                children: Vec::new(),
            }
        }
    }

    impl TaskInfo for TimedTask {
        fn name(&self) -> &str {
            self.name
        }
        fn connection_plugin_name(&self) -> Option<&str> {
            self.verification.as_ref().map(|_| "ssh")
        }
        fn retry_config(&self) -> Option<&TaskRetryConfig> {
            self.retry.as_ref()
        }
        fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
            self.verification.as_ref()
        }
        fn task_timeout(&self) -> Option<Duration> {
            self.timeout
        }
        fn idempotency_mode(&self) -> IdempotencyMode {
            self.idempotency
        }
    }

    #[async_trait]
    impl Task for TimedTask {
        async fn start_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            sleep(self.start_delay).await;
            Ok(self.result.clone())
        }
        fn start(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<HostTaskResult, TaskError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.start_delay);
            Ok(self.result.clone())
        }
        async fn check_async(
            &self,
            _host: &Host,
            _context: &TaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            sleep(self.check_delay).await;
            Ok(IdempotencyCheck::change_required("pending"))
        }
        fn check(
            &self,
            _host: &Host,
            _context: &BlockingTaskRuntimeContext,
        ) -> Result<IdempotencyCheck, TaskError> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.check_delay);
            Ok(IdempotencyCheck::change_required("pending"))
        }
        fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
            self.children.clone()
        }
        fn execution_mode(&self) -> TaskExecutionMode {
            self.mode
        }
    }

    #[derive(Debug)]
    struct TimedConnection {
        key: ConnectionKey,
        close_delay: Duration,
    }

    #[async_trait]
    impl Connection for TimedConnection {
        fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
            Box::new(Self {
                key: key.clone(),
                close_delay: self.close_delay,
            })
        }
        fn is_alive(&self) -> bool {
            true
        }
        async fn open(
            &mut self,
            _params: &ResolvedConnectionParams,
        ) -> Result<(), crate::inventory::ConnectionOpenError> {
            Ok(())
        }
        fn close(&mut self) -> Result<ConnectionKey, crate::inventory::ConnectionCloseError> {
            std::thread::sleep(self.close_delay);
            Ok(self.key.clone())
        }
    }

    struct TimedResolver {
        initial_delay: Duration,
        replacement_delay: Duration,
        close_delay: Duration,
        replacements: Arc<AtomicUsize>,
        unavailable_hosts: std::sync::Mutex<std::collections::HashSet<String>>,
    }

    struct UnexpectedResolver;

    struct RefusedCloseResolver;

    #[async_trait]
    impl TaskConnectionResolver for UnexpectedResolver {
        async fn resolve_task_connection(
            &self,
            _task: &dyn Task,
            _hostname: &str,
            _options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::inventory::ConnectionOpenError>
        {
            panic!("blocking task timeout must be rejected before connection setup")
        }
    }

    #[async_trait]
    impl TaskConnectionResolver for RefusedCloseResolver {
        async fn resolve_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
            _options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::inventory::ConnectionOpenError>
        {
            Ok(task.get_connection_key(hostname).map(|key| {
                Arc::new(Mutex::new(TimedConnection {
                    key,
                    close_delay: Duration::ZERO,
                })) as Arc<Mutex<dyn Connection>>
            }))
        }

        fn request_task_connection_close(
            &self,
            task: &dyn Task,
            hostname: &str,
            connection: Option<Arc<Mutex<dyn Connection>>>,
        ) -> Option<ConnectionCloseHandle> {
            connection?;
            let close = ConnectionCloseHandle::new(
                &task.get_connection_key(hostname)?,
                None,
                ConnectionCloseReason::TaskTimeout,
            );
            close.unconfirmed("resolver refused closure");
            Some(close)
        }
    }

    #[derive(Default)]
    struct FailedCleanupResolver {
        replacements: AtomicUsize,
    }

    #[async_trait]
    impl TaskConnectionResolver for FailedCleanupResolver {
        async fn resolve_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
            options: &ConnectionOpenOptions,
        ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::inventory::ConnectionOpenError>
        {
            RefusedCloseResolver
                .resolve_task_connection(task, hostname, options)
                .await
        }

        fn request_task_connection_close(
            &self,
            task: &dyn Task,
            hostname: &str,
            connection: Option<Arc<Mutex<dyn Connection>>>,
        ) -> Option<ConnectionCloseHandle> {
            connection?;
            let close = ConnectionCloseHandle::new(
                &task.get_connection_key(hostname)?,
                None,
                ConnectionCloseReason::TaskTimeout,
            );
            close.complete(Err("controlled backend close failure".into()));
            Some(close)
        }

        async fn replace_task_connection_lease(
            &self,
            task: &dyn Task,
            hostname: &str,
            previous: Option<&ConnectionHandle>,
        ) -> Result<Option<ConnectionLease>, crate::GenjaError> {
            self.replacements.fetch_add(1, Ordering::SeqCst);
            if let Some(previous) = previous {
                previous.revoke();
            }
            let close = ConnectionCloseHandle::new(
                &task.get_connection_key(hostname).unwrap(),
                None,
                ConnectionCloseReason::Replacement,
            );
            close.complete(Err("controlled backend close failure".into()));
            let mut error = crate::inventory::ConnectionOpenError::from("retirement failed");
            error.local_termination_confirmed = false;
            error.cleanup_error = close.snapshot().error.clone();
            error.cleanup_close = Some(Box::new(close.snapshot()));
            Err(crate::GenjaError::ConnectionSetup(Box::new(error)))
        }
    }

    #[async_trait]
    impl TaskConnectionResolver for TimedResolver {
        async fn resolve_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
            options: &crate::inventory::ConnectionOpenOptions,
        ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::inventory::ConnectionOpenError>
        {
            if let Some(deadline) = options.deadline {
                if tokio::time::timeout_at(deadline.into(), sleep(self.initial_delay))
                    .await
                    .is_err()
                {
                    let mut error = crate::inventory::ConnectionOpenError::from(
                        "task deadline expired during test connection setup",
                    );
                    error.task_deadline_expired = true;
                    return Err(error);
                }
            } else {
                sleep(self.initial_delay).await;
            }
            Ok(task.get_connection_key(hostname).map(|key| {
                Arc::new(Mutex::new(TimedConnection {
                    key,
                    close_delay: self.close_delay,
                })) as Arc<Mutex<dyn Connection>>
            }))
        }
        async fn replace_task_connection(
            &self,
            task: &dyn Task,
            hostname: &str,
        ) -> Result<Option<Arc<Mutex<dyn Connection>>>, crate::GenjaError> {
            self.replacements.fetch_add(1, Ordering::SeqCst);
            sleep(self.replacement_delay).await;
            Ok(task.get_connection_key(hostname).map(|key| {
                Arc::new(Mutex::new(TimedConnection {
                    key,
                    close_delay: self.close_delay,
                })) as Arc<Mutex<dyn Connection>>
            }))
        }

        fn host_unavailable_after_timeout(&self, hostname: &str) -> bool {
            self.unavailable_hosts.lock().unwrap().contains(hostname)
        }

        fn mark_host_unavailable_after_timeout(&self, hostname: &str) {
            self.unavailable_hosts
                .lock()
                .unwrap()
                .insert(hostname.to_owned());
        }

        fn clear_host_unavailable_after_timeout(&self, hostname: &str) {
            self.unavailable_hosts.lock().unwrap().remove(hostname);
        }
    }

    fn run_task(
        task: &TaskDefinition,
        resolver: Option<&dyn TaskConnectionResolver>,
        timeout: Option<Duration>,
    ) -> TaskResults {
        run_task_result(task, resolver, timeout).unwrap()
    }

    fn run_task_result(
        task: &TaskDefinition,
        resolver: Option<&dyn TaskConnectionResolver>,
        timeout: Option<Duration>,
    ) -> Result<TaskResults, crate::GenjaError> {
        let mut options = TaskRunOptions::new(1);
        if let Some(timeout) = timeout {
            options = options.with_task_timeout(timeout);
        }
        run_task_with_options(task, resolver, options)
    }

    fn run_task_with_options(
        task: &TaskDefinition,
        resolver: Option<&dyn TaskConnectionResolver>,
        options: TaskRunOptions,
    ) -> Result<TaskResults, crate::GenjaError> {
        let host = Host::builder().hostname("router1").build();
        let mut results = TaskResults::new(task.name());
        Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(task.start_with_connection_resolver_and_options(
                "router1",
                &host,
                &mut results,
                resolver,
                options,
            ))?;
        Ok(results)
    }

    fn assert_timeout(results: &TaskResults, phase: &str, attempts: usize) {
        let result = results.host_result("router1").expect("host result");
        let failure = result.failure().expect("timeout failure");
        assert!(matches!(failure.kind(), TaskFailureKind::Timeout));
        assert!(!failure.retryable());
        assert_eq!(
            failure
                .details()
                .and_then(|d| d.get("phase"))
                .and_then(Value::as_str),
            Some(phase)
        );
        assert_eq!(
            failure
                .details()
                .and_then(|d| d.get("attempt"))
                .and_then(Value::as_u64),
            Some(attempts as u64)
        );
        assert_eq!(result.execution_metadata().attempts(), attempts);
    }

    #[test]
    fn deadline_expires_during_connection_without_starting_attempt() {
        let task = TimedTask::new("connect");
        let starts = Arc::clone(&task.starts);
        let resolver = TimedResolver {
            initial_delay: Duration::from_millis(80),
            replacement_delay: Duration::ZERO,
            close_delay: Duration::ZERO,
            replacements: Arc::new(AtomicUsize::new(0)),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        };
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&resolver),
            Some(Duration::from_millis(20)),
        );
        assert_timeout(&results, "connection_setup", 0);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn deadline_expires_during_async_attempt_and_convergence_check() {
        let mut task = TimedTask::new("attempt");
        task.start_delay = Duration::from_millis(80);
        let results = run_task(
            &TaskDefinition::new(task),
            None,
            Some(Duration::from_millis(20)),
        );
        assert_timeout(&results, "task_attempt", 1);
        assert!(
            results
                .host_result("router1")
                .and_then(HostTaskResult::failure)
                .and_then(TaskFailure::details)
                .and_then(|details| details.get("change_may_have_been_applied"))
                .is_none()
        );

        let mut task = TimedTask::new("check");
        task.idempotency = IdempotencyMode::Check;
        task.check_delay = Duration::from_millis(80);
        let starts = Arc::clone(&task.starts);
        let results = run_task(
            &TaskDefinition::new(task),
            None,
            Some(Duration::from_millis(20)),
        );
        assert_timeout(&results, "convergence_check", 1);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn retry_wait_consumes_deadline_without_starting_another_attempt() {
        let mut task = TimedTask::new("retry");
        task.retry = Some(
            TaskRetryConfig::builder()
                .allow(true)
                .max_attempts(3)
                .delay_ms(80)
                .build(),
        );
        task.result = HostTaskResult::failed(
            TaskFailure::new(crate::GenjaError::Message("retry".into())).with_retryable(true),
        );
        let starts = Arc::clone(&task.starts);
        let results = run_task(
            &TaskDefinition::new(task),
            None,
            Some(Duration::from_millis(20)),
        );
        assert_timeout(&results, "retry_wait", 1);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn deadline_expires_during_fresh_session_verification() {
        let mut task = TimedTask::new("verify");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.result = HostTaskResult::passed(TaskSuccess::new().with_changed(true));
        let starts = Arc::clone(&task.starts);
        let replacements = Arc::new(AtomicUsize::new(0));
        let resolver = TimedResolver {
            initial_delay: Duration::ZERO,
            replacement_delay: Duration::from_millis(80),
            close_delay: Duration::ZERO,
            replacements: Arc::clone(&replacements),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        };
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&resolver),
            Some(Duration::from_millis(20)),
        );
        assert_timeout(&results, "fresh_session_verification", 1);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(replacements.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn blocking_task_rejects_invocation_timeout_before_start() {
        let mut task = TimedTask::new("blocking");
        task.mode = TaskExecutionMode::Blocking;
        let starts = Arc::clone(&task.starts);
        let error = run_task_result(
            &TaskDefinition::new(task),
            Some(&UnexpectedResolver),
            Some(Duration::from_millis(20)),
        )
        .expect_err("blocking task timeout must be rejected");
        assert!(error.to_string().contains("cannot use task_timeout"));
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn blocking_task_rejects_declared_timeout_before_check() {
        let mut task = TimedTask::new("blocking_check");
        task.mode = TaskExecutionMode::Blocking;
        task.idempotency = IdempotencyMode::Check;
        task.timeout = Some(Duration::from_millis(20));
        let starts = Arc::clone(&task.starts);
        let checks = Arc::clone(&task.checks);
        let error = run_task_result(&TaskDefinition::new(task), None, None)
            .expect_err("declared blocking task timeout must be rejected");
        assert!(error.to_string().contains("cannot use task_timeout"));
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        assert_eq!(checks.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn async_timeout_observes_connection_close_within_grace() {
        let mut task = TimedTask::new("close_on_timeout");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.start_delay = Duration::from_millis(80);
        let resolver = TimedResolver {
            initial_delay: Duration::ZERO,
            replacement_delay: Duration::ZERO,
            close_delay: Duration::from_millis(20),
            replacements: Arc::new(AtomicUsize::new(0)),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        };
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&resolver),
            Some(Duration::from_millis(10)),
        );
        let details = results
            .host_result("router1")
            .unwrap()
            .failure()
            .unwrap()
            .details()
            .unwrap();
        assert_eq!(details["cancellation_method"], "future_drop");
        assert_eq!(details["future_polling_stopped"], true);
        assert_eq!(details["local_termination_confirmed"], false);
        assert_eq!(details["connection_close_requested"], true);
        assert_eq!(details["connection_close_observed"], true);
        assert!(details["cleanup_elapsed_seconds"].as_f64().unwrap() < 5.0);
    }

    #[test]
    fn async_timeout_reports_close_refusal_without_claiming_closure() {
        let mut task = TimedTask::new("refused_close_on_timeout");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.start_delay = Duration::from_millis(80);
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&RefusedCloseResolver),
            Some(Duration::from_millis(10)),
        );
        let details = results
            .host_result("router1")
            .unwrap()
            .failure()
            .unwrap()
            .details()
            .unwrap();
        assert_eq!(details["connection_close_requested"], true);
        assert_eq!(details["connection_close_observed"], false);
        assert_eq!(details["external_state_known"], false);
        assert!(details["cleanup_elapsed_seconds"].as_f64().unwrap() < 5.0);
    }

    #[test]
    fn timeout_keeps_original_failure_and_distinguishes_returned_close_error() {
        let mut task = TimedTask::new("failed_close_on_timeout");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.start_delay = Duration::from_millis(80);
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&FailedCleanupResolver::default()),
            Some(Duration::from_millis(10)),
        );
        let failure = results.host_result("router1").unwrap().failure().unwrap();
        assert!(matches!(failure.kind(), TaskFailureKind::Timeout));
        let details = failure.details().unwrap();
        assert_eq!(details["connection_close_observed"], true);
        assert_eq!(details["connection_close_success"], false);
        assert_eq!(details["connection_close"]["state"], "failed");
        assert_eq!(
            details["connection_close"]["error"]["message"],
            "controlled backend close failure"
        );
    }

    #[test]
    fn fresh_verification_stops_after_failed_retirement_and_preserves_diagnostic() {
        let mut task = TimedTask::new("failed_retirement");
        task.verification = Some(SessionVerificationConfig::new(3, 0));
        task.result = HostTaskResult::passed(TaskSuccess::new().with_changed(true));
        let resolver = FailedCleanupResolver::default();
        let results = run_task(&TaskDefinition::new(task), Some(&resolver), None);
        let failure = results.host_result("router1").unwrap().failure().unwrap();
        let details = failure.details().unwrap();
        assert_eq!(resolver.replacements.load(Ordering::SeqCst), 1);
        assert_eq!(details["change_may_have_been_applied"], true);
        assert_eq!(
            details["connection_setup_error"]["message"],
            "retirement failed"
        );
        assert_eq!(details["connection_close"]["reason"], "replacement");
        assert_eq!(
            details["connection_close"]["error"]["message"],
            "controlled backend close failure"
        );
    }

    #[test]
    fn runner_cleanup_timeout_controls_observation_and_diagnostics() {
        let mut task = TimedTask::new("configured_cleanup");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.start_delay = Duration::from_millis(200);
        let resolver = TimedResolver {
            initial_delay: Duration::ZERO,
            replacement_delay: Duration::ZERO,
            close_delay: Duration::from_millis(200),
            replacements: Arc::new(AtomicUsize::new(0)),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        };
        let config = RunnerConfig::builder()
            .task_timeout(Duration::from_millis(10))
            .cleanup_timeout(Duration::from_millis(20))
            .build();
        let definition = TaskDefinition::new(task);
        let mut results = TaskResults::new("configured_cleanup");
        Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(definition.start_with_connection_resolver_and_runner_config(
                "router1",
                &Host::builder().build(),
                &mut results,
                Some(&resolver),
                &config,
                0,
            ))
            .unwrap();
        let details = results
            .host_result("router1")
            .unwrap()
            .failure()
            .unwrap()
            .details()
            .unwrap();
        assert_eq!(details["cleanup_grace_seconds"], 0.02);
        let cleanup_elapsed = details["cleanup_elapsed_seconds"]
            .as_f64()
            .expect("cleanup elapsed seconds must be reported as a number");
        assert!(cleanup_elapsed.is_finite());
        // Cleanup exhausted its budget; scheduling may make the observed wait longer.
        assert!(cleanup_elapsed >= config.cleanup_timeout().as_secs_f64());
        assert_eq!(details["connection_close_observed"], false);
        assert_eq!(details["external_state_known"], false);
        assert!(resolver.host_unavailable_after_timeout("router1"));
    }

    #[test]
    fn async_timeout_returns_after_cleanup_grace_without_claiming_close() {
        let mut task = TimedTask::new("slow_close_on_timeout");
        task.verification = Some(SessionVerificationConfig::new(1, 0));
        task.start_delay = Duration::from_millis(80);
        let resolver = TimedResolver {
            initial_delay: Duration::ZERO,
            replacement_delay: Duration::ZERO,
            close_delay: Duration::from_secs(6),
            replacements: Arc::new(AtomicUsize::new(0)),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        };
        let started = Instant::now();
        let results = run_task(
            &TaskDefinition::new(task),
            Some(&resolver),
            Some(Duration::from_millis(10)),
        );
        assert!(started.elapsed() < Duration::from_secs(6));
        let details = results
            .host_result("router1")
            .unwrap()
            .failure()
            .unwrap()
            .details()
            .unwrap();
        assert_eq!(details["connection_close_requested"], true);
        assert_eq!(details["connection_close_observed"], false);
        assert_eq!(details["local_termination_confirmed"], false);
        assert_eq!(details["cleanup_grace_seconds"], 5.0);
        let later = TimedTask::new("later");
        let starts = Arc::clone(&later.starts);
        let later_results = run_task(&TaskDefinition::new(later), Some(&resolver), None);
        assert!(
            later_results
                .host_result("router1")
                .and_then(HostTaskResult::skipped_detail)
                .is_some()
        );
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stalled_cleanup_does_not_delay_another_host() {
        let mut slow = TimedTask::new("slow_host");
        slow.verification = Some(SessionVerificationConfig::new(1, 0));
        slow.start_delay = Duration::from_millis(80);
        let mut fast = TimedTask::new("fast_host");
        fast.start_delay = Duration::from_millis(20);
        let slow = TaskDefinition::new(slow);
        let fast = TaskDefinition::new(fast);
        let resolver = Arc::new(TimedResolver {
            initial_delay: Duration::ZERO,
            replacement_delay: Duration::ZERO,
            close_delay: Duration::from_secs(6),
            replacements: Arc::new(AtomicUsize::new(0)),
            unavailable_hosts: std::sync::Mutex::new(std::collections::HashSet::new()),
        });
        let slow_host = Host::builder().hostname("router1").build();
        let fast_host = Host::builder().hostname("router2").build();
        let (slow_results, fast_results) = Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let started = Instant::now();
                let slow_resolver = Arc::clone(&resolver);
                let slow_job = tokio::spawn(async move {
                    let mut results = TaskResults::new(slow.name());
                    slow.start_with_connection_resolver_and_options(
                        "router1",
                        &slow_host,
                        &mut results,
                        Some(slow_resolver.as_ref()),
                        TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(10)),
                    )
                    .await
                    .unwrap();
                    results
                });
                let fast_resolver = Arc::clone(&resolver);
                let fast_job = tokio::spawn(async move {
                    let mut results = TaskResults::new(fast.name());
                    fast.start_with_connection_resolver_and_options(
                        "router2",
                        &fast_host,
                        &mut results,
                        Some(fast_resolver.as_ref()),
                        TaskRunOptions::new(0),
                    )
                    .await
                    .unwrap();
                    (results, started.elapsed())
                });
                let (fast_results, fast_elapsed) = fast_job.await.unwrap();
                assert!(fast_elapsed < Duration::from_secs(1));
                (slow_job.await.unwrap(), fast_results)
            });
        assert_timeout(&slow_results, "task_attempt", 1);
        assert!(fast_results.host_result("router2").unwrap().is_passed());
    }

    #[test]
    fn absent_deadline_preserves_successful_result() {
        let mut task = TimedTask::new("unbounded");
        task.start_delay = Duration::from_millis(30);
        let results = run_task(&TaskDefinition::new(task), None, None);
        let result = results.host_result("router1").expect("host result");
        assert!(result.is_passed());

        let serialized = serde_json::to_value(result).expect("host result should serialize");
        let baseline = serde_json::to_value(HostTaskResult::passed(TaskSuccess::new()))
            .expect("baseline host result should serialize");
        assert_eq!(serialized["outcome"], baseline["outcome"]);
        assert_eq!(
            serialized.as_object().unwrap().keys().collect::<Vec<_>>(),
            baseline.as_object().unwrap().keys().collect::<Vec<_>>()
        );
        assert_eq!(
            serialized["execution_metadata"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            baseline["execution_metadata"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>()
        );
        assert_eq!(serialized["execution_metadata"]["attempts"], 1);
    }

    #[test]
    fn authored_timeout_failure_without_deadline_skips_subtask_by_default() {
        let child = TimedTask::new("child");
        let child_starts = Arc::clone(&child.starts);
        let mut parent = TimedTask::new("parent");
        parent.result = HostTaskResult::failed(
            TaskFailure::new(crate::GenjaError::Message("authored timeout".into()))
                .with_kind(TaskFailureKind::Timeout),
        );
        parent.children.push(Arc::new(child));
        let results = run_task(&TaskDefinition::new(parent), None, None);

        assert!(
            results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_failed)
        );
        assert_eq!(child_starts.load(Ordering::SeqCst), 0);
        assert_eq!(
            results
                .sub_task("child")
                .and_then(|subtask| subtask.host_result("router1"))
                .and_then(HostTaskResult::skipped_detail)
                .and_then(TaskSkip::reason),
            Some("parent_not_successful")
        );
    }

    #[test]
    fn expired_parent_does_not_start_its_subtask() {
        let child = TimedTask::new("child");
        let child_starts = Arc::clone(&child.starts);
        let mut parent = TimedTask::new("parent");
        parent.start_delay = Duration::from_millis(80);
        parent.children.push(Arc::new(child));
        let results = run_task(
            &TaskDefinition::new(parent),
            None,
            Some(Duration::from_millis(20)),
        );

        assert_timeout(&results, "task_attempt", 1);
        assert_eq!(child_starts.load(Ordering::SeqCst), 0);
        assert!(results.sub_task("child").is_none());
    }

    #[test]
    fn expired_subtask_skips_later_siblings_on_the_same_host() {
        for mode in [
            SubtaskContinuation::OnParentSuccess,
            SubtaskContinuation::Always,
        ] {
            let mut slow = TimedTask::new("slow_child");
            slow.start_delay = Duration::from_millis(80);
            slow.timeout = Some(Duration::from_millis(20));
            let later = TimedTask::new("later_child");
            let later_starts = Arc::clone(&later.starts);
            let mut parent = TimedTask::new("parent");
            parent.children.push(Arc::new(slow));
            parent.children.push(Arc::new(later));
            let task = TaskDefinition::new(parent);
            let results = run_task_with_options(
                &task,
                None,
                TaskRunOptions::new(1).with_subtask_continuation(mode),
            )
            .expect("task tree should record the child deadline");

            assert!(
                results
                    .sub_task("slow_child")
                    .and_then(|subtask| subtask.host_result("router1"))
                    .is_some_and(is_deadline_timeout_result)
            );
            assert_eq!(
                results
                    .sub_task("later_child")
                    .and_then(|subtask| subtask.host_result("router1"))
                    .and_then(HostTaskResult::skipped_detail)
                    .and_then(TaskSkip::reason),
                Some("previous_subtask_deadline_expired")
            );
            assert_eq!(later_starts.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn each_host_and_root_task_gets_a_new_deadline() {
        let mut first = TimedTask::new("first");
        first.start_delay = Duration::from_millis(30);
        let first = TaskDefinition::new(first);
        let mut second = TimedTask::new("second");
        second.start_delay = Duration::from_millis(30);
        let second = TaskDefinition::new(second);
        let options = TaskRunOptions::new(0).with_task_timeout(Duration::from_millis(60));
        let host1 = Host::builder().hostname("router1").build();
        let host2 = Host::builder().hostname("router2").build();
        let mut first_results = TaskResults::new("first");
        let mut second_results = TaskResults::new("second");

        Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                first
                    .start_with_options("router1", &host1, &mut first_results, options)
                    .await?;
                first
                    .start_with_options("router2", &host2, &mut first_results, options)
                    .await?;
                second
                    .start_with_options("router1", &host1, &mut second_results, options)
                    .await
            })
            .unwrap();

        assert!(
            first_results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_passed)
        );
        assert!(
            first_results
                .host_result("router2")
                .is_some_and(HostTaskResult::is_passed)
        );
        assert!(
            second_results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_passed)
        );
    }

    #[test]
    fn subtask_uses_its_own_timeout_instead_of_parent_budget() {
        let mut child = TimedTask::new("child");
        child.start_delay = Duration::from_millis(90);
        child.timeout = Some(Duration::from_millis(150));
        let mut parent = TimedTask::new("parent");
        parent.start_delay = Duration::from_millis(30);
        parent.children.push(Arc::new(child));
        let results = run_task(
            &TaskDefinition::new(parent),
            None,
            Some(Duration::from_millis(60)),
        );

        assert!(
            results
                .host_result("router1")
                .is_some_and(HostTaskResult::is_passed)
        );
        assert!(
            results
                .sub_task("child")
                .and_then(|child| child.host_result("router1"))
                .is_some_and(HostTaskResult::is_passed)
        );
    }
}
