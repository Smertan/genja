use ::genja::Genja as RuntimeGenja;
use ::genja_core::inventory::{ConnectionHandle, ConnectionKey, ConnectionUsageGuard, Host, Hosts};
use ::genja_core::task::{
    HostTaskResult, IdempotencyCheck, IdempotencyMode, MessageLevel, ResultOutcome, ResultScope,
    RunResults, SessionVerificationConfig, SubtaskContinuation, Task, TaskConnectionResolver,
    TaskDefinition, TaskError, TaskExecutionMode, TaskFailure, TaskFailureKind, TaskInfo,
    TaskListFailureControl, TaskListRunOptions, TaskListTimeoutControl, TaskMessage, TaskResults,
    TaskResultsSummary, TaskRetryConfig, TaskRunOptions, TaskRuntimeContext, TaskSkip, TaskSuccess,
    Tasks, validate_explicit_task_id, validate_task_version,
};
use async_trait::async_trait;
use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyModule};
use pyo3_async_runtimes::tokio::future_into_py;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::plugin_manager::{
    resolve_python_cancellable_awaitable_async, resolve_python_maybe_awaitable_async,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PythonTaskExecutionMode {
    Blocking,
    Async,
}

// Generate a Python-facing enum wrapper for a Rust enum whose public Python
// representation is a stable lowercase string value.
//
// The generated wrapper exposes Python constants, `.value`, `str(...)`,
// `repr(...)`, Rust/Python conversions, and Python copy hooks. The copy hooks
// let immutable PyO3 enum values be reused safely when libraries such as
// Pydantic copy model defaults before validation or serialization.
//
// Example:
//
// py_string_enum! {
//     py: PyIdempotencyMode,
//     rust: IdempotencyMode,
//     python_name: "IdempotencyMode",
//     variants: {
//         Check => CHECK => "check",
//     }
// }
//
// That invocation generates a `PyIdempotencyMode::Check` Rust variant exposed
// to Python as the `IdempotencyMode.CHECK` class attribute.
//
// Python users can then rely on:
//
// IdempotencyMode.CHECK.value == "check"
// str(IdempotencyMode.CHECK) == "check"
// repr(IdempotencyMode.CHECK) == "IdempotencyMode.CHECK"
macro_rules! py_string_enum {
    (
        $(#[$doc:meta])*
        py: $py_enum:ident,
        rust: $rust_enum:ident,
        python_name: $python_name:literal,
        variants: {
            $(
                $variant:ident => $class_attr:ident => $value:literal
            ),+ $(,)?
        }
    ) => {
        /// Python-facing task metadata enum backed by a Rust enum.
        $(#[$doc])*
        #[pyclass(name = $python_name, eq, skip_from_py_object)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $py_enum {
            $($variant),+
        }

        impl $py_enum {
            fn value_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $value),+
                }
            }

            fn variant_name(&self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($class_attr)),+
                }
            }
        }

        #[pymethods]
        impl $py_enum {
            $(
                #[classattr]
                const $class_attr: Self = Self::$variant;
            )+

            /// Return the stable string value for this enum variant.
            #[getter]
            fn value(&self) -> &'static str {
                self.value_str()
            }

            /// Return the stable string value for `str(enum_value)`.
            ///
            /// This keeps Python display output aligned with `.value`, so task
            /// enum values behave like compact value objects in logs and error
            /// messages instead of using Python's default object formatting.
            fn __str__(&self) -> &'static str {
                self.value_str()
            }

            /// Return the qualified enum constant name for `repr(enum_value)`.
            ///
            /// The representation mirrors Python enum-style output without
            /// including the serialized value, for example
            /// `TaskFailureKind.CONNECTION`.
            fn __repr__(&self) -> String {
                format!("{}.{}", $python_name, self.variant_name())
            }

            /// Return the same enum value for Python shallow-copy operations.
            ///
            /// Generated task enum values are immutable constants, so copying
            /// them does not need to allocate a distinct object. Providing this
            /// hook also prevents Python's `copy` module from falling back to
            /// pickle-based reconstruction for PyO3 enum values.
            fn __copy__(&self) -> Self {
                *self
            }

            /// Return the same enum value for Python deep-copy operations.
            ///
            /// Pydantic may deep-copy field defaults while constructing models.
            /// Because these enum values are immutable, the copied value is
            /// identical to the original constant. Handling `__deepcopy__`
            /// directly keeps PyO3 enum defaults usable without requiring them
            /// to support Python pickle serialization.
            fn __deepcopy__(&self, _memo: &Bound<'_, PyAny>) -> Self {
                *self
            }
        }

        impl From<$rust_enum> for $py_enum {
            fn from(value: $rust_enum) -> Self {
                match value {
                    $($rust_enum::$variant => Self::$variant),+
                }
            }
        }

        impl From<$py_enum> for $rust_enum {
            fn from(value: $py_enum) -> Self {
                match value {
                    $($py_enum::$variant => Self::$variant),+
                }
            }
        }
    };
}

py_string_enum! {
    /// Recorded outcome category for host selection; passed includes warnings.
    py: PyResultOutcome,
    rust: ResultOutcome,
    python_name: "ResultOutcome",
    variants: {
        Failed => FAILED => "failed",
        Passed => PASSED => "passed",
        Skipped => SKIPPED => "skipped",
    }
}

py_string_enum! {
    /// Select from the root alone or any matching node in its full result tree.
    py: PyResultScope,
    rust: ResultScope,
    python_name: "ResultScope",
    variants: {
        RootOnly => ROOT_ONLY => "root_only",
        Recursive => RECURSIVE => "recursive",
    }
}

py_string_enum! {
    py: PyIdempotencyMode,
    rust: IdempotencyMode,
    python_name: "IdempotencyMode",
    variants: {
        Disabled => DISABLED => "disabled",
        Check => CHECK => "check",
        CheckAndVerify => CHECK_AND_VERIFY => "check_and_verify",
    }
}

py_string_enum! {
    py: PyTaskListFailureControl,
    rust: TaskListFailureControl,
    python_name: "TaskListFailureControl",
    variants: {
        SkipRemainingForHost => SKIP_REMAINING_FOR_HOST => "skip_remaining_for_host",
        Continue => CONTINUE => "continue",
    }
}

py_string_enum! {
    py: PyTaskListTimeoutControl,
    rust: TaskListTimeoutControl,
    python_name: "TaskListTimeoutControl",
    variants: {
        Continue => CONTINUE => "continue",
        SkipRemainingForHost => SKIP_REMAINING_FOR_HOST => "skip_remaining_for_host",
    }
}

py_string_enum! {
    py: PySubtaskContinuation,
    rust: SubtaskContinuation,
    python_name: "SubtaskContinuation",
    variants: {
        Always => ALWAYS => "always",
        OnParentSuccess => ON_PARENT_SUCCESS => "on_parent_success",
    }
}

py_string_enum! {
    py: PyTaskMessageLevel,
    rust: MessageLevel,
    python_name: "TaskMessageLevel",
    variants: {
        Info => INFO => "info",
        Warning => WARNING => "warning",
        Error => ERROR => "error",
        Debug => DEBUG => "debug",
    }
}

py_string_enum! {
    py: PyTaskFailureKind,
    rust: TaskFailureKind,
    python_name: "TaskFailureKind",
    variants: {
        Connection => CONNECTION => "connection",
        Authentication => AUTHENTICATION => "authentication",
        Validation => VALIDATION => "validation",
        Timeout => TIMEOUT => "timeout",
        Command => COMMAND => "command",
        Unsupported => UNSUPPORTED => "unsupported",
        Internal => INTERNAL => "internal",
        External => EXTERNAL => "external",
    }
}

/// Python wrapper for a structured task message backed by Rust `TaskMessage`.
#[pyclass(name = "TaskMessage", skip_from_py_object)]
#[derive(Clone)]
pub struct PyTaskMessage {
    inner: TaskMessage,
}

impl From<TaskMessage> for PyTaskMessage {
    fn from(inner: TaskMessage) -> Self {
        Self { inner }
    }
}

impl From<PyTaskMessage> for TaskMessage {
    fn from(value: PyTaskMessage) -> Self {
        value.inner
    }
}

#[pymethods]
impl PyTaskMessage {
    /// Create a structured task message.
    #[new]
    #[pyo3(signature = (level, text, code=None, timestamp=None))]
    fn new(
        level: PyRef<'_, PyTaskMessageLevel>,
        text: String,
        code: Option<String>,
        timestamp: Option<Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let mut message = TaskMessage::new((*level).into(), text);
        if let Some(code) = code {
            message = message.with_code(code);
        }
        if let Some(timestamp) = timestamp {
            message = message.with_timestamp(py_task_message_timestamp(&timestamp)?);
        }
        Ok(Self { inner: message })
    }

    /// Return the message severity level.
    #[getter]
    fn level(&self, py: Python<'_>) -> PyResult<Py<PyTaskMessageLevel>> {
        Py::new(py, PyTaskMessageLevel::from(self.inner.level().clone()))
    }

    /// Return the human-readable message text.
    #[getter]
    fn text(&self) -> &str {
        self.inner.text()
    }

    /// Return the optional machine-readable message code.
    #[getter]
    fn code(&self) -> Option<&str> {
        self.inner.code()
    }

    /// Return the optional message timestamp as a UTC Python datetime.
    #[getter]
    fn timestamp(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.inner.timestamp() {
            Some(timestamp) => system_time_to_py_datetime(py, timestamp),
            None => Ok(py.None()),
        }
    }

    /// Return the message as a JSON-compatible Python dictionary.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        json_value_to_py(py, &task_message_to_python_json(&self.inner))
    }

    /// Return the JSON-compatible dictionary value for item access.
    fn __getitem__(&self, py: Python<'_>, key: &str) -> PyResult<Py<PyAny>> {
        let value = task_message_to_python_json(&self.inner);
        match value.get(key) {
            Some(value) => json_value_to_py(py, value),
            None => Err(pyo3::exceptions::PyKeyError::new_err(key.to_string())),
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "TaskMessage(level={:?}, text={:?})",
            self.inner.level(),
            self.inner.text()
        )
    }
}

fn py_task_message_timestamp(timestamp: &Bound<'_, PyAny>) -> PyResult<SystemTime> {
    if timestamp.is_none() {
        return Err(PyTypeError::new_err(
            "TaskMessage(timestamp=...) expected datetime | str | None",
        ));
    }

    if let Ok(value) = timestamp.extract::<String>() {
        return humantime::parse_rfc3339(&value).map_err(|err| {
            PyValueError::new_err(format!("invalid task message timestamp '{value}': {err}"))
        });
    }

    if timestamp.hasattr("timestamp")? {
        let seconds = timestamp
            .call_method0("timestamp")?
            .extract::<f64>()
            .map_err(|_| {
                PyTypeError::new_err("TaskMessage(timestamp=...) timestamp() must return a number")
            })?;
        if !seconds.is_finite() {
            return Err(PyValueError::new_err(
                "TaskMessage(timestamp=...) timestamp() returned a non-finite value",
            ));
        }

        let duration = Duration::from_secs_f64(seconds.abs());
        return if seconds.is_sign_negative() {
            UNIX_EPOCH
                .checked_sub(duration)
                .ok_or_else(|| PyValueError::new_err("TaskMessage(timestamp=...) is out of range"))
        } else {
            UNIX_EPOCH
                .checked_add(duration)
                .ok_or_else(|| PyValueError::new_err("TaskMessage(timestamp=...) is out of range"))
        };
    }

    Err(PyTypeError::new_err(
        "TaskMessage(timestamp=...) expected datetime | str | None",
    ))
}

fn system_time_to_py_datetime(py: Python<'_>, timestamp: SystemTime) -> PyResult<Py<PyAny>> {
    let seconds = match timestamp.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs_f64(),
        Err(err) => -err.duration().as_secs_f64(),
    };
    let datetime = PyModule::import(py, "datetime")?;
    let timezone = datetime.getattr("timezone")?.getattr("utc")?;
    Ok(datetime
        .getattr("datetime")?
        .call_method1("fromtimestamp", (seconds, timezone))?
        .unbind())
}

fn task_message_to_python_json(message: &TaskMessage) -> Value {
    let timestamp = message
        .timestamp()
        .map(|timestamp| Value::String(humantime::format_rfc3339(timestamp).to_string()))
        .unwrap_or(Value::Null);

    json!({
        "level": PyTaskMessageLevel::from(message.level().clone()).value_str(),
        "text": message.text(),
        "code": message.code(),
        "timestamp": timestamp,
    })
}

impl PyIdempotencyMode {
    fn task_model_value(py: Python<'_>, mode: IdempotencyMode) -> PyResult<Py<PyAny>> {
        let task_module = PyModule::import(py, "genja.task")?;
        let mode_class = task_module.getattr("IdempotencyMode")?;
        let py_mode = Self::from(mode);

        Ok(mode_class.getattr(py_mode.variant_name())?.unbind())
    }
}

/// Python wrapper for post-change replacement session verification metadata.
#[pyclass(name = "SessionVerificationConfig", eq, skip_from_py_object)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PySessionVerificationConfig {
    inner: SessionVerificationConfig,
}

impl From<SessionVerificationConfig> for PySessionVerificationConfig {
    fn from(inner: SessionVerificationConfig) -> Self {
        Self { inner }
    }
}

impl From<PySessionVerificationConfig> for SessionVerificationConfig {
    fn from(value: PySessionVerificationConfig) -> Self {
        value.inner
    }
}

#[pymethods]
impl PySessionVerificationConfig {
    /// Create post-change replacement session verification metadata.
    ///
    /// `max_attempts` defaults to 1 and must be greater than 0. `delay_ms`
    /// defaults to 0 and must be greater than or equal to 0.
    #[new]
    #[pyo3(signature = (max_attempts=1, delay_ms=0))]
    fn new(
        #[pyo3(from_py_with = extract_max_attempts_argument)] max_attempts: i128,
        #[pyo3(from_py_with = extract_delay_ms_argument)] delay_ms: i128,
    ) -> PyResult<Self> {
        if max_attempts < 1 {
            return Err(PyValueError::new_err("max_attempts must be greater than 0"));
        }
        let max_attempts = usize::try_from(max_attempts)
            .map_err(|_| PyValueError::new_err("max_attempts is too large"))?;

        if delay_ms < 0 {
            return Err(PyValueError::new_err(
                "delay_ms must be greater than or equal to 0",
            ));
        }
        let delay_ms =
            u64::try_from(delay_ms).map_err(|_| PyValueError::new_err("delay_ms is too large"))?;

        Ok(Self {
            inner: SessionVerificationConfig::new(max_attempts, delay_ms),
        })
    }

    /// Maximum total replacement session establishment attempts.
    #[getter]
    fn max_attempts(&self) -> usize {
        self.inner.max_attempts()
    }

    /// Fixed delay between replacement session attempts in milliseconds.
    #[getter]
    fn delay_ms(&self) -> u64 {
        self.inner.delay_ms()
    }

    /// Return the configuration as a JSON-compatible dictionary.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        json_value_to_py(py, &session_verification_config_to_json(Some(&self.inner)))
    }

    fn __repr__(&self) -> String {
        format!(
            "SessionVerificationConfig(max_attempts={}, delay_ms={})",
            self.inner.max_attempts(),
            self.inner.delay_ms()
        )
    }
}

