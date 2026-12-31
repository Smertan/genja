from __future__ import annotations

from typing import Any, Awaitable, Callable, ClassVar, Literal
from types import TracebackType

from .task import GenjaTaskProtocol
from .connection import ConnectionKey

class TaskConnection:
    """Revocable task connection with serialized, tracked backend operations."""

    @property
    def key(self) -> ConnectionKey:
        """Inventory host and connection plugin identity."""
        ...
    def is_alive(self) -> bool:
        """Check backend liveness; expired task access raises RuntimeError."""
        ...
    def execute_command(self, command: str) -> str:
        """Run a command with exclusive access, blocking the calling thread."""
        ...
    def execute_command_async(self, command: str) -> Awaitable[str]:
        """Await a command; cancelling its waiter does not release active backend usage."""
        ...

def _validate_task_id(task_id: str) -> None: ...
def _validate_task_version(version: str) -> None: ...

class PluginManager:
    """Registry for Python and Rust plugins used by a Genja runtime."""

    def __init__(self) -> None:
        """Create a plugin manager preloaded with built-in plugins."""
        ...
    def load_rust_plugins_from_directory(self, path: str) -> None:
        """Load Rust plugins from a filesystem directory."""
        ...
    def register_plugin(self, plugin: Any) -> None:
        """Register a Python plugin object with the manager."""
        ...
    def load_python_plugins_from_pyproject(self, path: str | None = None) -> None:
        """Load Python plugin entry points declared in a pyproject file."""
        ...
    def deregister_plugin(self, name: str) -> str | None:
        """Remove a plugin by name and return the removed plugin group, if found."""
        ...
    def plugin_names(self) -> list[str]:
        """Return registered plugin names."""
        ...
    def plugin_names_and_groups(self) -> list[tuple[str, str]]:
        """Return registered plugin names paired with their plugin groups."""
        ...

class OptionsConfig:
    """Inventory file path options."""

    def __init__(
        self,
        hosts_file: str | None = None,
        groups_file: str | None = None,
        defaults_file: str | None = None,
    ) -> None:
        """Create inventory file options."""
        ...
    @property
    def hosts_file(self) -> str | None:
        """Path to a hosts inventory file, if configured."""
        ...
    @property
    def groups_file(self) -> str | None:
        """Path to a groups inventory file, if configured."""
        ...
    @property
    def defaults_file(self) -> str | None:
        """Path to a defaults inventory file, if configured."""
        ...

class CoreConfig:
    """Core settings, including optional managed connection idle expiry."""

    def __init__(
        self,
        raise_on_error: bool | None = None,
        *,
        connection_idle_timeout: float | None = None,
        max_idle_connections: int | None = None,
        reuse_connections_across_runs: bool = False,
        shutdown_timeout: float | None = None,
    ) -> None:
        """Configure core settings, including optional managed idle expiry.

        Idle seconds must be positive and finite, or None for disabled expiry.
        Capacity is a nonnegative integer or None for unlimited retention.
        Cross-run retention requires a positive idle timeout.
        Idle capacity evicts oldest idle instances independently of time-based expiry.
        Active usage is excluded. Cross-run reuse retains eligible unused sessions at run completion.
        Shutdown seconds must be positive and finite; None uses the 30-second default.
        """
        ...
    @property
    def raise_on_error(self) -> bool:
        """Whether task execution should raise when errors occur."""
        ...
    @property
    def shutdown_timeout(self) -> float:
        """Total explicit shutdown observation seconds; defaults to 30."""
        ...
    @property
    def connection_idle_timeout(self) -> float | None:
        """Managed idle expiry seconds or None for disabled expiry; zero is invalid."""
        ...
    @property
    def max_idle_connections(self) -> int | None:
        """Idle count limit; None is unlimited, zero retains none; oldest idle instances retire first."""
        ...
    @property
    def reuse_connections_across_runs(self) -> bool:
        """Retain eligible unused sessions between invocations; requires positive idle seconds."""
        ...

class InventoryConfig:
    """Inventory plugin and transform configuration."""

    def __init__(
        self,
        plugin: str | None = None,
        options: OptionsConfig | None = None,
        transform_function: str | None = None,
        transform_function_options: Any | None = None,
    ) -> None:
        """Create inventory configuration."""
        ...
    @property
    def plugin(self) -> str:
        """Inventory plugin name."""
        ...
    @property
    def options(self) -> OptionsConfig:
        """Inventory plugin file options."""
        ...
    @property
    def transform_function(self) -> str | None:
        """Inventory transform plugin name, if configured."""
        ...
    @property
    def transform_function_options(self) -> Any | None:
        """Options passed to the inventory transform plugin."""
        ...

class SSHConfig:
    """SSH-related runtime configuration."""

    def __init__(self, config_file: str | None = None) -> None:
        """Create SSH configuration."""
        ...
    def validate(self) -> None:
        """Validate the SSH configuration."""
        ...
    @property
    def config_file(self) -> str | None:
        """Path to an SSH config file, if configured."""
        ...

class RunnerConfig:
    """Task runner plugin and execution limit configuration."""

    def __init__(
        self,
        plugin: str | None = None,
        worker_count: int | None = None,
        max_task_depth: int | None = None,
        max_connection_attempts: int | None = None,
        task_retry: RunnerTaskRetryConfig | None = None,
        task_timeout: float | None = None,
        cleanup_timeout: float | None = None,
        connection_timeout: float | None = None,
    ) -> None:
        """Create runner configuration."""
        ...
    @property
    def plugin(self) -> str:
        """Runner plugin name."""
        ...
    @property
    def worker_count(self) -> int | None:
        """Maximum runner worker count, if configured."""
        ...
    @property
    def max_task_depth(self) -> int:
        """Maximum nested task execution depth."""
        ...
    @property
    def max_connection_attempts(self) -> int:
        """Positive total initial opening attempt limit for managed connections."""
        ...
    @property
    def task_retry(self) -> RunnerTaskRetryConfig:
        """Default retry behavior for task execution."""
        ...
    @property
    def task_timeout(self) -> float | None:
        """Default async-task timeout in seconds; unsupported bridges reject it."""
        ...
    @property
    def cleanup_timeout(self) -> float:
        """Cumulative cleanup observation seconds per task-host; no termination guarantee."""
        ...
    @property
    def connection_timeout(self) -> float | None:
        """Optional seconds per opening attempt, excluding shared access waits."""
        ...

class RunnerTaskRetryConfig:
    """Default task retry settings configured at runner scope."""

    def __init__(
        self,
        allow: bool | None = None,
        max_attempts: int | None = None,
        delay_ms: int | None = None,
        policy: str | None = None,
        factor: int | None = None,
        max_delay_ms: int | None = None,
    ) -> None:
        """Create runner retry configuration."""
        ...
    @property
    def allow(self) -> bool | None:
        """Whether retries are allowed by default."""
        ...
    @property
    def max_attempts(self) -> int | None:
        """Maximum attempts for retryable tasks."""
        ...
    @property
    def delay_ms(self) -> int | None:
        """Delay in milliseconds between retry attempts."""
        ...
    @property
    def policy(self) -> str | None:
        """Selected built-in retry algorithm, if any."""
        ...
    @property
    def factor(self) -> int | None:
        """Exponential retry multiplier, if set."""
        ...
    @property
    def max_delay_ms(self) -> int | None:
        """Exponential per-wait delay cap in milliseconds, if set."""
        ...

class LoggingConfig:
    """Runtime logging configuration."""

    def __init__(
        self,
        enabled: bool | None = None,
        level: str | None = None,
        log_file: str | None = None,
        to_console: bool | None = None,
        file_size: int | None = None,
        max_file_count: int | None = None,
    ) -> None:
        """Create logging configuration."""
        ...
    @property
    def enabled(self) -> bool:
        """Whether runtime logging is enabled."""
        ...
    @property
    def level(self) -> str:
        """Configured logging level."""
        ...
    @property
    def log_file(self) -> str:
        """Path to the runtime log file."""
        ...
    @property
    def to_console(self) -> bool:
        """Whether logs should also be emitted to the console."""
        ...
    @property
    def file_size(self) -> int:
        """Maximum log file size before rotation."""
        ...
    @property
    def max_file_count(self) -> int:
        """Maximum number of rotated log files to keep."""
        ...

class Settings:
    """Complete Genja runtime settings."""

    def __init__(
        self,
        core: CoreConfig | None = None,
        inventory: InventoryConfig | None = None,
        ssh: SSHConfig | None = None,
        runner: RunnerConfig | None = None,
        logging: LoggingConfig | None = None,
    ) -> None:
        """Create runtime settings from optional section configs."""
        ...
    @staticmethod
    def from_file(path: str) -> Settings:
        """Load runtime settings from a YAML or JSON settings file."""
        ...
    def validate(self) -> None:
        """Validate runtime settings and raise ValueError on invalid configuration."""
        ...
    @property
    def core(self) -> CoreConfig:
        """Core runtime settings."""
        ...
    @property
    def inventory(self) -> InventoryConfig:
        """Inventory loading settings."""
        ...
    @property
    def ssh(self) -> SSHConfig:
        """SSH settings."""
        ...
    @property
    def runner(self) -> RunnerConfig:
        """Runner settings."""
        ...
    @property
    def logging(self) -> LoggingConfig:
        """Logging settings."""
        ...

class HostTaskResult:
    """Result for a single task executed on a single host."""

    @staticmethod
    def from_python_result(result: Any) -> HostTaskResult:
        """Convert a Python task result payload into a HostTaskResult."""
        ...
    @property
    def status(self) -> str:
        """Host result status as a lowercase string."""
        ...
    def to_dict(self) -> dict[str, Any]:
        """Return native host serialization with Rust outcome names such as Failed."""
        ...

class IdempotencyMode:
    """Task-authored idempotency check mode."""

    DISABLED: ClassVar[IdempotencyMode]
    CHECK: ClassVar[IdempotencyMode]
    CHECK_AND_VERIFY: ClassVar[IdempotencyMode]

    @property
    def value(self) -> str:
        """Stable string value for this idempotency mode."""
        ...
    def __str__(self) -> str:
        """Return the stable string value for display."""
        ...
    def __repr__(self) -> str:
        """Return the qualified enum constant name."""
        ...
    def __copy__(self) -> IdempotencyMode:
        """Return this immutable enum value for shallow copy operations."""
        ...
    def __deepcopy__(self, memo: dict[int, Any]) -> IdempotencyMode:
        """Return this immutable enum value for deep copy operations."""
        ...

class TaskMessageLevel:
    """Task message severity level backed by the Rust core enum."""

    INFO: ClassVar[TaskMessageLevel]
    WARNING: ClassVar[TaskMessageLevel]
    ERROR: ClassVar[TaskMessageLevel]
    DEBUG: ClassVar[TaskMessageLevel]

    @property
    def value(self) -> str:
        """Stable string value for this task message level."""
        ...
    def __str__(self) -> str:
        """Return the stable string value for display."""
        ...
    def __repr__(self) -> str:
        """Return the qualified enum constant name."""
        ...
    def __copy__(self) -> TaskMessageLevel:
        """Return this immutable enum value for shallow copy operations."""
        ...
    def __deepcopy__(self, memo: dict[int, Any]) -> TaskMessageLevel:
        """Return this immutable enum value for deep copy operations."""
        ...