/// Python wrapper for a task-authored idempotency convergence check result.
#[pyclass(name = "IdempotencyCheckResult", skip_from_py_object)]
#[derive(Clone)]
pub struct PyIdempotencyCheckResult {
    inner: IdempotencyCheck,
}

impl From<IdempotencyCheck> for PyIdempotencyCheckResult {
    fn from(inner: IdempotencyCheck) -> Self {
        Self { inner }
    }
}

impl From<PyIdempotencyCheckResult> for IdempotencyCheck {
    fn from(value: PyIdempotencyCheckResult) -> Self {
        value.inner
    }
}

#[pymethods]
impl PyIdempotencyCheckResult {
    /// Create a check result indicating the host is already converged.
    #[staticmethod]
    #[pyo3(signature = (summary=None, details=None))]
    fn converged(summary: Option<String>, details: Option<Bound<'_, PyAny>>) -> PyResult<Self> {
        let mut check = match summary {
            Some(summary) => IdempotencyCheck::converged(summary),
            None => IdempotencyCheck::converged_without_summary(),
        };
        if let Some(details) = details {
            check = check.with_details(py_any_to_json_value(&details)?);
        }
        Ok(Self { inner: check })
    }

    /// Create a check result indicating normal task execution should run.
    #[staticmethod]
    #[pyo3(signature = (diff=None, details=None))]
    fn change_required(diff: Option<String>, details: Option<Bound<'_, PyAny>>) -> PyResult<Self> {
        let mut check = match diff {
            Some(diff) => IdempotencyCheck::change_required(diff),
            None => IdempotencyCheck::change_required_without_diff(),
        };
        if let Some(details) = details {
            check = check.with_details(py_any_to_json_value(&details)?);
        }
        Ok(Self { inner: check })
    }

    /// Return the current convergence state as a stable string.
    #[getter]
    fn status(&self) -> &'static str {
        match self.inner {
            IdempotencyCheck::Converged { .. } => "converged",
            IdempotencyCheck::ChangeRequired { .. } => "change_required",
        }
    }

    /// Return the convergence summary for a converged result, if present.
    #[getter]
    fn summary(&self) -> Option<&str> {
        match &self.inner {
            IdempotencyCheck::Converged { summary, .. } => summary.as_deref(),
            IdempotencyCheck::ChangeRequired { .. } => None,
        }
    }

    /// Return the remaining diff for a change-required result, if present.
    #[getter]
    fn diff(&self) -> Option<&str> {
        match &self.inner {
            IdempotencyCheck::ChangeRequired { diff, .. } => diff.as_deref(),
            IdempotencyCheck::Converged { .. } => None,
        }
    }

    /// Return structured check details, if present.
    #[getter]
    fn details(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.inner {
            IdempotencyCheck::Converged { details, .. }
            | IdempotencyCheck::ChangeRequired { details, .. } => match details {
                Some(details) => json_value_to_py(py, details),
                None => Ok(py.None()),
            },
        }
    }

    /// Return the check result as a Python dictionary.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = match &self.inner {
            IdempotencyCheck::Converged { summary, details } => json!({
                "status": self.status(),
                "summary": summary,
                "diff": Value::Null,
                "details": details,
            }),
            IdempotencyCheck::ChangeRequired { diff, details } => json!({
                "status": self.status(),
                "summary": Value::Null,
                "diff": diff,
                "details": details,
            }),
        };
        json_value_to_py(py, &value)
    }

    fn __repr__(&self) -> String {
        format!("IdempotencyCheckResult(status={:?})", self.status())
    }
}

#[pyclass(name = "HostTaskResult", skip_from_py_object)]
#[derive(Clone)]
pub struct PyHostTaskResult {
    pub(crate) inner: HostTaskResult,
}

#[pymethods]
impl PyHostTaskResult {
    #[staticmethod]
    fn from_python_result(result: Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self {
            inner: python_result_to_host_task_result(result)?,
        })
    }

    #[getter]
    fn status(&self) -> &'static str {
        self.inner.status()
    }

    /// Return native host serialization with Rust outcome names, such as `Failed`.
    /// Full `TaskResults` exporters provide the normalized/raw output switch.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = host_task_result_to_json(&self.inner);
        json_value_to_py(py, &value)
    }

    fn __repr__(&self) -> String {
        format!("HostTaskResult(status={:?})", self.status())
    }
}

#[derive(Clone)]
struct PythonTaskSpec {
    name: String,
    connection_plugin_name: Option<String>,
    processor_names: Vec<String>,
    retry_config: Option<TaskRetryConfig>,
    task_timeout: Option<Duration>,
    session_verification_config: Option<SessionVerificationConfig>,
    options: Option<Value>,
    supports_dry_run: bool,
    idempotency_mode: IdempotencyMode,
    py_task_class: Arc<Py<PyAny>>,
    execution_mode: PythonTaskExecutionMode,
    sub_tasks: Vec<PythonTaskSpec>,
}

struct PythonBackedTask {
    spec: PythonTaskSpec,
    sub_tasks: Vec<Arc<dyn Task>>,
    async_loop: Option<Arc<Py<PyAny>>>,
}

/// Managed connection access exposed to Python tasks instead of a raw plugin instance.
#[pyclass(name = "TaskConnection", module = "genja.genja")]
struct PyTaskConnection {
    handle: ConnectionHandle,
    runtime: tokio::runtime::Handle,
}

#[pymethods]
impl PyTaskConnection {
    /// Identity of the inventory host and connection plugin.
    #[getter]
    fn key(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let kwargs = PyDict::new(py);
        kwargs.set_item("hostname", &self.handle.key().hostname)?;
        kwargs.set_item("plugin_name", &self.handle.key().plugin_name)?;
        PyModule::import(py, "genja.connection")?
            .getattr("ConnectionKey")?
            .call((), Some(&kwargs))
            .map(Bound::unbind)
    }

    /// Whether the backend is alive; expired task access raises RuntimeError.
    fn is_alive(&self, py: Python<'_>) -> PyResult<bool> {
        py.detach(|| {
            self.runtime.block_on(async {
                let guard = self
                    .handle
                    .lock()
                    .await
                    .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
                Ok(guard.is_alive())
            })
        })
    }

    /// Execute a command with exclusive tracked access, blocking this Python caller.
    fn execute_command(&self, py: Python<'_>, command: String) -> PyResult<String> {
        py.detach(|| {
            self.runtime
                .block_on(execute_managed_python_command(self.handle.clone(), command))
        })
    }

    /// Await a command with exclusive tracked access.
    ///
    /// Cancelling the waiter does not release usage while backend work is running.
    fn execute_command_async<'py>(
        &self,
        py: Python<'py>,
        command: String,
    ) -> PyResult<Bound<'py, PyAny>> {
        let handle = self.handle.clone();
        let runtime = self.runtime.clone();
        future_into_py(py, async move {
            runtime
                .spawn(execute_managed_python_command(handle, command))
                .await
                .map_err(|error| {
                    PyRuntimeError::new_err(format!("connection operation failed: {error}"))
                })?
        })
    }
}

async fn execute_managed_python_command(
    handle: ConnectionHandle,
    command: String,
) -> PyResult<String> {
    let mut guard = handle
        .lock()
        .await
        .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
    guard
        .execute_command(&command)
        .await
        .map_err(PyRuntimeError::new_err)
}

fn python_task_connection(handle: ConnectionHandle) -> Result<Py<PyAny>, TaskError> {
    Python::attach(|py| {
        Py::new(
            py,
            PyTaskConnection {
                handle,
                runtime: tokio::runtime::Handle::current(),
            },
        )
        .map(Py::into_any)
        .map_err(python_task_error)
    })
}

/// Private completion token held by the actual Python coroutine, not its waiter.
#[pyclass]
struct PythonTaskUsage {
    usage: std::sync::Mutex<Option<ConnectionUsageGuard>>,
    task_usage: std::sync::Mutex<Option<::genja_core::inventory::ConnectionTaskGuard>>,
}

#[pymethods]
impl PythonTaskUsage {
    /// Release lifetime protection when the Python coroutine exits.
    fn finish(&self) {
        self.usage
            .lock()
            .expect("Python task usage poisoned")
            .take();
        self.task_usage
            .lock()
            .expect("Python task admission poisoned")
            .take();
    }
}

fn wrap_python_task_usage(
    py: Python<'_>,
    value: Py<PyAny>,
    handle: Option<&ConnectionHandle>,
    task_usage: Option<::genja_core::inventory::ConnectionTaskGuard>,
) -> PyResult<Py<PyAny>> {
    if handle.is_none() && task_usage.is_none() {
        return Ok(value);
    }
    let usage = handle
        .map(|handle| handle.retain_usage())
        .transpose()
        .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
    let token = Py::new(
        py,
        PythonTaskUsage {
            usage: std::sync::Mutex::new(usage),
            task_usage: std::sync::Mutex::new(task_usage),
        },
    )?;
    PyModule::import(py, "genja._cancellable")?
        .call_method1("run_with_usage", (value, token))
        .map(Bound::unbind)
}

struct PythonTaskRunContext {
    current_depth: usize,
    max_depth: Option<usize>,
    current_attempt: usize,
    dry_run: bool,
    connection: Option<Py<PyAny>>,
    connection_handle: Option<ConnectionHandle>,
    async_work_state: Option<Arc<::genja_core::task::AsyncWorkState>>,
    task_usage: Option<::genja_core::inventory::ConnectionTaskGuard>,
}

impl PythonTaskRunContext {
    fn from_blocking(
        context: &::genja_core::task::BlockingTaskRuntimeContext,
        connection: Option<Py<PyAny>>,
    ) -> Self {
        Self {
            current_depth: context.current_depth(),
            max_depth: Some(context.max_depth()),
            current_attempt: context.current_attempt(),
            dry_run: context.dry_run(),
            connection,
            connection_handle: context.connection().map(|connection| connection.handle()),
            async_work_state: None,
            task_usage: None,
        }
    }

    fn from_async(context: &TaskRuntimeContext, connection: Option<Py<PyAny>>) -> Self {
        Self {
            current_depth: context.current_depth(),
            max_depth: Some(context.max_depth()),
            current_attempt: context.current_attempt(),
            dry_run: context.dry_run(),
            connection,
            connection_handle: context.connection().cloned(),
            async_work_state: context.async_work_state().cloned(),
            task_usage: context.retain_task_usage(),
        }
    }
}

impl TaskInfo for PythonBackedTask {
    fn name(&self) -> &str {
        &self.spec.name
    }

    fn connection_plugin_name(&self) -> Option<&str> {
        self.spec.connection_plugin_name.as_deref()
    }

    fn get_connection_key(&self, hostname: &str) -> Option<ConnectionKey> {
        self.connection_plugin_name()
            .map(|plugin_name| ConnectionKey::new(hostname, plugin_name))
    }

    fn processor_names(&self) -> Vec<&str> {
        self.spec
            .processor_names
            .iter()
            .map(String::as_str)
            .collect()
    }

    fn options(&self) -> Option<&Value> {
        self.spec.options.as_ref()
    }

    fn retry_config(&self) -> Option<&TaskRetryConfig> {
        self.spec.retry_config.as_ref()
    }

    fn task_timeout(&self) -> Option<Duration> {
        self.spec.task_timeout
    }

    fn session_verification_config(&self) -> Option<&SessionVerificationConfig> {
        self.spec.session_verification_config.as_ref()
    }

    fn supports_dry_run(&self) -> bool {
        self.spec.supports_dry_run
    }

    fn idempotency_mode(&self) -> IdempotencyMode {
        self.spec.idempotency_mode
    }
}

#[async_trait]
impl Task for PythonBackedTask {
    fn start(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let python_connection = context
            .connection()
            .map(|connection| python_task_connection(connection.handle()))
            .transpose()?;
        self.run_python_blocking(
            host,
            PythonTaskRunContext::from_blocking(context, python_connection),
            "start",
        )
    }

    fn dry_run(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let python_connection = context
            .connection()
            .map(|connection| python_task_connection(connection.handle()))
            .transpose()?;
        self.run_python_blocking(
            host,
            PythonTaskRunContext::from_blocking(context, python_connection),
            "dry_run",
        )
    }

    fn check(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        let python_connection = context
            .connection()
            .map(|connection| python_task_connection(connection.handle()))
            .transpose()?;
        self.run_python_check_blocking(
            host,
            PythonTaskRunContext::from_blocking(context, python_connection),
            "check",
        )
    }

    async fn start_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let python_connection = context
            .connection()
            .cloned()
            .map(python_task_connection)
            .transpose()?;
        self.run_python(
            host,
            PythonTaskRunContext::from_async(context, python_connection),
            "start_async",
        )
        .await
    }

    async fn dry_run_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let python_connection = context
            .connection()
            .cloned()
            .map(python_task_connection)
            .transpose()?;
        self.run_python(
            host,
            PythonTaskRunContext::from_async(context, python_connection),
            "dry_run_async",
        )
        .await
    }

    async fn check_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        let python_connection = context
            .connection()
            .cloned()
            .map(python_task_connection)
            .transpose()?;
        self.run_python_check(
            host,
            PythonTaskRunContext::from_async(context, python_connection),
            "check_async",
        )
        .await
    }

    fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
        self.sub_tasks.clone()
    }

    fn execution_mode(&self) -> TaskExecutionMode {
        match self.spec.execution_mode {
            PythonTaskExecutionMode::Blocking => TaskExecutionMode::Blocking,
            PythonTaskExecutionMode::Async => TaskExecutionMode::Async,
        }
    }

    fn supports_async_deadline(&self) -> bool {
        self.async_loop.is_some() && self.spec.connection_plugin_name.is_none()
    }

    fn uses_external_async_work(&self) -> bool {
        true
    }
}

impl PythonBackedTask {
    fn run_python_blocking(
        &self,
        host: &Host,
        context: PythonTaskRunContext,
        method_name: &str,
    ) -> Result<HostTaskResult, TaskError> {
        let result = Python::attach(|py| {
            let class = self.spec.py_task_class.as_ref().bind(py);
            let instance = class.call0().map_err(python_task_error)?;
            let task_payload = build_python_task_model(
                py,
                "TaskInfo",
                python_task_spec_to_py_dict(py, &self.spec).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let host_payload = build_python_task_model(
                py,
                "Host",
                host_to_py_dict(py, host).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let context_payload = build_python_task_runtime_context(
                py,
                context.current_depth,
                context.max_depth,
                context.current_attempt,
                context.dry_run,
                context.connection,
            )
            .map_err(python_task_error)?;
            let result = instance
                .call_method1(method_name, (task_payload, host_payload, context_payload))
                .map_err(python_task_error)?;
            let is_awaitable: bool = PyModule::import(py, "inspect")
                .map_err(python_task_error)?
                .call_method1("isawaitable", (result.clone(),))
                .map_err(python_task_error)?
                .extract()
                .map_err(python_task_error)?;
            if is_awaitable {
                return Err(TaskError::new(std::io::Error::other(
                    "python blocking task start() must not return an awaitable",
                )));
            }
            python_result_to_host_task_result(result).map_err(python_task_error)
        })?;

        Ok(result)
    }

    async fn run_python(
        &self,
        host: &Host,
        context: PythonTaskRunContext,
        method_name: &str,
    ) -> Result<HostTaskResult, TaskError> {
        let async_work_state = context.async_work_state.clone();
        let result = Python::attach(|py| {
            let class = self.spec.py_task_class.as_ref().bind(py);
            let instance = class.call0().map_err(python_task_error)?;
            let task_payload = build_python_task_model(
                py,
                "TaskInfo",
                python_task_spec_to_py_dict(py, &self.spec).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let host_payload = build_python_task_model(
                py,
                "Host",
                host_to_py_dict(py, host).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let context_payload = build_python_task_runtime_context(
                py,
                context.current_depth,
                context.max_depth,
                context.current_attempt,
                context.dry_run,
                context.connection,
            )
            .map_err(python_task_error)?;

            let value = instance
                .call_method1(method_name, (task_payload, host_payload, context_payload))
                .map(Bound::unbind)
                .map_err(python_task_error)?;
            wrap_python_task_usage(
                py,
                value,
                context.connection_handle.as_ref(),
                context.task_usage.clone(),
            )
            .map_err(python_task_error)
        })?;
        // Threaded runner workers do not inherit PyO3 task-local loop state.
        // Always use the captured caller loop, even without a task deadline;
        // asyncio.run() here can block the same executor needed by commands.
        let result = match self.async_loop.as_deref() {
            Some(event_loop) => {
                let state = async_work_state.unwrap_or_default();
                resolve_python_cancellable_awaitable_async(result, event_loop, state).await
            }
            None => resolve_python_maybe_awaitable_async(result).await,
        }
        .map_err(python_task_error)?;
        Python::attach(|py| {
            python_result_to_host_task_result(result.bind(py).clone()).map_err(python_task_error)
        })
    }

    fn run_python_check_blocking(
        &self,
        host: &Host,
        context: PythonTaskRunContext,
        method_name: &str,
    ) -> Result<IdempotencyCheck, TaskError> {
        let result = Python::attach(|py| {
            let class = self.spec.py_task_class.as_ref().bind(py);
            let instance = class.call0().map_err(python_task_error)?;
            let task_payload = build_python_task_model(
                py,
                "TaskInfo",
                python_task_spec_to_py_dict(py, &self.spec).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let host_payload = build_python_task_model(
                py,
                "Host",
                host_to_py_dict(py, host).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let context_payload = build_python_task_runtime_context(
                py,
                context.current_depth,
                context.max_depth,
                context.current_attempt,
                context.dry_run,
                context.connection,
            )
            .map_err(python_task_error)?;
            let result = instance
                .call_method1(method_name, (task_payload, host_payload, context_payload))
                .map_err(python_task_error)?;
            let is_awaitable: bool = PyModule::import(py, "inspect")
                .map_err(python_task_error)?
                .call_method1("isawaitable", (result.clone(),))
                .map_err(python_task_error)?
                .extract()
                .map_err(python_task_error)?;
            if is_awaitable {
                return Err(TaskError::new(std::io::Error::other(
                    "python blocking task check() must not return an awaitable",
                )));
            }
            python_result_to_idempotency_check(result).map_err(python_task_error)
        })?;

        Ok(result)
    }

    async fn run_python_check(
        &self,
        host: &Host,
        context: PythonTaskRunContext,
        method_name: &str,
    ) -> Result<IdempotencyCheck, TaskError> {
        let async_work_state = context.async_work_state.clone();
        let result = Python::attach(|py| {
            let class = self.spec.py_task_class.as_ref().bind(py);
            let instance = class.call0().map_err(python_task_error)?;
            let task_payload = build_python_task_model(
                py,
                "TaskInfo",
                python_task_spec_to_py_dict(py, &self.spec).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let host_payload = build_python_task_model(
                py,
                "Host",
                host_to_py_dict(py, host).map_err(python_task_error)?,
            )
            .map_err(python_task_error)?;
            let context_payload = build_python_task_runtime_context(
                py,
                context.current_depth,
                context.max_depth,
                context.current_attempt,
                context.dry_run,
                context.connection,
            )
            .map_err(python_task_error)?;

            let value = instance
                .call_method1(method_name, (task_payload, host_payload, context_payload))
                .map(Bound::unbind)
                .map_err(python_task_error)?;
            wrap_python_task_usage(
                py,
                value,
                context.connection_handle.as_ref(),
                context.task_usage.clone(),
            )
            .map_err(python_task_error)
        })?;
        // Async checks use the caller's loop independently of deadline tracking,
        // just like task execution, so their command awaits do not block workers.
        let result = match self.async_loop.as_deref() {
            Some(event_loop) => {
                let state = async_work_state.unwrap_or_default();
                resolve_python_cancellable_awaitable_async(result, event_loop, state).await
            }
            None => resolve_python_maybe_awaitable_async(result).await,
        }
        .map_err(python_task_error)?;
        Python::attach(|py| {
            python_result_to_idempotency_check(result.bind(py).clone()).map_err(python_task_error)
        })
    }
}

#[pyclass(name = "TaskDefinition", skip_from_py_object)]
#[derive(Clone)]
pub struct PyTaskDefinition {
    spec: Option<PythonTaskSpec>,
    inner: TaskDefinition,
}

#[pyclass(name = "Tasks", skip_from_py_object)]
#[derive(Clone, Default)]
pub struct PyTasks {
    specs: Vec<(PythonTaskSpec, bool)>,
}

#[pyclass(name = "TaskConnectionResolver", skip_from_py_object)]
#[derive(Clone)]
pub struct PyTaskConnectionResolver {
    pub(crate) inner: Option<Arc<dyn TaskConnectionResolver>>,
}

#[pyclass(name = "TaskRunOptions", skip_from_py_object)]
#[derive(Clone)]
/// Python wrapper for runtime task execution options.
///
/// `TaskRunOptions` carries operator-selected execution controls such as
/// maximum sub-task depth, dry-run mode, an optional task timeout, and subtask
/// continuation. It is separate from task decorator `options`, which are
/// task-authored metadata.
pub struct PyTaskRunOptions {
    pub(crate) max_depth: Option<usize>,
    pub(crate) dry_run: bool,
    pub(crate) task_timeout: Option<Duration>,
    pub(crate) subtask_continuation: SubtaskContinuation,
}

/// Python options for an ordered task list.
///
/// `task_options` apply to each task. Failure and timeout controls independently
/// skip later ordinary roots on an affected host by default. Recovery roots
/// may run after confirmed timeout cleanup.
#[pyclass(name = "TaskListRunOptions", skip_from_py_object)]
#[derive(Clone)]
pub struct PyTaskListRunOptions {
    task_options: Option<PyTaskRunOptions>,
    failure_control: TaskListFailureControl,
    timeout_control: TaskListTimeoutControl,
}

#[pymethods]
impl PyTaskDefinition {
    #[staticmethod]
    fn from_python_class(py_task_class: Bound<'_, PyAny>) -> PyResult<Self> {
        let spec = extract_python_task_spec(py_task_class)?;
        Ok(Self {
            inner: task_definition_from_spec(&spec),
            spec: Some(spec),
        })
    }

    #[getter]
    fn name(&self) -> String {
        self.inner.name().to_string()
    }

    /// Whether this definition can recover a failed host in an ordered list.
    #[getter]
    fn is_recovery_root(&self) -> bool {
        self.inner.is_recovery_root()
    }

    #[getter]
    fn connection_plugin_name(&self) -> Option<String> {
        self.inner.connection_plugin_name().map(str::to_owned)
    }

    #[getter]
    fn sub_tasks(&self) -> Vec<Self> {
        if let Some(spec) = self.spec.as_ref() {
            return spec
                .sub_tasks
                .iter()
                .cloned()
                .map(|spec| Self {
                    inner: task_definition_from_spec(&spec),
                    spec: Some(spec),
                })
                .collect();
        }

        self.inner
            .as_task()
            .sub_tasks()
            .into_iter()
            .map(|task| Self {
                inner: TaskDefinition::new(RuntimeTaskWrapper { inner: task }),
                spec: None,
            })
            .collect()
    }

    #[getter]
    fn retry(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        retry_config_to_py_object(py, self.inner.retry_config())
    }

    /// Task timeout in seconds. Python async invocations without managed
    /// connection setup can observe coroutine cancellation; other bridge paths
    /// reject this value before execution.
    #[getter]
    fn task_timeout(&self) -> Option<f64> {
        self.inner
            .task_timeout()
            .map(|timeout| timeout.as_secs_f64())
    }

    #[getter]
    fn session_verification(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        session_verification_config_to_py_object(py, self.inner.session_verification_config())
    }

    #[getter]
    fn supports_dry_run(&self) -> bool {
        self.inner.supports_dry_run()
    }

    #[getter]
    fn idempotency(&self, py: Python<'_>) -> PyResult<Py<PyIdempotencyMode>> {
        Py::new(py, PyIdempotencyMode::from(self.inner.idempotency_mode()))
    }

    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.spec.as_ref() {
            Some(spec) => json_value_to_py(py, &python_task_spec_to_json(spec)),
            None => json_value_to_py(py, &task_definition_to_json(&self.inner)),
        }
    }

    #[pyo3(signature = (host, connection_resolver=None, run_options=None))]
    fn run_on_host(
        &self,
        host: Bound<'_, PyAny>,
        connection_resolver: Option<PyRef<'_, PyTaskConnectionResolver>>,
        run_options: Option<Bound<'_, PyAny>>,
    ) -> PyResult<PyTaskResults> {
        let py = host.py();
        let host = python_host_to_rust_host(host)?;
        let mut hosts = Hosts::new();
        let host_id = host.hostname().unwrap_or("host").to_string();
        hosts.add_host(host_id, host);
        let resolver = connection_resolver.and_then(|resolver| resolver.inner.clone());
        let run_options = resolve_task_run_options(run_options.as_ref(), 0)?;
        let inner = py
            .detach(|| run_task_definition_on_hosts(&self.inner, &hosts, resolver, run_options))
            .map_err(|err| PyValueError::new_err(format!("python task execution failed: {err}")))?;
        Ok(PyTaskResults { inner })
    }

    #[pyo3(signature = (hosts, connection_resolver=None, run_options=None))]
    fn run_on_hosts(
        &self,
        hosts: Bound<'_, PyAny>,
        connection_resolver: Option<PyRef<'_, PyTaskConnectionResolver>>,
        run_options: Option<Bound<'_, PyAny>>,
    ) -> PyResult<PyTaskResults> {
        let py = hosts.py();
        let hosts = python_hosts_to_rust_hosts(hosts)?;
        let resolver = connection_resolver.and_then(|resolver| resolver.inner.clone());
        let run_options = resolve_task_run_options(run_options.as_ref(), 0)?;
        let inner = py
            .detach(|| run_task_definition_on_hosts(&self.inner, &hosts, resolver, run_options))
            .map_err(|err| PyValueError::new_err(format!("python task execution failed: {err}")))?;
        Ok(PyTaskResults { inner })
    }

    fn __repr__(&self) -> String {
        format!(
            "TaskDefinition(name={:?}, connection_plugin_name={:?}, sub_tasks={})",
            self.name(),
            self.connection_plugin_name(),
            self.sub_tasks().len()
        )
    }
}

#[pymethods]
impl PyTaskRunOptions {
    /// Create runtime task execution options.
    #[new]
    #[pyo3(signature = (max_depth=None, dry_run=false, task_timeout=None, subtask_continuation=None))]
    fn new(
        max_depth: Option<Bound<'_, PyAny>>,
        dry_run: bool,
        task_timeout: Option<Bound<'_, PyAny>>,
        subtask_continuation: Option<PyRef<'_, PySubtaskContinuation>>,
    ) -> PyResult<Self> {
        let max_depth = match max_depth {
            Some(value) => Some(extract_task_run_options_max_depth(&value)?),
            None => None,
        };
        let task_timeout = task_timeout
            .filter(|value| !value.is_none())
            .map(|value| extract_task_timeout_seconds(&value))
            .transpose()?;
        Ok(Self {
            max_depth,
            dry_run,
            task_timeout,
            subtask_continuation: subtask_continuation
                .map(|mode| (*mode).into())
                .unwrap_or_default(),
        })
    }

    /// Return the maximum nested sub-task depth override, if configured.
    #[getter]
    fn max_depth(&self) -> Option<usize> {
        self.max_depth
    }

    /// Return whether dry-run execution is requested.
    #[getter]
    fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Return the per-invocation async-task timeout in seconds, if configured.
    /// Python async invocations without managed connection setup observe
    /// coroutine cancellation; other bridge paths reject an effective timeout.
    #[getter]
    fn task_timeout(&self) -> Option<f64> {
        self.task_timeout.map(|timeout| timeout.as_secs_f64())
    }

    /// Return when subtasks continue after each host's final parent result.
    #[getter]
    fn subtask_continuation(&self) -> PySubtaskContinuation {
        self.subtask_continuation.into()
    }

    /// Return a copy with a different maximum nested sub-task depth.
    fn with_max_depth(&self, max_depth: usize) -> Self {
        Self {
            max_depth: Some(max_depth),
            dry_run: self.dry_run,
            task_timeout: self.task_timeout,
            subtask_continuation: self.subtask_continuation,
        }
    }

    /// Return a copy with dry-run execution enabled or disabled.
    fn with_dry_run(&self, dry_run: bool) -> Self {
        Self {
            max_depth: self.max_depth,
            dry_run,
            task_timeout: self.task_timeout,
            subtask_continuation: self.subtask_continuation,
        }
    }

    /// Return a copy with a per-invocation async-task timeout in seconds.
    fn with_task_timeout(&self, task_timeout: Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self {
            task_timeout: Some(extract_task_timeout_seconds(&task_timeout)?),
            ..self.clone()
        })
    }

    /// Return a copy with a different per-host subtask continuation mode.
    fn with_subtask_continuation(&self, continuation: PyRef<'_, PySubtaskContinuation>) -> Self {
        Self {
            subtask_continuation: (*continuation).into(),
            ..self.clone()
        }
    }

    /// Convert the runtime options to a Python dictionary.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let payload = PyDict::new(py);
        match self.max_depth {
            Some(max_depth) => payload.set_item("max_depth", max_depth)?,
            None => payload.set_item("max_depth", py.None())?,
        }
        payload.set_item("dry_run", self.dry_run)?;
        payload.set_item("task_timeout", self.task_timeout())?;
        payload.set_item(
            "subtask_continuation",
            PySubtaskContinuation::from(self.subtask_continuation).value_str(),
        )?;
        Ok(payload.unbind().into())
    }

    fn __repr__(&self) -> String {
        format!(
            "TaskRunOptions(max_depth={:?}, dry_run={}, task_timeout={:?}, subtask_continuation={:?})",
            self.max_depth,
            self.dry_run,
            self.task_timeout(),
            self.subtask_continuation
        )
    }
}

#[pymethods]
impl PyTaskListRunOptions {
    /// Create list options. Failures and deadlines skip later ordinary roots by default.
    #[new]
    #[pyo3(signature = (task_options=None, timeout_control=None, failure_control=None))]
    fn new(
        task_options: Option<PyRef<'_, PyTaskRunOptions>>,
        timeout_control: Option<PyRef<'_, PyTaskListTimeoutControl>>,
        failure_control: Option<PyRef<'_, PyTaskListFailureControl>>,
    ) -> Self {
        Self {
            task_options: task_options.map(|options| options.clone()),
            failure_control: failure_control
                .map(|control| (*control).into())
                .unwrap_or_default(),
            timeout_control: timeout_control
                .map(|control| (*control).into())
                .unwrap_or_default(),
        }
    }

    /// Return the options applied to each task, if provided.
    #[getter]
    fn task_options(&self) -> Option<PyTaskRunOptions> {
        self.task_options.clone()
    }

    /// Return how failures affect later ordinary roots on the same host.
    #[getter]
    fn failure_control(&self) -> PyTaskListFailureControl {
        self.failure_control.into()
    }

    /// Return the action for later ordinary roots after a host deadline expires.
    #[getter]
    fn timeout_control(&self) -> PyTaskListTimeoutControl {
        self.timeout_control.into()
    }

    /// Return a copy with different per-task options.
    fn with_task_options(&self, task_options: PyRef<'_, PyTaskRunOptions>) -> Self {
        Self {
            task_options: Some(task_options.clone()),
            ..self.clone()
        }
    }

    /// Return a copy with different host-scoped failure handling.
    fn with_failure_control(&self, failure_control: PyRef<'_, PyTaskListFailureControl>) -> Self {
        Self {
            failure_control: (*failure_control).into(),
            ..self.clone()
        }
    }

    /// Return a copy with a different action for ordinary roots after a deadline.
    fn with_timeout_control(&self, timeout_control: PyRef<'_, PyTaskListTimeoutControl>) -> Self {
        Self {
            timeout_control: (*timeout_control).into(),
            ..self.clone()
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "TaskListRunOptions(failure_control={:?}, timeout_control={:?})",
            self.failure_control, self.timeout_control
        )
    }
}

impl PyTaskDefinition {
    pub(crate) fn from_runtime_definition(inner: TaskDefinition) -> Self {
        Self { spec: None, inner }
    }
}

#[pymethods]
impl PyTasks {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    #[pyo3(signature = (task_class))]
    fn add_task(&mut self, task_class: Bound<'_, PyAny>) -> PyResult<()> {
        self.specs
            .push((extract_python_task_spec(task_class)?, false));
        Ok(())
    }

    /// Append a root that may restore a host after an earlier task tree fails.
    #[pyo3(signature = (task_class))]
    fn add_recovery_task(&mut self, task_class: Bound<'_, PyAny>) -> PyResult<()> {
        self.specs
            .push((extract_python_task_spec(task_class)?, true));
        Ok(())
    }

    fn task_definitions(&self) -> Vec<PyTaskDefinition> {
        self.specs
            .iter()
            .cloned()
            .map(|(spec, recovery_root)| PyTaskDefinition {
                inner: task_definition_from_root_spec(&spec, recovery_root),
                spec: Some(spec),
            })
            .collect()
    }

    fn to_list(&self) -> Vec<PyTaskDefinition> {
        self.task_definitions()
    }

    fn __len__(&self) -> usize {
        self.specs.len()
    }

    fn __getitem__(&self, index: isize) -> PyResult<PyTaskDefinition> {
        let len = self.specs.len() as isize;
        let index = if index < 0 { len + index } else { index };
        if index < 0 || index >= len {
            return Err(pyo3::exceptions::PyIndexError::new_err(
                "task index out of range",
            ));
        }
        let (spec, recovery_root) = self.specs[index as usize].clone();
        Ok(PyTaskDefinition {
            inner: task_definition_from_root_spec(&spec, recovery_root),
            spec: Some(spec),
        })
    }

    fn __repr__(&self) -> String {
        let names = self
            .specs
            .iter()
            .map(|(spec, _)| spec.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        format!("Tasks([{names}])")
    }
}

impl PyTasks {
    fn to_runtime_tasks(&self) -> Tasks {
        self.to_runtime_tasks_with_loop(None)
    }

    fn to_runtime_tasks_with_loop(&self, event_loop: Option<Arc<Py<PyAny>>>) -> Tasks {
        let mut tasks = Tasks::new();
        for (spec, recovery_root) in &self.specs {
            let definition =
                TaskDefinition::new(task_from_spec_with_loop(spec, event_loop.clone()));
            tasks.push(if *recovery_root {
                definition.with_recovery_root()
            } else {
                definition
            });
        }
        tasks
    }
}

#[pymethods]
impl PyTaskConnectionResolver {
    fn __repr__(&self) -> String {
        format!(
            "TaskConnectionResolver(available={})",
            self.inner.as_ref().is_some()
        )
    }
}

#[pyclass(name = "TaskResults", skip_from_py_object)]
#[derive(Clone)]
pub struct PyTaskResults {
    pub(crate) inner: TaskResults,
}

#[pymethods]
impl PyTaskResults {
    #[getter]
    fn task_name(&self) -> String {
        self.inner.task_name().to_string()
    }

    #[getter]
    fn passed_hosts(&self) -> Vec<String> {
        self.inner
            .passed_hosts()
            .into_iter()
            .map(|host| host.to_string())
            .collect()
    }

    #[getter]
    fn failed_hosts(&self) -> Vec<String> {
        self.inner
            .failed_hosts()
            .into_iter()
            .map(|host| host.to_string())
            .collect()
    }

    #[getter]
    fn skipped_hosts(&self) -> Vec<String> {
        self.inner
            .skipped_hosts()
            .into_iter()
            .map(|host| host.to_string())
            .collect()
    }

    fn merge(&mut self, other: PyRef<'_, PyTaskResults>) {
        self.inner.merge(other.inner.clone());
    }

    fn host_summary(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let summary = self.inner.host_summary();
        let value = json!({
            "passed": summary.passed(),
            "failed": summary.failed(),
            "skipped": summary.skipped(),
            "total": summary.total(),
        });
        json_value_to_py(py, &value)
    }

    fn task_summary(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        json_value_to_py(
            py,
            &task_results_summary_to_json(&self.inner.task_summary()),
        )
    }

    /// Return task results as a dictionary. Deadline diagnostics, when present,
    /// remain in the failed host's `details` object in both output modes.
    /// Initial connection summaries appear under `execution_metadata.connection`
    /// for successful and failed setup; inapplicable optional diagnostics are omitted.
    /// Default output uses snake_case outcome keys such as `failed`; `raw=True`
    /// retains Rust variant names such as `Failed`.
    #[pyo3(signature = (*, raw=false))]
    fn to_dict(&self, py: Python<'_>, raw: bool) -> PyResult<Py<PyAny>> {
        let dumped = if raw {
            self.inner.to_raw_json_string()
        } else {
            self.inner.to_json_string()
        }
        .map_err(|err| PyValueError::new_err(format!("failed to serialize task results: {err}")))?;

        let value: Value = serde_json::from_str(&dumped).map_err(|err| {
            PyValueError::new_err(format!("failed to parse task results json: {err}"))
        })?;
        let value = if raw {
            value
        } else {
            normalize_task_results_json(&value)
        };
        json_value_to_py(py, &value)
    }

    /// Return JSON with snake_case outcomes by default or Rust variants with `raw=True`.
    #[pyo3(signature = (*, raw=false, pretty=false))]
    fn to_json(&self, raw: bool, pretty: bool) -> PyResult<String> {
        let dumped = match (raw, pretty) {
            (true, true) => self.inner.to_raw_pretty_json_string(),
            (true, false) => self.inner.to_raw_json_string(),
            (false, true) => self.inner.to_pretty_json_string(),
            (false, false) => self.inner.to_json_string(),
        }
        .map_err(|err| PyValueError::new_err(format!("failed to serialize task results: {err}")))?;

        if raw {
            return Ok(dumped);
        }

        let value: Value = serde_json::from_str(&dumped).map_err(|err| {
            PyValueError::new_err(format!("failed to parse task results json: {err}"))
        })?;
        let normalized = normalize_task_results_json(&value);
        if pretty {
            serde_json::to_string_pretty(&normalized).map_err(|err| {
                PyValueError::new_err(format!("failed to serialize task results: {err}"))
            })
        } else {
            serde_json::to_string(&normalized).map_err(|err| {
                PyValueError::new_err(format!("failed to serialize task results: {err}"))
            })
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "TaskResults(task_name={:?}, passed={}, failed={}, skipped={})",
            self.inner.task_name(),
            self.inner.passed_hosts().len(),
            self.inner.failed_hosts().len(),
            self.inner.skipped_hosts().len()
        )
    }
}

// Invocation failure with immutable run_results and an optional execution cause.
pyo3::create_exception!(
    genja,
    RunError,
    PyRuntimeError,
    "Invocation failure preserving run_results and execution_error; host outcomes are unchanged."
);

/// One high-level invocation's ordered task results and cleanup report.
#[pyclass(name = "RunResults", skip_from_py_object)]
#[derive(Clone)]
pub struct PyRunResults {
    pub(crate) inner: RunResults,
}

#[pymethods]
impl PyRunResults {
    /// Ordered root task results; one for a single task and possibly empty for a list.
    #[getter]
    fn task_results(&self) -> Vec<PyTaskResults> {
        self.inner
            .task_results()
            .iter()
            .cloned()
            .map(|inner| PyTaskResults { inner })
            .collect()
    }

    /// Immutable invocation cleanup snapshot returned as an independent dictionary.
    #[getter]
    fn cleanup(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = serde_json::to_value(self.inner.cleanup())
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Return run_id, total, disposition counts, and elapsed_seconds from the final snapshot.
    /// Counts describe connection instances, not hosts; shared and retained are normal outcomes.
    fn cleanup_summary(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = serde_json::to_value(self.inner.cleanup_summary())
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Return independent dictionaries for the final instance observations and close evidence.
    /// These are the entries in cleanup; modifying the returned list does not change the report.
    fn cleanup_details(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = serde_json::to_value(self.inner.cleanup_details())
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Export task_results and cleanup; `raw=True` retains native Rust task variants.
    #[pyo3(signature = (*, raw=false))]
    fn to_dict(&self, py: Python<'_>, raw: bool) -> PyResult<Py<PyAny>> {
        let encoded = if raw {
            self.inner.to_raw_json_string()
        } else {
            self.inner.to_json_string()
        }
        .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let value = serde_json::from_str(&encoded)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Export one invocation object as JSON, with optional raw task formatting.
    #[pyo3(signature = (*, raw=false, pretty=false))]
    fn to_json(&self, raw: bool, pretty: bool) -> PyResult<String> {
        match (raw, pretty) {
            (false, false) => self.inner.to_json_string(),
            (false, true) => self.inner.to_pretty_json_string(),
            (true, false) => self.inner.to_raw_json_string(),
            (true, true) => self.inner.to_raw_pretty_json_string(),
        }
        .map_err(|error| PyValueError::new_err(error.to_string()))
    }

    fn __repr__(&self) -> String {
        format!(
            "RunResults(task_results={}, cleanup_success={})",
            self.inner.task_results().len(),
            self.inner.cleanup().is_successful()
        )
    }
}

fn run_error_to_python(error: ::genja_core::GenjaError) -> PyErr {
    match error {
        ::genja_core::GenjaError::Run(run) => Python::attach(|py| {
            let exception = RunError::new_err(run.to_string());
            let value = exception.value(py);
            let results = Py::new(
                py,
                PyRunResults {
                    inner: run.results().clone(),
                },
            )?;
            value.setattr("run_results", results)?;
            if let Some(original) = run.execution_error() {
                let cause = PyValueError::new_err(original.to_string());
                value.setattr("execution_error", cause.value(py))?;
                exception.set_cause(py, Some(cause));
            } else {
                value.setattr("execution_error", py.None())?;
            }
            Ok::<_, PyErr>(exception)
        })
        .unwrap_or_else(|error| error),
        error => {
            PyValueError::new_err(format!("failed to run task through Genja runtime: {error}"))
        }
    }
}

pub fn run_task(
    py: Python<'_>,
    runtime: &RuntimeGenja,
    task_class: Bound<'_, PyAny>,
    run_options: Option<Bound<'_, PyAny>>,
) -> PyResult<PyRunResults> {
    let spec = extract_python_task_spec(task_class)?;
    let task = task_from_spec(&spec);
    let run_options = resolve_task_run_options(
        run_options.as_ref(),
        runtime.settings().runner().max_task_depth(),
    )?;
    let inner = py
        .detach(|| runtime.run_task_with_options(task, run_options))
        .map_err(run_error_to_python)?;
    Ok(PyRunResults { inner })
}

pub fn run_task_async(
    py: Python<'_>,
    runtime: &RuntimeGenja,
    task_class: Bound<'_, PyAny>,
    run_options: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let spec = extract_python_task_spec(task_class)?;
    let event_loop = Python::attach(|py| {
        PyModule::import(py, "asyncio")?
            .call_method0("get_running_loop")
            .map(Bound::unbind)
    })
    .ok()
    .map(Arc::new);
    let runtime = runtime.clone();
    let task = task_from_spec_with_loop(&spec, event_loop);
    let run_options = resolve_task_run_options(
        run_options.as_ref(),
        runtime.settings().runner().max_task_depth(),
    )?;

    future_into_py(py, async move {
        let inner = runtime
            .run_task_with_options_async(task, run_options)
            .await
            .map_err(run_error_to_python)?;
        Ok(PyRunResults { inner })
    })
    .map(Bound::unbind)
}

pub fn run_tasks(
    py: Python<'_>,
    runtime: &RuntimeGenja,
    task_input: Bound<'_, PyAny>,
    run_options: Option<Bound<'_, PyAny>>,
) -> PyResult<PyRunResults> {
    let tasks = task_input
        .extract::<PyRef<'_, PyTasks>>()
        .map_err(|_| PyValueError::new_err("tasks must be a genja.Tasks instance"))?
        .to_runtime_tasks();

    let run_options = resolve_task_list_run_options(
        run_options.as_ref(),
        runtime.settings().runner().max_task_depth(),
    )?;
    let results = py
        .detach(|| runtime.run_tasks_with_options(tasks, run_options))
        .map_err(run_error_to_python)?;
    Ok(PyRunResults { inner: results })
}

pub fn run_tasks_async(
    py: Python<'_>,
    runtime: &RuntimeGenja,
    task_input: Bound<'_, PyAny>,
    run_options: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let event_loop = Python::attach(|py| {
        PyModule::import(py, "asyncio")?
            .call_method0("get_running_loop")
            .map(Bound::unbind)
    })
    .ok()
    .map(Arc::new);
    let tasks = task_input
        .extract::<PyRef<'_, PyTasks>>()
        .map_err(|_| PyValueError::new_err("tasks must be a genja.Tasks instance"))?
        .to_runtime_tasks_with_loop(event_loop);

    let runtime = runtime.clone();
    let run_options = resolve_task_list_run_options(
        run_options.as_ref(),
        runtime.settings().runner().max_task_depth(),
    )?;

    future_into_py(py, async move {
        let results = runtime
            .run_tasks_with_options_async(tasks, run_options)
            .await
            .map_err(run_error_to_python)?;
        Ok(PyRunResults { inner: results })
    })
    .map(Bound::unbind)
}

fn task_run_options_max_depth_type_error(type_name: &str) -> PyErr {
    PyValueError::new_err(format!(
        "TaskRunOptions(max_depth=...) expected int | None, got {type_name}"
    ))
}

pub(crate) fn extract_task_timeout_seconds(value: &Bound<'_, PyAny>) -> PyResult<Duration> {
    let error =
        || PyValueError::new_err("task_timeout must be a positive finite number of seconds");
    if value.is_instance_of::<PyBool>() {
        return Err(error());
    }
    let seconds = value.extract::<f64>().map_err(|_| error())?;
    if !seconds.is_finite() || seconds <= 0.0 || seconds >= u64::MAX as f64 {
        return Err(error());
    }
    let timeout = Duration::from_secs_f64(seconds);
    if timeout.is_zero() {
        return Err(error());
    }
    Ok(timeout)
}

fn extract_task_run_options_max_depth(value: &Bound<'_, PyAny>) -> PyResult<usize> {
    if value.is_none() {
        return Err(task_run_options_max_depth_type_error("NoneType"));
    }
    if value.is_instance_of::<PyBool>() {
        return Err(task_run_options_max_depth_type_error("bool"));
    }
    if value.extract::<PyRef<'_, PyTaskRunOptions>>().is_ok() {
        return Err(PyValueError::new_err(
            "TaskRunOptions(max_depth=...) expected int | None, got TaskRunOptions. Did you pass an existing TaskRunOptions object as max_depth? Runner plugins receive run_options as their fifth argument, not max_depth.",
        ));
    }
    value.extract::<usize>().map_err(|_| {
        let type_name = value
            .get_type()
            .name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "unknown".to_string());
        task_run_options_max_depth_type_error(&type_name)
    })
}

fn resolve_task_run_options(
    run_options: Option<&Bound<'_, PyAny>>,
    default_max_depth: usize,
) -> PyResult<TaskRunOptions> {
    if let Some(run_options) = run_options {
        if run_options.is_none() {
            // Explicit None is equivalent to omitting run_options.
        } else if let Ok(run_options) = run_options.extract::<PyRef<'_, PyTaskRunOptions>>() {
            return Ok(task_run_options_from_python(
                &run_options,
                default_max_depth,
            ));
        } else {
            return Err(PyValueError::new_err(
                "run_options must be a genja.TaskRunOptions instance",
            ));
        }
    }

    Ok(TaskRunOptions::new(default_max_depth))
}

fn task_run_options_from_python(
    options: &PyTaskRunOptions,
    default_max_depth: usize,
) -> TaskRunOptions {
    let mut task_options = TaskRunOptions::new(options.max_depth.unwrap_or(default_max_depth))
        .with_dry_run(options.dry_run)
        .with_subtask_continuation(options.subtask_continuation);
    if let Some(task_timeout) = options.task_timeout {
        task_options = task_options.with_task_timeout(task_timeout);
    }
    task_options
}

fn resolve_task_list_run_options(
    run_options: Option<&Bound<'_, PyAny>>,
    default_max_depth: usize,
) -> PyResult<TaskListRunOptions> {
    if let Some(run_options) = run_options {
        if let Ok(list_options) = run_options.extract::<PyRef<'_, PyTaskListRunOptions>>() {
            let task_options = list_options
                .task_options
                .as_ref()
                .map(|options| task_run_options_from_python(options, default_max_depth))
                .unwrap_or_else(|| TaskRunOptions::new(default_max_depth));
            return Ok(TaskListRunOptions::new(task_options)
                .with_failure_control(list_options.failure_control)
                .with_timeout_control(list_options.timeout_control));
        }
    }
    resolve_task_run_options(run_options, default_max_depth).map(TaskListRunOptions::new)
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<PyTaskConnection>()?;
    module.add_class::<PyHostTaskResult>()?;
    module.add_class::<PyIdempotencyMode>()?;
    module.add_class::<PyTaskMessageLevel>()?;
    module.add_class::<PyTaskFailureKind>()?;
    module.add_class::<PyTaskMessage>()?;
    module.add_class::<PySessionVerificationConfig>()?;
    module.add_class::<PyIdempotencyCheckResult>()?;
    module.add_class::<PyTaskDefinition>()?;
    module.add_class::<PyTasks>()?;
    module.add_class::<PyTaskConnectionResolver>()?;
    module.add_class::<PyTaskRunOptions>()?;
    module.add_class::<PySubtaskContinuation>()?;
    module.add_class::<PyTaskListFailureControl>()?;
    module.add_class::<PyTaskListTimeoutControl>()?;
    module.add_class::<PyTaskListRunOptions>()?;
    module.add_class::<PyTaskResults>()?;
    module.add_class::<PyResultOutcome>()?;
    module.add_class::<PyResultScope>()?;
    module.add_class::<PyRunResults>()?;
    module.add("RunError", module.py().get_type::<RunError>())?;
    module.add_function(wrap_pyfunction!(validate_registered_task_id, module)?)?;
    module.add_function(wrap_pyfunction!(validate_registered_task_version, module)?)?;
    Ok(())
}

#[pyfunction(name = "_validate_task_id")]
/// Validate an explicit task registration ID with the Rust core contract.
fn validate_registered_task_id(task_id: &str) -> PyResult<()> {
    validate_explicit_task_id(task_id).map_err(|error| PyValueError::new_err(error.to_string()))
}

#[pyfunction(name = "_validate_task_version")]
/// Validate a task registration version with the Rust core semver parser.
fn validate_registered_task_version(version: &str) -> PyResult<()> {
    validate_task_version(version).map_err(|error| PyValueError::new_err(error.to_string()))
}

pub(crate) fn python_result_to_host_task_result(obj: Bound<'_, PyAny>) -> PyResult<HostTaskResult> {
    let value = normalize_python_json_payload(&obj, "invalid python task result")?;
    host_task_result_from_payload(&value)
}

pub(crate) fn python_result_to_task_results(obj: Bound<'_, PyAny>) -> PyResult<TaskResults> {
    let value = normalize_python_task_results_payload(&obj)?;
    json_to_task_results(&value)
}

fn python_result_to_idempotency_check(obj: Bound<'_, PyAny>) -> PyResult<IdempotencyCheck> {
    let result = obj.extract::<PyRef<'_, PyIdempotencyCheckResult>>()?;
    Ok(result.inner.clone())
}

fn host_task_result_from_payload(value: &Value) -> PyResult<HostTaskResult> {
    if let Some(outcome) = value.get("outcome") {
        return host_task_result_from_payload(outcome);
    }

    let result_value = if let Some(passed) = value.get("passed").or_else(|| value.get("Passed")) {
        let mut tagged = passed.clone();
        tagged["status"] = Value::String("passed".to_string());
        tagged
    } else if let Some(passed_with_warnings) = value
        .get("passed_with_warnings")
        .or_else(|| value.get("PassedWithWarnings"))
    {
        let mut tagged = passed_with_warnings.clone();
        tagged["status"] = Value::String("passed_with_warnings".to_string());
        tagged
    } else if let Some(failed) = value.get("failed").or_else(|| value.get("Failed")) {
        let mut tagged = failed.clone();
        tagged["status"] = Value::String("failed".to_string());
        tagged
    } else if let Some(skipped) = value.get("skipped").or_else(|| value.get("Skipped")) {
        let mut tagged = skipped.clone();
        tagged["status"] = Value::String("skipped".to_string());
        tagged
    } else {
        value.clone()
    };

    let status = result_value
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| PyValueError::new_err("python task result is missing 'status'"))?;

    match status {
        "passed" => Ok(HostTaskResult::passed(json_to_task_success(&result_value)?)),
        "passed_with_warnings" => Ok(HostTaskResult::passed_with_warnings(json_to_task_success(
            &result_value,
        )?)),
        "failed" => Ok(HostTaskResult::failed(json_to_task_failure(&result_value)?)),
        "skipped" => Ok(HostTaskResult::skipped_with_detail(json_to_task_skip(
            &result_value,
        ))),
        other => Err(PyValueError::new_err(format!(
            "unsupported python task result status '{other}'"
        ))),
    }
}

fn json_to_task_success(value: &Value) -> PyResult<TaskSuccess> {
    let mut success = TaskSuccess::new();

    if let Some(result) = value.get("result") {
        success = success.with_result(result.clone());
    }
    if let Some(changed) = value.get("changed").and_then(Value::as_bool) {
        success = success.with_changed(changed);
    }
    if let Some(diff) = value.get("diff").and_then(Value::as_str) {
        success = success.with_diff(diff);
    }
    if let Some(summary) = value.get("summary").and_then(Value::as_str) {
        success = success.with_summary(summary);
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            if let Some(warning) = warning.as_str() {
                success = success.with_warning(warning);
            }
        }
    }
    if let Some(messages) = value.get("messages").and_then(Value::as_array) {
        for message in messages {
            success = success.with_message(json_to_task_message(message)?);
        }
    }
    if let Some(metadata) = value.get("metadata") {
        success = success.with_metadata(metadata.clone());
    }

    Ok(success)
}

fn json_to_task_failure(value: &Value) -> PyResult<TaskFailure> {
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(|| PyValueError::new_err("failed task result is missing 'message'"))?;
    let mut failure = TaskFailure::capture(message.to_string());

    if let Some(kind) = value.get("kind").and_then(Value::as_str) {
        failure = failure.with_kind(parse_failure_kind(kind)?);
    } else {
        failure = failure.with_kind(TaskFailureKind::External);
    }
    if let Some(retryable) = value.get("retryable").and_then(Value::as_bool) {
        failure = failure.with_retryable(retryable);
    }
    if let Some(details) = value.get("details") {
        failure = failure.with_details(details.clone());
    }
    if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            if let Some(warning) = warning.as_str() {
                failure = failure.with_warning(warning);
            }
        }
    }
    if let Some(messages) = value.get("messages").and_then(Value::as_array) {
        for message in messages {
            failure = failure.with_message(json_to_task_message(message)?);
        }
    }

    Ok(failure)
}

fn json_to_task_skip(value: &Value) -> TaskSkip {
    let mut skip = TaskSkip::new();
    if let Some(reason) = value.get("reason").and_then(Value::as_str) {
        skip = skip.with_reason(reason);
    }
    if let Some(message) = value.get("message").and_then(Value::as_str) {
        skip = skip.with_message(message);
    }
    skip
}

fn json_to_task_message(value: &Value) -> PyResult<TaskMessage> {
    let level = value
        .get("level")
        .and_then(Value::as_str)
        .ok_or_else(|| PyValueError::new_err("task message is missing 'level'"))?;
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| PyValueError::new_err("task message is missing 'text'"))?;