class TaskMessage:
    """Structured task message backed by the Rust core type."""

    def __init__(
        self,
        level: TaskMessageLevel,
        text: str,
        code: str | None = None,
        timestamp: Any | None = None,
    ) -> None:
        """Create a structured task message."""
        ...

    @property
    def level(self) -> TaskMessageLevel:
        """Message severity level."""
        ...

    @property
    def text(self) -> str:
        """Human-readable message text."""
        ...

    @property
    def code(self) -> str | None:
        """Optional machine-readable message code."""
        ...

    @property
    def timestamp(self) -> Any | None:
        """Optional message timestamp as a timezone-aware datetime."""
        ...

    def to_dict(self) -> dict[str, Any]:
        """Return the message as a JSON-compatible dictionary."""
        ...

    def __getitem__(self, key: str) -> Any:
        """Return a field from the JSON-compatible dictionary form."""
        ...

    def __repr__(self) -> str:
        """Return a compact representation for debugging."""
        ...

class TaskFailureKind:
    """Task failure category backed by the Rust core enum."""

    CONNECTION: ClassVar[TaskFailureKind]
    AUTHENTICATION: ClassVar[TaskFailureKind]
    VALIDATION: ClassVar[TaskFailureKind]
    TIMEOUT: ClassVar[TaskFailureKind]
    COMMAND: ClassVar[TaskFailureKind]
    UNSUPPORTED: ClassVar[TaskFailureKind]
    INTERNAL: ClassVar[TaskFailureKind]
    EXTERNAL: ClassVar[TaskFailureKind]

    @property
    def value(self) -> str:
        """Stable string value for this task failure kind."""
        ...
    def __str__(self) -> str:
        """Return the stable string value for display."""
        ...
    def __repr__(self) -> str:
        """Return the qualified enum constant name."""
        ...
    def __copy__(self) -> TaskFailureKind:
        """Return this immutable enum value for shallow copy operations."""
        ...
    def __deepcopy__(self, memo: dict[int, Any]) -> TaskFailureKind:
        """Return this immutable enum value for deep copy operations."""
        ...

class IdempotencyCheckResult:
    """Result returned from Python idempotency check methods."""

    @staticmethod
    def converged(
        summary: str | None = None,
        details: Any | None = None,
    ) -> IdempotencyCheckResult:
        """Create a check result indicating the host is already converged."""
        ...

    @staticmethod
    def change_required(
        diff: str | None = None,
        details: Any | None = None,
    ) -> IdempotencyCheckResult:
        """Create a check result indicating normal execution should run."""
        ...

    @property
    def status(self) -> str:
        """Current convergence state."""
        ...

    @property
    def summary(self) -> str | None:
        """Human-readable convergence summary, if this result is converged."""
        ...

    @property
    def diff(self) -> str | None:
        """Human-readable remaining diff, if this result requires change."""
        ...

    @property
    def details(self) -> Any | None:
        """Structured JSON-compatible check details."""
        ...

    def to_dict(self) -> dict[str, Any]:
        """Return the check result as a dictionary."""
        ...

class SessionVerificationConfig:
    """Post-change replacement session verification metadata."""

    def __init__(self, max_attempts: int = 1, delay_ms: int = 0) -> None:
        """Create session verification metadata."""
        ...

    @property
    def max_attempts(self) -> int:
        """Maximum total replacement session establishment attempts."""
        ...

    @property
    def delay_ms(self) -> int:
        """Fixed delay between replacement session attempts in milliseconds."""
        ...

    def to_dict(self) -> dict[str, int]:
        """Return the configuration as a JSON-compatible dictionary."""
        ...

class TaskConnectionResolver:
    """Connection resolver used by task execution internals."""

    ...

class ResultOutcome:
    """Recorded outcome for host selection; PASSED includes passes with warnings.

    FAILED includes timeout failures. SKIPPED includes every recorded skip reason.
    Outcome matching does not confirm cleanup or establish recovery eligibility.
    """

    FAILED: ClassVar[ResultOutcome]
    PASSED: ClassVar[ResultOutcome]
    SKIPPED: ClassVar[ResultOutcome]

    @property
    def value(self) -> str:
        """Stable lowercase outcome name for display."""
        ...

class ResultScope:
    """Nodes examined during host selection from one TaskResults tree.

    ROOT_ONLY examines the root. RECURSIVE matches any node at the root or in
    descendants; it does not calculate an overall outcome for the tree.
    """

    ROOT_ONLY: ClassVar[ResultScope]
    RECURSIVE: ClassVar[ResultScope]

    @property
    def value(self) -> str:
        """Stable lowercase scope name for display."""
        ...

class SubtaskContinuation:
    """When a task's subtasks continue after its final result on a host."""

    ALWAYS: ClassVar[SubtaskContinuation]
    ON_PARENT_SUCCESS: ClassVar[SubtaskContinuation]

    @property
    def value(self) -> str:
        """Stable lowercase value for serialization and display."""
        ...