    let mut message = TaskMessage::new(parse_message_level(level)?, text);

    if let Some(code) = value.get("code").and_then(Value::as_str) {
        message = message.with_code(code);
    }
    if let Some(timestamp) = value.get("timestamp").and_then(Value::as_str) {
        let parsed = humantime::parse_rfc3339(timestamp).map_err(|err| {
            PyValueError::new_err(format!(
                "invalid task message timestamp '{timestamp}': {err}"
            ))
        })?;
        message = message.with_timestamp(parsed);
    }

    Ok(message)
}

fn parse_message_level(level: &str) -> PyResult<MessageLevel> {
    match level {
        "info" | "Info" => Ok(MessageLevel::Info),
        "warning" | "warn" | "Warning" | "Warn" => Ok(MessageLevel::Warning),
        "error" | "Error" => Ok(MessageLevel::Error),
        "debug" | "Debug" => Ok(MessageLevel::Debug),
        other => Err(PyValueError::new_err(format!(
            "unsupported task message level '{other}'"
        ))),
    }
}

fn parse_failure_kind(kind: &str) -> PyResult<TaskFailureKind> {
    match kind {
        "connection" | "Connection" => Ok(TaskFailureKind::Connection),
        "authentication" | "Authentication" => Ok(TaskFailureKind::Authentication),
        "validation" | "Validation" => Ok(TaskFailureKind::Validation),
        "timeout" | "Timeout" => Ok(TaskFailureKind::Timeout),
        "command" | "Command" => Ok(TaskFailureKind::Command),
        "unsupported" | "Unsupported" => Ok(TaskFailureKind::Unsupported),
        "internal" | "Internal" => Ok(TaskFailureKind::Internal),
        "external" | "External" => Ok(TaskFailureKind::External),
        other => Err(PyValueError::new_err(format!(
            "unsupported task failure kind '{other}'"
        ))),
    }
}

fn host_task_result_to_json(result: &HostTaskResult) -> Value {
    serde_json::to_value(result).expect("host task result should serialize")
}

fn normalize_task_results_json(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };

    let mut normalized = object.clone();

    if let Some(hosts) = object.get("hosts").and_then(Value::as_object) {
        let normalized_hosts = hosts
            .iter()
            .map(|(hostname, result)| {
                let normalized_result = host_task_result_from_payload(result).map(|host_result| {
                    let mut normalized_result = host_task_result_to_json(&host_result);
                    let payload = normalized_result["outcome"]
                        .as_object()
                        .and_then(|outcome| outcome.values().next())
                        .cloned()
                        .expect("serialized host outcome has one variant");
                    normalized_result["outcome"] = json!({host_result.status(): payload});
                    if let Some(execution_metadata) = result
                        .get("execution_metadata")
                        .or_else(|| result.get("execution_metadata_raw"))
                    {
                        normalized_result["execution_metadata"] = execution_metadata.clone();
                    }
                    normalized_result
                });
                (
                    hostname.clone(),
                    normalized_result.unwrap_or_else(|_| result.clone()),
                )
            })
            .collect::<serde_json::Map<String, Value>>();
        normalized.insert("hosts".to_string(), Value::Object(normalized_hosts));
    }

    if let Some(sub_tasks) = object.get("sub_tasks").and_then(Value::as_object) {
        let normalized_sub_tasks = sub_tasks
            .iter()
            .map(|(task_name, sub_results)| {
                (task_name.clone(), normalize_task_results_json(sub_results))
            })
            .collect::<serde_json::Map<String, Value>>();
        normalized.insert("sub_tasks".to_string(), Value::Object(normalized_sub_tasks));
    }

    Value::Object(normalized)
}

fn task_results_summary_to_json(summary: &TaskResultsSummary) -> Value {
    let sub_tasks = summary
        .sub_tasks()
        .iter()
        .map(|(task_name, sub_summary)| {
            (
                task_name.to_string(),
                task_results_summary_to_json(sub_summary),
            )
        })
        .collect::<serde_json::Map<String, Value>>();

    json!({
        "task_name": summary.task_name(),
        "hosts": {
            "passed": summary.hosts().passed(),
            "failed": summary.hosts().failed(),
            "skipped": summary.hosts().skipped(),
            "total": summary.hosts().total(),
        },
        "duration_ms": summary.duration_ms(),
        "duration": summary.duration_display(),
        "sub_tasks": Value::Object(sub_tasks),
    })
}

fn task_definition_to_json(task_definition: &TaskDefinition) -> Value {
    task_to_json(task_definition.as_task())
}

fn task_to_json(task: &dyn Task) -> Value {
    let mut value = json!({
        "name": task.name(),
        "connection_plugin_name": task.connection_plugin_name(),
        "processors": task.processor_names(),
        "retry": retry_config_to_json(task.retry_config()),
        "session_verification": session_verification_config_to_json(task.session_verification_config()),
        "options": task.options(),
        "supports_dry_run": task.supports_dry_run(),
        "idempotency": PyIdempotencyMode::from(task.idempotency_mode()).value_str(),
        "sub_tasks": task.sub_tasks().into_iter().map(|sub_task| task_to_json(sub_task.as_ref())).collect::<Vec<_>>(),
    });
    if let Some(timeout) = task.task_timeout() {
        value["task_timeout"] = json!(timeout.as_secs_f64());
    }
    value
}

fn retry_config_to_json(retry_config: Option<&TaskRetryConfig>) -> Value {
    match retry_config {
        Some(retry_config) => {
            serde_json::to_value(retry_config).expect("retry config should serialize")
        }
        None => Value::Null,
    }
}