class TaskRunOptions:
    """Runtime execution controls for task or task-list invocations."""

    def __init__(
        self,
        max_depth: int | None = None,
        dry_run: bool = False,
        task_timeout: float | None = None,
        subtask_continuation: SubtaskContinuation | None = None,
    ) -> None:
        """Create runtime options; continuation defaults to parent success."""
        ...
    @property
    def max_depth(self) -> int | None:
        """Maximum nested sub-task depth, or None to use runner settings."""
        ...
    @property
    def dry_run(self) -> bool:
        """Whether the runtime should call dry-run task entrypoints."""
        ...
    @property
    def task_timeout(self) -> float | None:
        """Async timeout in seconds; unsupported Python bridges reject it."""
        ...
    @property
    def subtask_continuation(self) -> SubtaskContinuation:
        """Mode applied at each parent-subtask boundary on each host."""
        ...
    def with_max_depth(self, max_depth: int) -> TaskRunOptions:
        """Return a copy with a different maximum nested sub-task depth."""
        ...
    def with_dry_run(self, dry_run: bool) -> TaskRunOptions:
        """Return a copy with dry-run execution enabled or disabled."""
        ...
    def with_task_timeout(self, task_timeout: float) -> TaskRunOptions:
        """Return a copy with an async-task timeout in seconds."""
        ...
    def with_subtask_continuation(
        self, continuation: SubtaskContinuation
    ) -> TaskRunOptions:
        """Return a copy with a different subtask continuation mode."""
        ...
    def to_dict(self) -> dict[str, Any]:
        """Return the runtime options as a dictionary."""
        ...

class TaskListFailureControl:
    """Action for later ordinary roots after a host fails in a task list."""

    SKIP_REMAINING_FOR_HOST: ClassVar[TaskListFailureControl]
    CONTINUE: ClassVar[TaskListFailureControl]

    @property
    def value(self) -> str:
        """Return the stable string value of this control."""
        ...
    def __str__(self) -> str:
        """Return the stable string value for display."""
        ...
    def __repr__(self) -> str:
        """Return the qualified enum constant name."""
        ...
    def __copy__(self) -> TaskListFailureControl:
        """Return this immutable value for shallow copies."""
        ...
    def __deepcopy__(self, memo: dict[int, Any]) -> TaskListFailureControl:
        """Return this immutable value for deep copies."""
        ...

class TaskListTimeoutControl:
    """Action for later ordinary roots after a host deadline expires."""

    CONTINUE: ClassVar[TaskListTimeoutControl]
    SKIP_REMAINING_FOR_HOST: ClassVar[TaskListTimeoutControl]

    @property
    def value(self) -> str:
        """Return the stable string value of this control."""
        ...
    def __str__(self) -> str:
        """Return the stable string value for display."""
        ...
    def __repr__(self) -> str:
        """Return the qualified enum constant name."""
        ...
    def __copy__(self) -> TaskListTimeoutControl:
        """Return this immutable value for shallow copies."""
        ...
    def __deepcopy__(self, memo: dict[int, Any]) -> TaskListTimeoutControl:
        """Return this immutable value for deep copies."""
        ...

class TaskListRunOptions:
    """List controls that skip ordinary roots after failure or timeout by default."""

    def __init__(
        self,
        task_options: TaskRunOptions | None = None,
        timeout_control: TaskListTimeoutControl | None = None,
        failure_control: TaskListFailureControl | None = None,
    ) -> None:
        """Create list options; failures and deadlines block ordinary roots by default."""
        ...

    @property
    def task_options(self) -> TaskRunOptions | None:
        """Options applied to each task, or None for runner depth defaults."""
        ...

    @property
    def failure_control(self) -> TaskListFailureControl:
        """Action for later ordinary roots after a host fails."""
        ...

    @property
    def timeout_control(self) -> TaskListTimeoutControl:
        """Action for later ordinary roots after a host deadline expires."""
        ...

    def with_task_options(self, task_options: TaskRunOptions) -> TaskListRunOptions:
        """Return a copy with different per-task options."""
        ...

    def with_failure_control(
        self, failure_control: TaskListFailureControl
    ) -> TaskListRunOptions:
        """Return a copy with different failure handling."""
        ...

    def with_timeout_control(
        self, timeout_control: TaskListTimeoutControl
    ) -> TaskListRunOptions:
        """Return a copy with different timeout handling."""
        ...

class TaskDefinition:
    """Runtime task definition built from a decorated Python task class."""

    @staticmethod
    def from_python_class(py_task_class: type[GenjaTaskProtocol]) -> TaskDefinition:
        """Build a task definition from a class decorated with `genja.task.task`."""
        ...
    @property
    def name(self) -> str:
        """Task name."""
        ...
    @property
    def is_recovery_root(self) -> bool:
        """Whether this definition can recover a failed host in a task list."""
        ...
    @property
    def connection_plugin_name(self) -> str | None:
        """Connection plugin selected by the task, if any."""
        ...
    @property
    def retry(self) -> dict[str, Any] | None:
        """Task retry metadata, if configured."""
        ...
    @property
    def task_timeout(self) -> float | None:
        """Task timeout in seconds; unsupported Python bridges reject it."""
        ...
    @property
    def session_verification(self) -> SessionVerificationConfig | None:
        """Post-change replacement session verification metadata, if configured."""
        ...
    @property
    def supports_dry_run(self) -> bool:
        """Whether the task declares dry-run support."""
        ...
    @property
    def idempotency(self) -> IdempotencyMode:
        """Task-authored idempotency check mode."""
        ...
    @property
    def sub_tasks(self) -> list[TaskDefinition]:
        """Nested sub-task definitions."""
        ...
    def to_dict(self) -> dict[str, Any]:
        """Return the task definition as a dictionary."""
        ...
    def run_on_host(
        self,
        host: Any,
        connection_resolver: TaskConnectionResolver | None = None,
        run_options: TaskRunOptions | None = None,
    ) -> TaskResults:
        """Execute this task definition against a single host payload."""
        ...
    def run_on_hosts(
        self,
        hosts: dict[str, Any],
        connection_resolver: TaskConnectionResolver | None = None,
        run_options: TaskRunOptions | None = None,
    ) -> TaskResults:
        """Execute this task definition against multiple host payloads."""
        ...