fn session_verification_config_to_json(
    session_verification_config: Option<&SessionVerificationConfig>,
) -> Value {
    match session_verification_config {
        Some(session_verification_config) => serde_json::to_value(session_verification_config)
            .expect("session verification config should serialize"),
        None => Value::Null,
    }
}

fn run_task_definition_on_hosts(
    task_definition: &TaskDefinition,
    hosts: &Hosts,
    connection_resolver: Option<Arc<dyn TaskConnectionResolver>>,
    run_options: TaskRunOptions,
) -> Result<TaskResults, ::genja_core::GenjaError> {
    let future = async {
        let started_at = SystemTime::now();
        let mut results = TaskResults::new(task_definition.name()).with_started_at(started_at);
        task_definition.process_task_start(&mut results)?;

        for (host_id, host) in hosts.iter() {
            let mut host_results = TaskResults::new(task_definition.name());
            task_definition
                .start_with_connection_resolver_and_options(
                    host_id.as_str(),
                    host,
                    &mut host_results,
                    connection_resolver.as_deref(),
                    run_options,
                )
                .await?;
            results.merge(host_results);
        }

        let finished_at = SystemTime::now();
        let duration_ns = finished_at
            .duration_since(started_at)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        results = results
            .with_finished_at(finished_at)
            .with_duration_ns(duration_ns);
        task_definition.process_task_finish(&mut results)?;
        Ok(results)
    };

    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| handle.block_on(future))
    } else {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| {
                ::genja_core::GenjaError::Message(format!("failed to build async runtime: {err}"))
            })?;
        runtime.block_on(future)
    }
}

fn extract_python_task_spec(py_task_class: Bound<'_, PyAny>) -> PyResult<PythonTaskSpec> {
    let class_dict = py_task_class.getattr("__dict__")?;
    let has_dry_run = class_dict.contains("dry_run")?;
    let has_dry_run_async = class_dict.contains("dry_run_async")?;
    let execution_mode = match (
        class_dict.contains("start")?,
        class_dict.contains("start_async")?,
    ) {
        (true, false) => PythonTaskExecutionMode::Blocking,
        (false, true) => PythonTaskExecutionMode::Async,
        (true, true) | (false, false) => {
            return Err(PyValueError::new_err(
                "python task class must define exactly one of 'start' or 'start_async'",
            ));
        }
    };
    let info_obj = class_dict
        .call_method1("get", ("__genja_task_info__",))?
        .extract::<Option<Py<PyAny>>>()?
        .map(|value| value.bind(py_task_class.py()).clone())
        .ok_or_else(|| PyValueError::new_err("python task class is missing __genja_task_info__"))?;
    let info: Bound<'_, PyDict> = info_obj.cast_into()?;

    let name: String = info
        .get_item("name")?
        .ok_or_else(|| PyValueError::new_err("python task metadata is missing 'name'"))?
        .extract()?;
    if name.trim().is_empty() {
        return Err(PyValueError::new_err(
            "python task metadata field 'name' must not be empty",
        ));
    }
    let connection_plugin_name = if let Some(value) = info.get_item("connection_plugin_name")? {
        if value.is_none() {
            None
        } else {
            let connection_plugin_name: String = value.extract()?;
            if connection_plugin_name.trim().is_empty() {
                return Err(PyValueError::new_err(
                    "python task metadata field 'connection_plugin_name' must not be empty",
                ));
            }
            Some(connection_plugin_name)
        }
    } else {
        None
    };
    let processor_names = if let Some(processors) = info.get_item("processors")? {
        processors.extract::<Vec<String>>()?
    } else {
        Vec::new()
    };
    reject_misplaced_retry_metadata(&info)?;
    let retry_config = extract_retry_config_from_metadata(&info)?;
    let task_timeout = match info.get_item("task_timeout")? {
        Some(value) if !value.is_none() => Some(extract_task_timeout_seconds(&value)?),
        _ => None,
    };
    let session_verification_config = extract_session_verification_config_from_metadata(
        &info,
        connection_plugin_name.as_deref(),
    )?;

    let supports_dry_run = if let Some(value) = info.get_item("supports_dry_run")? {
        if value.is_none() {
            false
        } else {
            value.extract::<bool>()?
        }
    } else {
        false
    };
    if supports_dry_run {
        match (execution_mode, has_dry_run, has_dry_run_async) {
            (PythonTaskExecutionMode::Blocking, true, false) => {}
            (PythonTaskExecutionMode::Async, false, true) => {}
            (PythonTaskExecutionMode::Blocking, false, _) => {
                return Err(PyValueError::new_err(
                    "supports_dry_run=True requires 'dry_run' for sync Python tasks",
                ));
            }
            (PythonTaskExecutionMode::Async, _, false) => {
                return Err(PyValueError::new_err(
                    "supports_dry_run=True requires 'dry_run_async' for async Python tasks",
                ));
            }
            (PythonTaskExecutionMode::Blocking, _, true) => {
                return Err(PyValueError::new_err(
                    "supports_dry_run=True requires sync Python tasks to define 'dry_run', not 'dry_run_async'",
                ));
            }
            (PythonTaskExecutionMode::Async, true, _) => {
                return Err(PyValueError::new_err(
                    "supports_dry_run=True requires async Python tasks to define 'dry_run_async', not 'dry_run'",
                ));
            }
        }
    }
    let idempotency_mode = if let Some(value) = info.get_item("idempotency")? {
        if value.is_none() {
            IdempotencyMode::Disabled
        } else {
            let py_mode = value.extract::<PyRef<'_, PyIdempotencyMode>>()?;
            (*py_mode).into()
        }
    } else {
        IdempotencyMode::Disabled
    };
    if !matches!(idempotency_mode, IdempotencyMode::Disabled) {
        let has_check = class_dict.contains("check")?;
        let has_check_async = class_dict.contains("check_async")?;
        match (execution_mode, has_check, has_check_async) {
            (PythonTaskExecutionMode::Blocking, true, false) => {}
            (PythonTaskExecutionMode::Async, false, true) => {}
            (PythonTaskExecutionMode::Blocking, false, _) => {
                return Err(PyValueError::new_err(
                    "idempotency requires 'check' for sync Python tasks",
                ));
            }
            (PythonTaskExecutionMode::Async, _, false) => {
                return Err(PyValueError::new_err(
                    "idempotency requires 'check_async' for async Python tasks",
                ));
            }
            (PythonTaskExecutionMode::Blocking, _, true) => {
                return Err(PyValueError::new_err(
                    "idempotency requires sync Python tasks to define 'check', not 'check_async'",
                ));
            }
            (PythonTaskExecutionMode::Async, true, _) => {
                return Err(PyValueError::new_err(
                    "idempotency requires async Python tasks to define 'check_async', not 'check'",
                ));
            }
        }
    }

    let options = if let Some(options) = info.get_item("options")? {
        if options.is_none() {
            None
        } else {
            Some(py_any_to_json_value(&options)?)
        }
    } else {
        None
    };

    let mut sub_tasks = Vec::new();
    if let Some(py_sub_tasks) = info.get_item("sub_tasks")?
        && !py_sub_tasks.is_none()
    {
        for sub_task in py_sub_tasks.try_iter()? {
            sub_tasks.push(extract_python_task_spec(sub_task?)?);
        }
    }

    Ok(PythonTaskSpec {
        name,
        connection_plugin_name,
        processor_names,
        retry_config,
        task_timeout,
        session_verification_config,
        options,
        supports_dry_run,
        idempotency_mode,
        py_task_class: Arc::new(py_task_class.unbind()),
        execution_mode,
        sub_tasks,
    })
}

fn task_from_spec(spec: &PythonTaskSpec) -> PythonBackedTask {
    task_from_spec_with_loop(spec, None)
}

fn task_from_spec_with_loop(
    spec: &PythonTaskSpec,
    event_loop: Option<Arc<Py<PyAny>>>,
) -> PythonBackedTask {
    PythonBackedTask {
        spec: spec.clone(),
        sub_tasks: spec
            .sub_tasks
            .iter()
            .map(|sub| Arc::new(task_from_spec_with_loop(sub, event_loop.clone())) as Arc<dyn Task>)
            .collect(),
        async_loop: event_loop,
    }
}

fn task_definition_from_spec(spec: &PythonTaskSpec) -> TaskDefinition {
    TaskDefinition::new(task_from_spec(spec))
}

fn task_definition_from_root_spec(spec: &PythonTaskSpec, recovery_root: bool) -> TaskDefinition {
    let definition = task_definition_from_spec(spec);
    if recovery_root {
        definition.with_recovery_root()
    } else {
        definition
    }
}

fn python_task_spec_to_json(spec: &PythonTaskSpec) -> Value {
    let mut value = json!({
        "name": spec.name,
        "connection_plugin_name": spec.connection_plugin_name,
        "processors": spec.processor_names,
        "retry": retry_config_to_json(spec.retry_config.as_ref()),
        "session_verification": session_verification_config_to_json(spec.session_verification_config.as_ref()),
        "options": spec.options,
        "supports_dry_run": spec.supports_dry_run,
        "idempotency": PyIdempotencyMode::from(spec.idempotency_mode).value_str(),
        "sub_tasks": spec.sub_tasks.iter().map(python_task_spec_to_json).collect::<Vec<_>>(),
    });
    if let Some(timeout) = spec.task_timeout {
        value["task_timeout"] = json!(timeout.as_secs_f64());
    }
    value
}

fn python_task_spec_to_py_dict<'py>(
    py: Python<'py>,
    spec: &PythonTaskSpec,
) -> PyResult<Bound<'py, PyDict>> {
    let task = PyDict::new(py);
    task.set_item("name", &spec.name)?;
    match &spec.connection_plugin_name {
        Some(connection_plugin_name) => {
            task.set_item("connection_plugin_name", connection_plugin_name)?
        }
        None => task.set_item("connection_plugin_name", py.None())?,
    }
    task.set_item("processors", &spec.processor_names)?;
    task.set_item(
        "retry",
        retry_config_to_py_object(py, spec.retry_config.as_ref())?,
    )?;
    if let Some(timeout) = spec.task_timeout {
        task.set_item("task_timeout", timeout.as_secs_f64())?;
    }
    task.set_item(
        "session_verification",
        session_verification_config_to_py_object(py, spec.session_verification_config.as_ref())?,
    )?;
    task.set_item("supports_dry_run", spec.supports_dry_run)?;
    task.set_item(
        "idempotency",
        PyIdempotencyMode::task_model_value(py, spec.idempotency_mode)?,
    )?;
    if let Some(options) = spec.options.as_ref() {
        task.set_item("options", json_value_to_py(py, options)?)?;
    } else {
        task.set_item("options", py.None())?;
    }
    task.set_item(
        "sub_tasks",
        spec.sub_tasks
            .iter()
            .map(|sub_task| python_task_spec_to_py_dict(py, sub_task))
            .collect::<PyResult<Vec<_>>>()?,
    )?;
    Ok(task)
}

fn retry_config_to_py_object(
    py: Python<'_>,
    retry_config: Option<&TaskRetryConfig>,
) -> PyResult<Py<PyAny>> {
    let value = retry_config_to_json(retry_config);
    json_value_to_py(py, &value)
}

fn session_verification_config_to_py_object(
    py: Python<'_>,
    session_verification_config: Option<&SessionVerificationConfig>,
) -> PyResult<Py<PyAny>> {
    match session_verification_config {
        Some(session_verification_config) => Py::new(
            py,
            PySessionVerificationConfig::from(*session_verification_config),
        )
        .map(|config| config.into_any()),
        None => Ok(py.None()),
    }
}

fn reject_misplaced_retry_metadata(info: &Bound<'_, PyDict>) -> PyResult<()> {
    if info.contains("allow_retries")? {
        return Err(PyValueError::new_err(
            "python task metadata field 'allow_retries'; did you mean retry['allow']?",
        ));
    }
    if info.contains("max_task_attempts")? {
        return Err(PyValueError::new_err(
            "python task metadata field 'max_task_attempts'; did you mean retry['max_attempts']?",
        ));
    }
    if info.contains("delay_ms")? {
        return Err(PyValueError::new_err(
            "python task metadata field 'delay_ms'; did you mean retry['delay_ms']?",
        ));
    }
    Ok(())
}

fn extract_integer_argument(
    value: &Bound<'_, PyAny>,
    field_name: &str,
    expected: &str,
) -> PyResult<i128> {
    if value.is_instance_of::<PyBool>() {
        return Err(PyValueError::new_err(format!(
            "{field_name} must be {expected}"
        )));
    }
    value
        .extract::<i128>()
        .map_err(|_| PyValueError::new_err(format!("{field_name} must be {expected}")))
}

fn extract_max_attempts_argument(value: &Bound<'_, PyAny>) -> PyResult<i128> {
    extract_integer_argument(value, "max_attempts", "an integer")
}

fn extract_delay_ms_argument(value: &Bound<'_, PyAny>) -> PyResult<i128> {
    extract_integer_argument(value, "delay_ms", "an integer")
}

fn extract_session_verification_config_from_metadata(
    info: &Bound<'_, PyDict>,
    connection_plugin_name: Option<&str>,
) -> PyResult<Option<SessionVerificationConfig>> {
    let Some(value) = info.get_item("session_verification")? else {
        return Ok(None);
    };
    if value.is_none() {
        return Ok(None);
    }
    let config = value
        .extract::<PyRef<'_, PySessionVerificationConfig>>()
        .map_err(|_| {
            PyValueError::new_err(
                "python task metadata field 'session_verification' must be SessionVerificationConfig or None",
            )
        })?;
    if connection_plugin_name.is_none() {
        return Err(PyValueError::new_err(
            "python task metadata field 'session_verification' requires 'connection_plugin_name'",
        ));
    }
    Ok(Some(config.inner))
}

fn extract_retry_config_from_metadata(
    info: &Bound<'_, PyDict>,
) -> PyResult<Option<TaskRetryConfig>> {
    let Some(retry) = info.get_item("retry")? else {
        return Ok(None);
    };
    if retry.is_none() {
        return Ok(None);
    }
    let retry = retry.cast::<PyDict>().map_err(|_| {
        PyValueError::new_err("python task metadata field 'retry' must be a dict or None")
    })?;

    let allow = if let Some(value) = retry.get_item("allow")? {
        if value.is_none() {
            None
        } else {
            Some(value.extract::<bool>()?)
        }
    } else {
        None
    };
    let max_attempts = if let Some(value) = retry.get_item("max_attempts")? {
        if value.is_none() {
            None
        } else {
            if value.is_instance_of::<pyo3::types::PyBool>() {
                return Err(PyValueError::new_err(
                    "python task metadata field 'retry.max_attempts' must be an integer",
                ));
            }
            let max_attempts = value.extract::<isize>()?;
            if max_attempts < 1 {
                return Err(PyValueError::new_err(
                    "python task metadata field 'retry.max_attempts' must be at least 1",
                ));
            }
            Some(max_attempts as usize)
        }
    } else {
        None
    };
    let delay_ms = if let Some(value) = retry.get_item("delay_ms")? {
        if value.is_none() {
            None
        } else {
            if value.is_instance_of::<pyo3::types::PyBool>() {
                return Err(PyValueError::new_err(
                    "python task metadata field 'retry.delay_ms' must be an integer",
                ));
            }
            let delay_ms = value.extract::<i128>()?;
            if delay_ms < 0 {
                return Err(PyValueError::new_err(
                    "python task metadata field 'retry.delay_ms' must be at least 0",
                ));
            }
            Some(delay_ms as u64)
        }
    } else {
        None
    };

    let policy = retry
        .get_item("policy")?
        .filter(|value| !value.is_none())
        .map(|value| value.extract::<String>())
        .transpose()?;
    let factor = retry
        .get_item("factor")?
        .filter(|value| !value.is_none())
        .map(|value| value.extract::<u32>())
        .transpose()?;
    let max_delay_ms = retry
        .get_item("max_delay_ms")?
        .filter(|value| !value.is_none())
        .map(|value| value.extract::<u64>())
        .transpose()?;

    if allow.is_some()
        || max_attempts.is_some()
        || delay_ms.is_some()
        || policy.is_some()
        || factor.is_some()
        || max_delay_ms.is_some()
    {
        let config = serde_json::from_value::<TaskRetryConfig>(json!({
            "allow": allow,
            "max_attempts": max_attempts,
            "delay_ms": delay_ms,
            "policy": policy,
            "factor": factor,
            "max_delay_ms": max_delay_ms,
        }))
        .map_err(|error| {
            PyValueError::new_err(format!("invalid python task retry metadata: {error}"))
        })?;
        Ok(Some(config))
    } else {
        Ok(None)
    }
}