class Tasks:
    """Ordered collection of task classes for multi-task execution."""

    def __init__(self) -> None:
        """Create an empty task collection."""
        ...
    def add_task(self, task_class: type[GenjaTaskProtocol]) -> None:
        """Append a decorated task class to the collection."""
        ...
    def add_recovery_task(self, task_class: type[GenjaTaskProtocol]) -> None:
        """Append a recovery root to the ordered task list."""
        ...
    def task_definitions(self) -> list[TaskDefinition]:
        """Return task definitions for all tasks in the collection."""
        ...
    def to_list(self) -> list[TaskDefinition]:
        """Return task definitions as a list."""
        ...
    def __len__(self) -> int:
        """Return the number of tasks in the collection."""
        ...
    def __getitem__(self, index: int) -> TaskDefinition:
        """Return a task definition by index."""
        ...

class RunResults:
    """One invocation's ordered root results and immutable cleanup report."""

    @property
    def task_results(self) -> list[TaskResults]:
        """One root for a single task, or zero or more roots for a task list."""
        ...

    @property
    def cleanup(self) -> dict[str, Any]:
        """Cleanup snapshot with run_id, entries, and elapsed_seconds."""
        ...

    def cleanup_summary(self) -> dict[str, Any]:
        """Return run_id, total, all six disposition counts, and elapsed_seconds.

        Counts describe connection instances, not hosts. Shared and retained are
        normal outcomes. The returned dictionary is independent of the report.
        """
        ...

    def cleanup_details(self) -> list[dict[str, Any]]:
        """Return final instance observations, including available close evidence.

        These are the cleanup entries; changing this list does not change the report.
        """
        ...

    def to_dict(self, *, raw: bool = False) -> dict[str, Any]:
        """Export task_results and cleanup; raw retains native task variants."""
        ...

    def to_json(self, *, raw: bool = False, pretty: bool = False) -> str:
        """Serialize the invocation, including its single cleanup report."""
        ...

class RunError(RuntimeError):
    """Execution or cleanup failure preserving run_results and its original cause."""

    run_results: RunResults
    """Collected root results and the final cleanup observation."""

    execution_error: BaseException | None
    """Original execution error, also exposed as __cause__, if present."""

class TaskResults:
    """Aggregated task execution results."""

    @property
    def task_name(self) -> str:
        """Name of the task these results belong to."""
        ...
    @property
    def passed_hosts(self) -> list[str]:
        """Host IDs that passed."""
        ...
    @property
    def failed_hosts(self) -> list[str]:
        """Host IDs that failed."""
        ...
    @property
    def skipped_hosts(self) -> list[str]:
        """Host IDs that were skipped."""
        ...
    def host_summary(self) -> dict[str, int]:
        """Return pass/fail/skip counts for hosts."""
        ...
    def task_summary(self) -> dict[str, Any]:
        """Return summary information for the task result tree."""
        ...
    def merge(self, other: TaskResults) -> None:
        """Merge another TaskResults object into this one."""
        ...
    def to_dict(self, *, raw: bool = False) -> dict[str, Any]:
        """Return results with optional execution_metadata.connection summaries.

        Initial connection summaries survive success; deadline diagnostics also
        appear in failed-host details. Inapplicable connection fields are omitted.
        Default outcome keys use snake_case, such as failed; raw=True retains Failed.
        """
        ...
    def to_json(self, *, raw: bool = False, pretty: bool = False) -> str:
        """Return JSON with snake_case outcomes, or Rust variants with raw=True."""
        ...