fn build_python_task_runtime_context(
    py: Python<'_>,
    current_depth: usize,
    max_depth: Option<usize>,
    current_attempt: usize,
    dry_run: bool,
    connection: Option<Py<PyAny>>,
) -> PyResult<Py<PyAny>> {
    let context = PyDict::new(py);
    context.set_item("current_depth", current_depth)?;
    context.set_item("current_attempt", current_attempt)?;
    context.set_item("dry_run", dry_run)?;
    if let Some(max_depth) = max_depth {
        context.set_item("max_depth", max_depth)?;
    } else {
        context.set_item("max_depth", py.None())?;
    }
    match connection {
        Some(connection) => context.set_item("connection", connection.bind(py))?,
        None => context.set_item("connection", py.None())?,
    }
    build_python_task_model(py, "TaskRuntimeContext", context)
}

fn build_python_task_model<'py>(
    py: Python<'py>,
    class_name: &str,
    kwargs: Bound<'py, PyDict>,
) -> PyResult<Py<PyAny>> {
    let task_module = PyModule::import(py, "genja.task")?;
    let class = task_module.getattr(class_name)?;
    Ok(class.call((), Some(&kwargs))?.unbind())
}

pub(crate) fn host_to_py_dict<'py>(py: Python<'py>, host: &Host) -> PyResult<Bound<'py, PyDict>> {
    let payload = PyDict::new(py);
    payload.set_item("hostname", host.hostname())?;
    payload.set_item("port", host.port())?;
    payload.set_item("username", host.username())?;
    payload.set_item("password", host.password())?;
    payload.set_item("platform", host.platform())?;

    if let Some(data) = host.data() {
        payload.set_item("data", json_value_to_py(py, data)?)?;
    } else {
        payload.set_item("data", py.None())?;
    }

    Ok(payload)
}

pub(crate) fn hosts_to_py_dict(py: Python<'_>, hosts: &Hosts) -> PyResult<Py<PyAny>> {
    let payload = PyDict::new(py);
    for (host_id, host) in hosts.iter() {
        payload.set_item(host_id.as_str(), host_to_py_dict(py, host)?)?;
    }
    Ok(payload.into_any().unbind())
}

pub(crate) fn python_host_to_rust_host(obj: Bound<'_, PyAny>) -> PyResult<Host> {
    let normalized = if obj.hasattr("model_dump")? {
        obj.call_method(
            "model_dump",
            (),
            Some(&PyDict::from_sequence(
                &[("mode", "json")].into_pyobject(obj.py())?,
            )?),
        )?
    } else if obj.hasattr("to_dict")? {
        obj.call_method0("to_dict")?
    } else {
        obj
    };

    let json_module = PyModule::import(normalized.py(), "json")?;
    let dumped: String = json_module
        .call_method1("dumps", (normalized,))?
        .extract()?;
    serde_json::from_str(&dumped)
        .map_err(|err| PyValueError::new_err(format!("invalid host payload: {err}")))
}

pub(crate) fn python_hosts_to_rust_hosts(obj: Bound<'_, PyAny>) -> PyResult<Hosts> {
    let dict = obj.cast::<PyDict>().map_err(|_| {
        PyValueError::new_err("hosts must be a dict mapping host id to host payload")
    })?;

    let mut hosts = Hosts::new();
    for (host_id, host_obj) in dict.iter() {
        let host_id: String = host_id.extract()?;
        let host = python_host_to_rust_host(host_obj)?;
        hosts.add_host(host_id, host);
    }
    Ok(hosts)
}

fn python_task_error(err: PyErr) -> TaskError {
    TaskError::new(std::io::Error::other(err.to_string()))
}

struct RuntimeTaskWrapper {
    inner: Arc<dyn Task>,
}

impl TaskInfo for RuntimeTaskWrapper {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn connection_plugin_name(&self) -> Option<&str> {
        self.inner.connection_plugin_name()
    }

    fn get_connection_key(&self, hostname: &str) -> Option<ConnectionKey> {
        self.inner.get_connection_key(hostname)
    }

    fn processor_names(&self) -> Vec<&str> {
        self.inner.processor_names()
    }

    fn options(&self) -> Option<&Value> {
        self.inner.options()
    }

    fn retry_config(&self) -> Option<&TaskRetryConfig> {
        self.inner.retry_config()
    }

    fn task_timeout(&self) -> Option<Duration> {
        self.inner.task_timeout()
    }

    fn supports_dry_run(&self) -> bool {
        self.inner.supports_dry_run()
    }

    fn idempotency_mode(&self) -> IdempotencyMode {
        self.inner.idempotency_mode()
    }
}

#[async_trait]
impl Task for RuntimeTaskWrapper {
    fn start(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.inner.start(host, context)
    }

    async fn start_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.inner.start_async(host, context).await
    }

    fn dry_run(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.inner.dry_run(host, context)
    }

    async fn dry_run_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.inner.dry_run_async(host, context).await
    }

    fn check(
        &self,
        host: &Host,
        context: &::genja_core::task::BlockingTaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        self.inner.check(host, context)
    }

    async fn check_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<IdempotencyCheck, TaskError> {
        self.inner.check_async(host, context).await
    }

    fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
        self.inner.sub_tasks()
    }

    fn execution_mode(&self) -> TaskExecutionMode {
        self.inner.execution_mode()
    }
}

pub(crate) fn py_any_to_json_value(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    normalize_python_json_payload(obj, "invalid json payload")
}

fn normalize_python_json_payload(obj: &Bound<'_, PyAny>, error_prefix: &str) -> PyResult<Value> {
    let normalized = if obj.hasattr("model_dump")? {
        obj.call_method(
            "model_dump",
            (),
            Some(&PyDict::from_sequence(
                &[("mode", "json")].into_pyobject(obj.py())?,
            )?),
        )?
    } else if obj.hasattr("to_dict")? {
        obj.call_method0("to_dict")?
    } else {
        obj.clone()
    };

    let json_module = PyModule::import(obj.py(), "json")?;
    let dumped: String = json_module
        .call_method1("dumps", (normalized,))?
        .extract()?;
    serde_json::from_str(&dumped)
        .map_err(|err| PyValueError::new_err(format!("{error_prefix}: {err}")))
}

fn normalize_python_task_results_payload(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    if obj.hasattr("task_name")? && obj.hasattr("host_summary")? && obj.hasattr("task_summary")? {
        let kwargs = PyDict::new(obj.py());
        kwargs.set_item("raw", true)?;
        let raw_payload = obj.call_method("to_dict", (), Some(&kwargs))?;
        return normalize_python_json_payload(&raw_payload, "invalid python task results");
    }

    normalize_python_json_payload(obj, "invalid python task results")
}

pub(crate) fn json_value_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let dumped = serde_json::to_string(value)
        .map_err(|err| PyValueError::new_err(format!("failed to serialize value: {err}")))?;
    let json_module = PyModule::import(py, "json")?;
    Ok(json_module.call_method1("loads", (dumped,))?.unbind())
}

fn json_to_task_results(value: &Value) -> PyResult<TaskResults> {
    let task_name = value
        .get("task_name")
        .and_then(Value::as_str)
        .ok_or_else(|| PyValueError::new_err("task results payload is missing 'task_name'"))?;
    let mut results = TaskResults::new(task_name);

    if let Some(summary) = value.get("summary").and_then(Value::as_str) {
        results = results.with_summary(summary);
    }
    if let Some(started_at) = value.get("started_at").and_then(Value::as_str) {
        let parsed = humantime::parse_rfc3339(started_at).map_err(|err| {
            PyValueError::new_err(format!(
                "invalid task results started_at '{started_at}': {err}"
            ))
        })?;
        results = results.with_started_at(parsed);
    }
    if let Some(finished_at) = value.get("finished_at").and_then(Value::as_str) {
        let parsed = humantime::parse_rfc3339(finished_at).map_err(|err| {
            PyValueError::new_err(format!(
                "invalid task results finished_at '{finished_at}': {err}"
            ))
        })?;
        results = results.with_finished_at(parsed);
    }
    if let Some(duration_ns) = value.get("duration_ns").and_then(Value::as_u64) {
        results = results.with_duration_ns(duration_ns as u128);
    } else if let Some(duration_ms) = value.get("duration_ms").and_then(Value::as_u64) {
        results = results.with_duration_ms(duration_ms as u128);
    }

    if let Some(hosts) = value.get("hosts").and_then(Value::as_object) {
        for (hostname, result) in hosts {
            results.insert_host_result(hostname, host_task_result_from_payload(result)?);
        }
    }

    if let Some(sub_tasks) = value.get("sub_tasks").and_then(Value::as_object) {
        for (task_name, sub_results) in sub_tasks {
            results.insert_sub_task(task_name, json_to_task_results(sub_results)?);
        }
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::genja_core::task::{MessageLevel, TaskFailure, TaskFailureKind};
    use pyo3::types::PyModule;
    use pyo3::types::PyTuple;

    fn init_python() {
        crate::init_embedded_python_with_modules(
            &["tests.fixtures.task_definitions"],
            &["genja", "genja.task"],
        );
    }

    fn task_definition_fixture<'py>(py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
        PyModule::import(py, "tests.fixtures.task_definitions")?.getattr(name)
    }

    // Build synthetic task classes for metadata extraction tests. The metadata
    // mirrors the real `@task` decorator defaults, while task methods come from
    // Python fixtures so this helper does not duplicate inline Python source.
    fn make_task_class<'py>(
        py: Python<'py>,
        name: &str,
        connection_plugin_name: Option<&str>,
        sub_tasks: &[Bound<'py, PyAny>],
        execution_mode: PythonTaskExecutionMode,
    ) -> PyResult<Bound<'py, PyAny>> {
        let builtins = PyModule::import(py, "builtins")?;
        let type_fn = builtins.getattr("type")?;
        let object = builtins.getattr("object")?;
        let bases = PyTuple::new(py, [object])?;

        let info = PyDict::new(py);
        info.set_item("name", name)?;
        match connection_plugin_name {
            Some(connection_plugin_name) => {
                info.set_item("connection_plugin_name", connection_plugin_name)?
            }
            None => info.set_item("connection_plugin_name", py.None())?,
        }
        info.set_item("retry", py.None())?;
        info.set_item("task_timeout", py.None())?;
        info.set_item("processors", Vec::<String>::new())?;
        info.set_item("session_verification", py.None())?;
        info.set_item("supports_dry_run", false)?;
        let task_module = PyModule::import(py, "genja.task")?;
        let idempotency_mode = task_module
            .getattr("IdempotencyMode")?
            .getattr("DISABLED")?;
        info.set_item("idempotency", idempotency_mode)?;
        info.set_item("options", py.None())?;
        info.set_item("sub_tasks", sub_tasks)?;

        let attrs = PyDict::new(py);
        attrs.set_item("__genja_task_info__", info)?;
        match execution_mode {
            PythonTaskExecutionMode::Blocking => {
                attrs.set_item("start", task_definition_fixture(py, "passed_start")?)?;
            }
            PythonTaskExecutionMode::Async => {
                attrs.set_item(
                    "start_async",
                    task_definition_fixture(py, "passed_start_async")?,
                )?;
            }
        }

        type_fn.call1((name, bases, attrs))
    }

    #[test]
    fn normalized_results_use_snake_case_and_accept_both_input_shapes() {
        for (lower, rust, payload) in [
            ("passed", "Passed", json!({"summary": "ok"})),
            (
                "passed_with_warnings",
                "PassedWithWarnings",
                json!({"warnings": ["check state"]}),
            ),
            (
                "failed",
                "Failed",
                json!({"message": "original failure", "details": {"connection_close": {"state": "failed", "error": {"message": "close failed"}}}}),
            ),
            ("skipped", "Skipped", json!({"reason": "unavailable"})),
        ] {
            for key in [lower, rust] {
                let host = json!({"outcome": {key: payload.clone()}, "execution_metadata": {"connection": {"attempts": 1}}});
                let input = json!({"task_name": "formats", "hosts": {"router1": host.clone()}, "sub_tasks": {"child": {"task_name": "child", "hosts": {"router1": host}}}});
                let parsed = json_to_task_results(&input).unwrap();
                assert_eq!(parsed.host_result("router1").unwrap().status(), lower);
                assert_eq!(
                    parsed
                        .sub_task("child")
                        .unwrap()
                        .host_result("router1")
                        .unwrap()
                        .status(),
                    lower
                );
                let normalized = normalize_task_results_json(&input);
                for node in [&normalized, &normalized["sub_tasks"]["child"]] {
                    assert!(node["hosts"]["router1"]["outcome"].get(lower).is_some());
                    assert!(node["hosts"]["router1"]["outcome"].get(rust).is_none());
                    assert_eq!(
                        node["hosts"]["router1"]["execution_metadata"],
                        input["hosts"]["router1"]["execution_metadata"]
                    );
                    if lower == "failed" {
                        assert_eq!(
                            node["hosts"]["router1"]["outcome"][lower]["details"],
                            payload["details"]
                        );
                    }
                }
            }
        }
    }

    // Compare only metadata keys so the synthetic Rust-built task classes stay
    // aligned with the real Python decorator without coupling tests to values.
    fn task_metadata_keys(task_class: &Bound<'_, PyAny>) -> Vec<String> {
        let metadata = task_class
            .getattr("__genja_task_info__")
            .expect("task metadata should exist");
        let metadata = metadata
            .cast::<PyDict>()
            .expect("task metadata should be a dict");
        let mut keys = metadata
            .keys()
            .iter()
            .map(|key| {
                key.extract::<String>()
                    .expect("metadata key should be a string")
            })
            .collect::<Vec<_>>();
        keys.sort();
        keys
    }

    #[test]
    fn init_python_imports_real_genja_task_module() {
        init_python();
        Python::attach(|py| {
            let task_module =
                PyModule::import(py, "genja.task").expect("real genja.task should import");

            for name in [
                "Host",
                "IdempotencyMode",
                "TaskRetryConfig",
                "TaskInfo",
                "TaskRuntimeContext",
                "TaskSuccessResult",
                "task",
            ] {
                assert!(
                    task_module.hasattr(name).expect("hasattr should work"),
                    "{name} should be exported from the real genja.task module"
                );
            }
        });
    }

    #[test]
    fn synthetic_task_metadata_matches_real_task_decorator_keys() {
        init_python();
        Python::attach(|py| {
            let synthetic = make_task_class(
                py,
                "backup_config",
                Some("ssh"),
                &[],
                PythonTaskExecutionMode::Blocking,
            )
            .expect("synthetic task class should be created");
            let task_module =
                PyModule::import(py, "genja.task").expect("real genja.task should import");
            let task_decorator = task_module
                .getattr("task")
                .expect("task decorator should exist");
            let real = task_decorator
                .call1(("decorated_backup",))
                .expect("task decorator should build")
                .call1((task_definition_fixture(py, "DecoratedBackup")
                    .expect("decorated class should exist"),))
                .expect("task decorator should apply");

            assert_eq!(task_metadata_keys(&synthetic), task_metadata_keys(&real));
        });
    }

    #[test]
    fn task_run_options_rejects_bool_max_depth() {
        init_python();
        Python::attach(|py| {
            let value = PyBool::new(py, true).to_owned().into_any();
            let err = match PyTaskRunOptions::new(Some(value), false, None, None) {
                Ok(_) => panic!("bool max_depth should fail"),
                Err(err) => err,
            };

            assert_eq!(
                err.to_string(),
                "ValueError: TaskRunOptions(max_depth=...) expected int | None, got bool"
            );
        });
    }

    #[test]
    fn task_run_options_rejects_nested_task_run_options_max_depth() {
        init_python();
        Python::attach(|py| {
            let nested = Py::new(
                py,
                PyTaskRunOptions {
                    max_depth: Some(1),
                    dry_run: false,
                    task_timeout: None,
                    subtask_continuation: SubtaskContinuation::OnParentSuccess,
                },
            )
            .expect("nested run options should build");
            let err = match PyTaskRunOptions::new(
                Some(nested.bind(py).clone().into_any()),
                false,
                None,
                None,
            ) {
                Ok(_) => panic!("nested TaskRunOptions max_depth should fail"),
                Err(err) => err,
            };

            let message = err.to_string();
            assert!(
                message.contains(
                    "TaskRunOptions(max_depth=...) expected int | None, got TaskRunOptions"
                )
            );
            assert!(message.contains(
                "Runner plugins receive run_options as their fifth argument, not max_depth"
            ));
        });
    }

    #[test]
    fn python_result_to_host_task_result_round_trips_success_dict() {
        init_python();
        Python::attach(|py| {
            let result = PyDict::new(py);
            result.set_item("status", "passed").unwrap();
            result.set_item("changed", true).unwrap();
            result.set_item("summary", "backup complete").unwrap();
            result
                .set_item("warnings", vec!["using fallback path"])
                .unwrap();
            result
                .set_item(
                    "messages",
                    vec![
                        json_value_to_py(
                            py,
                            &json!({
                                "level": "info",
                                "text": "backup complete",
                                "code": "BACKUP_DONE",
                                "timestamp": "2026-04-29T12:00:00Z",
                            }),
                        )
                        .unwrap(),
                    ],
                )
                .unwrap();
            result
                .set_item(
                    "metadata",
                    json_value_to_py(py, &json!({"backup_file": "/tmp/router1.cfg"})).unwrap(),
                )
                .unwrap();

            let host_result = python_result_to_host_task_result(result.into_any())
                .expect("success result should convert");
            let data = host_task_result_to_json(&host_result);

            assert!(host_result.is_passed());
            assert!(data["outcome"]["Passed"].is_object());
            assert_eq!(data["outcome"]["Passed"]["changed"], true);
            assert_eq!(data["outcome"]["Passed"]["summary"], "backup complete");
            assert_eq!(
                data["outcome"]["Passed"]["warnings"],
                json!(["using fallback path"])
            );
            assert_eq!(
                data["outcome"]["Passed"]["messages"][0]["code"],
                "BACKUP_DONE"
            );
            assert_eq!(
                data["outcome"]["Passed"]["metadata"]["backup_file"],
                "/tmp/router1.cfg"
            );
        });
    }

    #[test]
    fn python_result_to_host_task_result_round_trips_passed_with_warnings_dict() {
        init_python();
        Python::attach(|py| {
            let result = PyDict::new(py);
            result.set_item("status", "passed_with_warnings").unwrap();
            result.set_item("changed", false).unwrap();
            result
                .set_item("summary", "state appears converged")
                .unwrap();
            result
                .set_item(
                    "warnings",
                    vec!["previous attempt may have skipped finalization"],
                )
                .unwrap();

            let host_result = python_result_to_host_task_result(result.into_any())
                .expect("passed-with-warnings result should convert");
            let data = host_task_result_to_json(&host_result);

            assert!(host_result.is_passed());
            assert_eq!(host_result.status(), "passed_with_warnings");
            assert!(data["outcome"]["PassedWithWarnings"].is_object());
            assert_eq!(
                data["outcome"]["PassedWithWarnings"]["warnings"],
                json!(["previous attempt may have skipped finalization"])
            );
        });
    }

    #[test]
    fn py_idempotency_mode_exposes_stable_values() {
        Python::attach(|py| {
            let mode = Py::new(py, PyIdempotencyMode::CheckAndVerify)
                .expect("mode should convert to python");
            let mode = mode.bind(py).clone().into_any();

            assert_eq!(
                mode.getattr("value")
                    .expect("value should exist")
                    .extract::<String>()
                    .expect("value should be a string"),
                "check_and_verify"
            );
            assert_eq!(
                mode.call_method0("__str__")
                    .expect("__str__ should work")
                    .extract::<String>()
                    .expect("__str__ should return a string"),
                "check_and_verify"
            );
            assert_eq!(
                mode.call_method0("__repr__")
                    .expect("__repr__ should work")
                    .extract::<String>()
                    .expect("__repr__ should return a string"),
                "IdempotencyMode.CHECK_AND_VERIFY"
            );
        });
    }

    #[test]
    fn py_task_message_matches_rust_serialization_shape() {
        Python::attach(|py| {
            let rust_message = TaskMessage::new(MessageLevel::Info, "backup complete".to_string())
                .with_code("BACKUP_DONE".to_string())
                .with_timestamp(UNIX_EPOCH + Duration::from_secs(1_777_461_600));
            let expected = task_message_to_python_json(&rust_message);
            let message = Py::new(py, PyTaskMessage::from(rust_message))
                .expect("message should convert to python");
            let message = message.bind(py);

            for field in ["level", "text", "code", "timestamp"] {
                assert!(
                    message.hasattr(field).expect("hasattr should work"),
                    "{field} should be exposed as a Python property"
                );
            }

            let payload = message
                .call_method0("to_dict")
                .expect("to_dict should work");
            assert_eq!(
                py_any_to_json_value(&payload).expect("payload should convert"),
                expected
            );
        });
    }

    #[test]
    fn py_idempotency_check_result_exposes_expected_fields() {
        Python::attach(|py| {
            let details =
                json_value_to_py(py, &json!({"desired": "ntp"})).expect("details should convert");
            let result = PyIdempotencyCheckResult::change_required(
                Some("+ntp server 192.0.2.10".to_string()),
                Some(details.bind(py).clone()),
            )
            .expect("check result should build");
            let result = Py::new(py, result).expect("result should convert to python");
            let result = result.bind(py);

            for field in ["status", "summary", "diff", "details"] {
                assert!(
                    result.hasattr(field).expect("hasattr should work"),
                    "{field} should be exposed as a Python property"
                );
            }

            let payload = result.call_method0("to_dict").expect("to_dict should work");
            assert_eq!(
                py_any_to_json_value(&payload).expect("payload should convert"),
                json!({
                    "status": "change_required",
                    "summary": null,
                    "diff": "+ntp server 192.0.2.10",
                    "details": {
                        "desired": "ntp",
                    },
                })
            );
        });
    }

    #[test]
    fn python_result_to_host_task_result_rejects_unknown_status() {
        init_python();
        Python::attach(|py| {
            let result = PyDict::new(py);
            result.set_item("status", "unknown").unwrap();

            let err = python_result_to_host_task_result(result.into_any())
                .expect_err("unknown status should fail");
            assert!(
                err.to_string()
                    .contains("unsupported python task result status 'unknown'")
            );
        });
    }

    #[test]
    fn python_host_to_rust_host_converts_dict_payload() {
        init_python();
        Python::attach(|py| {
            let host = PyDict::new(py);
            host.set_item("hostname", "10.0.0.1").unwrap();
            host.set_item("port", 22).unwrap();
            host.set_item("username", "admin").unwrap();
            host.set_item("password", "secret").unwrap();
            host.set_item("platform", "ios").unwrap();
            host.set_item(
                "data",
                json_value_to_py(py, &json!({"site": "lab"})).unwrap(),
            )
            .unwrap();

            let converted =
                python_host_to_rust_host(host.into_any()).expect("host payload should convert");

            assert_eq!(converted.hostname(), Some("10.0.0.1"));
            assert_eq!(converted.port(), Some(22));
            assert_eq!(converted.username(), Some("admin"));
            assert_eq!(converted.password(), Some("secret"));
            assert_eq!(converted.platform(), Some("ios"));
            assert_eq!(
                converted.data().map(|value| &**value),
                Some(&json!({"site": "lab"}))
            );
        });
    }

    #[test]
    fn extract_python_task_spec_extracts_nested_sub_task_metadata() {
        init_python();
        Python::attach(|py| {
            let backup = task_definition_fixture(py, "FixtureBackupConfigTask")
                .expect("fixture task class should import");

            let spec = extract_python_task_spec(backup).expect("task spec should extract");

            assert_eq!(spec.name, "fixture_backup_config");
            assert_eq!(spec.connection_plugin_name.as_deref(), Some("ssh"));
            assert_eq!(spec.retry_config, None);
            assert_eq!(spec.options, None);
            assert_eq!(spec.sub_tasks.len(), 1);
            assert_eq!(spec.sub_tasks[0].name, "fixture_verify_backup");
            assert_eq!(
                spec.sub_tasks[0].connection_plugin_name.as_deref(),
                Some("ssh")
            );
        });
    }

    #[test]
    fn extract_python_task_spec_extracts_options_payload() {
        init_python();
        Python::attach(|py| {
            let task = task_definition_fixture(py, "FixtureOptionsTask")
                .expect("fixture task class should import");

            let spec = extract_python_task_spec(task).expect("task spec should extract");

            assert_eq!(
                spec.options,
                Some(json!({"backup_path": "/tmp/configs", "compress": true}))
            );
        });
    }

    #[test]
    fn extract_python_task_spec_extracts_retry_overrides() {
        init_python();
        Python::attach(|py| {
            let task = task_definition_fixture(py, "FixtureRetryTask")
                .expect("fixture task class should import");

            let spec = extract_python_task_spec(task).expect("task spec should extract");

            let retry_config = spec.retry_config.expect("retry config should be extracted");
            assert_eq!(retry_config.allow(), Some(true));
            assert_eq!(retry_config.max_attempts(), Some(3));
            assert_eq!(retry_config.delay_ms(), Some(500));
        });
    }

    #[test]
    fn extract_python_task_spec_rejects_misplaced_retry_fields() {
        init_python();
        Python::attach(|py| {
            let task = make_task_class(
                py,
                "backup_config",
                Some("ssh"),
                &[],
                PythonTaskExecutionMode::Blocking,
            )
            .expect("task class should be created");
            task.getattr("__genja_task_info__")
                .expect("task metadata should exist")
                .cast::<PyDict>()
                .expect("task metadata should be a dict")
                .set_item("delay_ms", 500)
                .unwrap();

            let err = extract_python_task_spec(task)
                .err()
                .expect("misplaced retry field should fail");
            assert!(err.to_string().contains("did you mean retry['delay_ms']?"));
        });
    }

    #[test]
    fn extract_python_task_spec_rejects_empty_connection_plugin_name() {
        init_python();
        Python::attach(|py| {
            let task = make_task_class(
                py,
                "backup_config",
                Some(""),
                &[],
                PythonTaskExecutionMode::Blocking,
            )
            .expect("task class should be created");

            let err = extract_python_task_spec(task)
                .err()
                .expect("empty plugin should fail");
            assert!(
                err.to_string().contains(
                    "python task metadata field 'connection_plugin_name' must not be empty"
                )
            );
        });
    }

    #[test]
    fn extract_python_task_spec_allows_missing_connection_plugin_name() {
        init_python();
        Python::attach(|py| {
            let task = task_definition_fixture(py, "FixtureNoConnectionTask")
                .expect("fixture task class should import");

            let spec = extract_python_task_spec(task).expect("task spec should extract");

            assert_eq!(spec.connection_plugin_name, None);
        });
    }

    #[test]
    fn register_adds_task_classes_to_module() {
        init_python();
        Python::attach(|py| {
            let module =
                PyModule::new(py, "test_task_module").expect("test module should be created");

            register(&module).expect("task classes should register");

            assert!(module.getattr("HostTaskResult").is_ok());
            assert!(module.getattr("TaskDefinition").is_ok());
            assert!(module.getattr("TaskResults").is_ok());
        });
    }

    #[test]
    fn task_definition_run_on_host_executes_async_python_body() {
        init_python();
        Python::attach(|py| {
            let task_class = PyModule::import(py, "tests.fixtures.task_definitions")
                .and_then(|module| module.getattr("AsyncRuntimeTask"))
                .expect("fixture task class should import");

            let task_definition = PyTaskDefinition::from_python_class(task_class)
                .expect("task definition should build");
            let host = {
                let payload = PyDict::new(py);
                payload.set_item("hostname", "router1").unwrap();
                payload.set_item("platform", "ios").unwrap();
                payload
            };

            let result = task_definition
                .run_on_host(host.into_any(), None, None)
                .expect("async task should execute");
            assert_eq!(result.passed_hosts(), vec!["router1".to_string()]);
            let host_result = result
                .inner
                .host_result("router1")
                .expect("router1 result should exist");
            assert!(host_result.is_passed());
            let success = host_result.success().expect("host result should be passed");
            assert!(success.changed());
            assert_eq!(success.summary(), Some("async handled router1"));
            assert_eq!(success.metadata().unwrap()["has_connection"], json!(false));
        });
    }

    #[test]
    fn python_result_to_task_results_accepts_py_task_results_raw_shape() {
        init_python();
        Python::attach(|py| {
            let mut results = TaskResults::new("backup");
            results.insert_host_result(
                "router1",
                HostTaskResult::failed(
                    TaskFailure::capture("boom").with_kind(TaskFailureKind::External),
                ),
            );
            let payload = Py::new(
                py,
                PyTaskResults {
                    inner: results.clone(),
                },
            )
            .expect("task results wrapper should build");

            let round_tripped = python_result_to_task_results(payload.bind(py).clone().into_any())
                .expect("py task results should normalize through raw payload");

            let host_result = round_tripped
                .host_result("router1")
                .expect("router1 result should exist");
            assert!(host_result.failure().is_some());
            assert!(matches!(
                host_result.failure().map(|failure| failure.kind()),
                Some(TaskFailureKind::External)
            ));
        });
    }
}