class Genja:
    """Runtime for loading inventory, filtering hosts, and running tasks.

    A `Genja` runtime owns the loaded inventory, runtime settings, plugin registry,
    selected runner, and the current host selection. Filtering and runner selection
    are immutable operations: they return a new runtime and leave the original
    runtime unchanged. Views share timeout cleanup guards and the connection cache.
    Synchronous and asynchronous contexts shut down their shared manager on exit.
    """

    def __enter__(self) -> Genja:
        """Return this runtime; reject stopped managers and running asyncio loops."""
        ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exception: BaseException | None,
        traceback: TracebackType | None,
    ) -> Literal[False]:
        """Observe shutdown using core.shutdown_timeout; never suppress body exceptions.

        Normal incomplete exit raises CleanupError. Body exceptions retain their
        identity and gain genja_shutdown_report and genja_cleanup_error diagnostics
        where permitted. Exit affects all views of the shared manager.
        """
        ...
    def __aenter__(self) -> Awaitable[Genja]:
        """Return a coroutine entering this runtime; reject stopped managers."""
        ...
    def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exception: BaseException | None,
        traceback: TracebackType | None,
    ) -> Awaitable[Literal[False]]:
        """Return a coroutine observing bounded shutdown without suppressing body errors.

        Cancellation does not reset the shared deadline or cancel cleanup observation.
        Original exceptions remain primary with diagnostics. Without a body error,
        incomplete exit raises CleanupError; cancellation during exit is preserved.
        """
        ...

    @staticmethod
    def builder(
        hosts: dict[str, Any],
        settings: Settings | None = None,
        plugin_manager: PluginManager | None = None,
    ) -> GenjaBuilder:
        """Create a builder for constructing a `Genja` runtime.

        Args:
            hosts: Inventory data. This may be a mapping of host IDs to host
                payloads, a full inventory structure with `hosts`, `groups`, and
                `defaults`, or an object such as a Pydantic model that can be
                converted with `model_dump()`.
            settings: Optional runtime settings for logging, runner selection,
                inventory options, and other behavior. Defaults are used when this
                is omitted.
            plugin_manager: Optional plugin manager. When omitted, a new manager
                with built-in plugins is created.

        Returns:
            A builder that can be further configured before calling `build()`.

        Raises:
            ValueError: If the inventory cannot be converted or the plugin manager
                cannot be initialized or accessed.

        Example:
            ```python
            runtime = (
                Genja.builder({"router1": {"hostname": "10.0.0.1"}})
                .with_runner("serial")
                .build()
            )
            ```
        """
        ...
    @staticmethod
    def from_hosts(
        hosts: dict[str, Any],
        settings: Settings | None = None,
        plugin_manager: PluginManager | None = None,
    ) -> Genja:
        """Create a runtime directly from a hosts mapping.

        This is the convenience form of `Genja.builder(...).build()` for callers
        that only need to provide host data and optional configuration.

        Args:
            hosts: Mapping of host IDs to host payloads. Host payloads should
                contain at least `hostname` and may include fields such as
                `platform`, `port`, `username`, `password`, `groups`, `data`, and
                `connection_options`.
            settings: Optional runtime settings. Defaults are used when omitted.
            plugin_manager: Optional plugin manager. When omitted, a new manager
                with built-in plugins is created.

        Returns:
            An initialized `Genja` runtime.

        Raises:
            ValueError: If `hosts` is not a valid mapping, a host payload is
                invalid, or the runtime cannot be built.

        Example:
            ```python
            runtime = Genja.from_hosts({
                "router1": {"hostname": "10.0.0.1", "platform": "ios"},
            })
            ```
        """
        ...
    @staticmethod
    def from_inventory(
        inventory: Any,
        settings: Settings | None = None,
        plugin_manager: PluginManager | None = None,
    ) -> Genja:
        """Create a runtime from a full inventory structure.

        Use this when hosts need shared configuration from groups or defaults.

        Args:
            inventory: Inventory data with optional `hosts`, `groups`, and
                `defaults` sections.
            settings: Optional runtime settings. Defaults are used when omitted.
            plugin_manager: Optional plugin manager. When omitted, a new manager
                with built-in plugins is created.

        Returns:
            An initialized `Genja` runtime.

        Raises:
            ValueError: If the inventory structure is invalid or the runtime cannot
                be built.

        Example:
            ```python
            runtime = Genja.from_inventory({
                "hosts": {"router1": {"hostname": "10.0.0.1", "groups": ["core"]}},
                "groups": {"core": {"platform": "ios"}},
                "defaults": {"username": "admin"},
            })
            ```
        """
        ...
    @staticmethod
    def from_settings(
        settings: Settings,
        plugin_manager: PluginManager | None = None,
    ) -> Genja:
        """Build a runtime from an already constructed settings object.

        The settings are validated, inventory is loaded through the configured
        inventory plugin, and the runtime is built with the loaded inventory and
        settings.

        Args:
            settings: Runtime settings containing inventory plugin configuration,
                runner selection, logging configuration, and other options.
            plugin_manager: Optional plugin manager. Pass one when custom Python
                plugins must be registered before inventory is loaded.

        Returns:
            A fully configured `Genja` runtime.

        Raises:
            ValueError: If settings validation, inventory loading, or runtime
                construction fails.

        Example:
            ```python
            settings = Settings(
                inventory=InventoryConfig(
                    options=OptionsConfig(hosts_file="hosts.yaml"),
                ),
            )
            runtime = Genja.from_settings(settings)
            ```
        """
        ...

    @staticmethod
    def from_settings_async(
        settings: Settings,
        plugin_manager: PluginManager | None = None,
    ) -> Awaitable[Genja]:
        """Build a runtime from settings using strict async inventory loading.

        The settings are validated, inventory is loaded through the configured
        async inventory plugin, and the runtime is built with the loaded inventory
        and settings. Sync-only inventory plugins, including the default
        `FileInventoryPlugin`, are rejected.

        Args:
            settings: Runtime settings containing async inventory plugin
                configuration, runner selection, logging configuration, and other
                options.
            plugin_manager: Optional plugin manager. Pass one when custom Python
                async inventory plugins must be registered before inventory is
                loaded.

        Returns:
            An awaitable resolving to a fully configured `Genja` runtime.

        Raises:
            ValueError: If settings validation, async inventory loading, or runtime
                construction fails.

        Example:
            ```python
            runtime = await Genja.from_settings_async(
                Settings(inventory=InventoryConfig(plugin="api_inventory")),
                plugin_manager=plugins,
            )
            ```
        """
        ...

    @staticmethod
    def from_settings_file(
        path: str,
        plugin_manager: PluginManager | None = None,
    ) -> Genja:
        """Load settings from a YAML or JSON file and build a runtime.

        The settings file controls runtime configuration, including inventory
        plugin configuration, runner selection, logging settings, and related
        options. Inventory is loaded using the configured inventory plugin, or the
        default file inventory plugin when no plugin is configured.

        Args:
            path: Path to a YAML or JSON settings file.
            plugin_manager: Optional plugin manager. Pass one when custom Python
                plugins must be registered before loading settings/inventory.

        Returns:
            A fully configured `Genja` runtime.

        Raises:
            ValueError: If the settings file cannot be read or parsed, the settings
                are invalid, inventory loading fails, or the configured runner
                cannot be initialized.
        """
        ...

    @staticmethod
    def from_settings_file_async(
        path: str,
        plugin_manager: PluginManager | None = None,
    ) -> Awaitable[Genja]:
        """Load settings from a file and build a runtime using strict async inventory loading.

        The settings file controls runtime configuration, including inventory
        plugin configuration, runner selection, logging settings, and related
        options. The configured inventory plugin must be async-capable. Sync-only
        inventory plugins, including the default `FileInventoryPlugin`, are
        rejected.

        Args:
            path: Path to a YAML or JSON settings file.
            plugin_manager: Optional plugin manager. Pass one when custom Python
                async inventory plugins must be registered before loading
                settings/inventory.

        Returns:
            An awaitable resolving to a fully configured `Genja` runtime.

        Raises:
            ValueError: If the settings file cannot be read or parsed, settings
                validation fails, async inventory loading fails, or runtime
                construction fails.

        Example:
            ```python
            runtime = await Genja.from_settings_file_async(
                "settings.yaml",
                plugin_manager=plugins,
            )
            ```
        """
        ...

    def with_runner(self, runner: str) -> Genja:
        """Return a new runtime configured to use a runner plugin.

        The original runtime is unchanged. Common runner names include `serial`
        for sequential execution and `threaded` for parallel execution. Custom
        runner names may be used when registered with the plugin manager.

        Args:
            runner: Runner plugin name.

        Returns:
            A new runtime with the selected runner.

        Raises:
            ValueError: If the runner plugin is not registered or cannot be
                initialized.
        """
        ...
    def plugins_loaded(self) -> bool:
        """Return `True` when plugins are loaded and available."""
        ...
    def inventory_loaded(self) -> bool:
        """Return `True` when inventory has been loaded into the runtime."""
        ...
    def settings(self) -> Settings:
        """Return a copy of the runtime settings."""
        ...
    def shutdown(self, *, timeout: float | None = None) -> dict[str, Any]:
        """Stop shared admission and observe cleanup using a positive seconds override.

        None uses core.shutdown_timeout. Returns shutdown_id, entries, pending_tasks,
        pending_openings, and elapsed_seconds, including incomplete cleanup without raising.
        Repeated calls observe the first deadline and frozen report. Filtered views
        share shutdown. Use shutdown_async from a running asyncio loop.
        """
        ...
    def shutdown_async(
        self, *, timeout: float | None = None
    ) -> Awaitable[dict[str, Any]]:
        """Return a coroutine observing the same shutdown report as shutdown().

        None uses core.shutdown_timeout; cancelling a waiter does not cancel an
        already-started manager shutdown. Later overrides never extend its deadline.
        """
        ...
    def host_count(self) -> int:
        """Return the number of hosts in the current selection."""
        ...
    def host_ids(self) -> list[str]:
        """Return host IDs in the current selection.

        The list reflects filters applied with `filter_hosts`, `filter_by_key`,
        `filter_by_key_value`, or `filter_by_result`. If no filters have been
        applied, all inventory host IDs are returned.
        """
        ...
    def iter_selected_hosts(self) -> list[tuple[str, dict[str, Any]]]:
        """Return selected host IDs paired with transformed host payloads.

        Host payloads include group/default transformations. Only hosts in the
        current selection are returned.

        Raises:
            ValueError: If inventory is unavailable, selected hosts cannot be
                retrieved, or a host payload cannot be converted to Python.
        """
        ...
    def filter_by_result(
        self,
        results: TaskResults,
        outcome: ResultOutcome,
        *,
        scope: ResultScope,
    ) -> Genja:
        """Return a selection matching one outcome in a TaskResults tree.

        Select a root from RunResults.task_results before calling. ROOT_ONLY
        examines that root; RECURSIVE matches any root or descendant result.
        PASSED includes warnings. Missing results do not imply skips. Hosts can
        match different outcomes at different nodes and appear only once.

        Matches intersect the current selection in inventory order, excluding
        unknown IDs. No matches produce an empty selection. Inventory, connection
        cache, settings, plugins, and eligibility guards are shared. The original
        runtime, host views, and results are not mutated. Chained filters intersect.

        Timeout failures match FAILED; timeout_cleanup_unconfirmed skips match
        SKIPPED. Selection does not confirm cleanup or mark hosts safe or recovered.
        Later runs retain all execution admission checks.

        Raises:
            TypeError: If arguments are invalid; outcome and scope require enums.
            ValueError: If inventory is unavailable.
        """
        ...

    def filter_hosts(self, predicate: Callable[[dict[str, Any]], Any]) -> Genja:
        """Filter selected hosts with a Python predicate.

        The predicate receives the same transformed host dictionary shape returned
        by `iter_selected_hosts()`. Truthy return values keep a host; falsy values
        exclude it. Filtering applies only to the current selection, so it can be
        chained with other filters. The original runtime is unchanged.

        Args:
            predicate: Callable receiving a host dictionary and returning a truthy
                value to keep the host.

        Returns:
            A new runtime with the filtered host selection.

        Raises:
            TypeError: If `predicate` is not callable.
            ValueError: If inventory is unavailable, a host cannot be converted, or
                the predicate raises an exception.

        Example:
            ```python
            lab_ios = runtime.filter_hosts(
                lambda host: (
                    host["platform"] == "ios"
                    and host["data"]["site"]["name"] == "lab-a"
                )
            )
            ```
        """
        ...
    def filter_by_key(self, key: str) -> Genja:
        """Filter selected hosts by key existence.

        The key may be a plain key or a dot path such as `data.site.name`.
        Filtering applies only to the current selection and returns a new runtime;
        the original runtime is unchanged.

        Args:
            key: Key or dot path to check in each transformed host payload.

        Returns:
            A new runtime containing only hosts where the key exists.

        Raises:
            ValueError: If inventory is unavailable or filtering fails.
        """
        ...
    def filter_by_key_value(self, key: str, value_pattern: str) -> Genja:
        """Filter selected hosts by key value using a regular expression.

        Only hosts containing `key` are evaluated against `value_pattern`.
        Filtering applies only to the current selection and returns a new runtime;
        the original runtime is unchanged.

        Args:
            key: Key or dot path to read from each transformed host payload.
            value_pattern: Regular expression matched against the key value.

        Returns:
            A new runtime containing hosts whose key value matches the pattern.

        Raises:
            ValueError: If inventory is unavailable, the regex is invalid, or
                filtering fails.

        Example:
            ```python
            ios = runtime.filter_by_key_value("platform", "^ios$")
            ```
        """
        ...
    def inventory(self) -> dict[str, dict[str, Any]]:
        """Return raw inventory hosts as a dictionary.

        This accessor ignores the current host selection and returns host payloads
        from the loaded inventory before group/default transformations are applied.

        Raises:
            ValueError: If inventory is unavailable or host payloads cannot be
                converted to Python.
        """
        ...
    def inventory_full(self) -> dict[str, Any]:
        """Return the full transformed inventory structure.

        The returned dictionary contains `hosts`, `groups`, and `defaults`. Hosts
        include applied group/default transformations.

        Raises:
            ValueError: If inventory is unavailable or inventory components cannot
                be converted to Python.
        """
        ...
    def inventory_raw(self) -> dict[str, Any]:
        """Return the full raw inventory structure before transforms.

        The returned dictionary contains raw `hosts`, `groups`, and `defaults` as
        loaded from the inventory source.

        Raises:
            ValueError: If inventory is unavailable or raw inventory components
                cannot be converted to Python.
        """
        ...
    def iter_inventory_hosts(self) -> list[tuple[str, dict[str, Any]]]:
        """Return all transformed inventory host IDs and payloads.

        Unlike `iter_selected_hosts()`, this returns every host in the loaded
        inventory regardless of current filters.

        Raises:
            ValueError: If inventory is unavailable, hosts cannot be retrieved, or
                host payloads cannot be converted to Python.
        """
        ...
    def hosts_raw(self) -> dict[str, dict[str, Any]]:
        """Return raw inventory hosts before transforms.

        This returns only the raw hosts mapping, without `groups` or `defaults`.

        Raises:
            ValueError: If inventory is unavailable or raw host payloads cannot be
                converted to Python.
        """
        ...
    def run_task(
        self,
        task_class: type[GenjaTaskProtocol],
        run_options: TaskRunOptions | None = None,
    ) -> RunResults:
        """Execute one decorated task class against selected hosts.

        The task runs through the configured runner plugin and results are
        aggregated across all currently selected hosts.

        Args:
            task_class: Class decorated with `genja.task.task`.
            run_options: Optional runtime execution controls such as depth and
                dry-run mode.

        Returns:
            One invocation with a single item in task_results and a cleanup report.

        Raises:
            ValueError: If task configuration or invocation validation fails.
            RunError: If execution or cleanup fails; inspect run_results and execution_error.
        """
        ...
    def run_task_async(
        self,
        task_class: type[GenjaTaskProtocol],
        run_options: TaskRunOptions | None = None,
    ) -> Awaitable[RunResults]:
        """Asynchronously execute one decorated task class against selected hosts.

        This is the async counterpart to `run_task()` and returns an awaitable that
        resolves to one RunResults after bounded finalization.
        """
        ...
    def run_tasks(
        self,
        tasks: Tasks,
        run_options: TaskRunOptions | TaskListRunOptions | None = None,
    ) -> RunResults:
        """Execute an ordered task collection against selected hosts.

        Each entry in `tasks` is a root task and may declare nested sub-tasks. The
        task_results list preserves input order; cleanup belongs to the whole invocation.
        """
        ...
    def run_tasks_async(
        self,
        tasks: Tasks,
        run_options: TaskRunOptions | TaskListRunOptions | None = None,
    ) -> Awaitable[RunResults]:
        """Asynchronously execute an ordered task collection against selected hosts.

        This is the async counterpart to `run_tasks()` and preserves task result
        ordering.
        """
        ...

class GenjaBuilder:
    """Builder for constructing a configured `Genja` runtime.

    Builder methods consume the current builder state and return a new builder.
    After `build()` succeeds, the builder is consumed and cannot be reused.
    """

    def with_plugin(self, plugin: Any) -> GenjaBuilder:
        """Register a Python plugin and return a new builder.

        Args:
            plugin: Python plugin object implementing one of the supported plugin
                interfaces, such as an inventory, runner, transform, connection, or
                processor plugin.

        Returns:
            A new builder with the plugin registered.

        Raises:
            ValueError: If the builder has already been consumed or the plugin
                cannot be registered.
        """
        ...
    def with_plugin_manager(self, plugin_manager: PluginManager) -> GenjaBuilder:
        """Replace the builder's plugin manager and return a new builder.

        The provided plugin manager's internal registry is transferred into the
        builder and should not be reused afterward.

        Raises:
            ValueError: If the builder has already been consumed or the plugin
                manager cannot be accessed.
        """
        ...
    def with_runner(self, runner: str) -> GenjaBuilder:
        """Configure the runner plugin and return a new builder.

        Args:
            runner: Runner plugin name, such as `serial`, `threaded`, or a custom
                registered runner.

        Raises:
            ValueError: If the builder has already been consumed or its internal
                state cannot be accessed.
        """
        ...
    def build(self) -> Genja:
        """Build and return the configured runtime.

        The builder is consumed after this call. The runtime is initialized with
        the configured inventory, settings, plugin manager, and runner.

        Raises:
            ValueError: If the builder was already consumed, the runtime cannot be
                constructed, or the selected runner cannot be found or initialized.
        """
        ...

__all__: list[str]
