"""Python bindings for Genja core.

Runtime contexts observe shared-manager shutdown on exit. ``CleanupError``
reports incomplete context cleanup when no body exception is active.
``ResultOutcome`` and ``ResultScope`` select hosts by recorded task outcomes
through ``Genja.filter_by_result`` without changing execution eligibility.

Task authoring helpers live in ``genja.task``. They are re-exported here
for compatibility, but new code should prefer:

    from genja.task import (
        IdempotencyCheckResult,
        IdempotencyMode,
        task,
        TaskMessage,
        TaskSuccessResult,
    )
"""

from .lifecycle import CleanupError
from .genja import (
    CoreConfig,
    Genja,
    GenjaBuilder,
    HostTaskResult,
    IdempotencyCheckResult,
    IdempotencyMode,
    InventoryConfig,
    LoggingConfig,
    OptionsConfig,
    PluginManager as _CorePluginManager,
    RunnerConfig,
    ResultOutcome,
    ResultScope,
    RunnerTaskRetryConfig,
    SessionVerificationConfig,
    SSHConfig,
    Settings as _CoreSettings,
    TaskConnectionResolver,
    TaskDefinition,
    TaskListFailureControl,
    TaskListRunOptions,
    TaskListTimeoutControl,
    TaskRunOptions,
    SubtaskContinuation,
    TaskResults,
    RunResults,
    RunError,
    Tasks,
)
from .connection import (
    ConnectionFailureKind,
    ConnectionOpenError,
    ConnectionBase,
    ConnectionKey,
    ConnectionPluginBase,
    ResolvedConnectionParams,
)
from .inventory import InventoryPluginBase
from .plugin_manager import PluginManager
from .plugin import PluginBase
from .processor import (
    ProcessorPluginBase,
    TaskProcessorContext,
)
from .runner import BatchRunnerPluginBase, RunnerPluginBase
from .settings import Settings
from .task import (
    CustomTaskFactory,
    ExplicitInputSchema,
    GenjaTaskProtocol,
    Host,
    PydanticInputSchema,
    TaskRetryConfig,
    TaskRetryPolicyKind,
    TaskDescriptor,
    TaskExecutionMode,
    TaskFactory,
    TaskFactoryStrategy,
    TaskFailureKind,
    TaskRuntimeContext,
    TaskFailureResult,
    TaskInfo,
    TaskMessage,
    TaskMessageLevel,
    TaskRegistration,
    TaskRegistrationError,
    TaskRegistrationKey,
    TaskSkipResult,
    TaskStatus,
    TaskSuccessResult,
    create_registered_task,
    create_registered_task_by_identity,
    get_registered_task_descriptor,
    get_registered_task_descriptor_by_identity,
    list_registered_tasks,
    parse_task_identity,
    task,
    validate_task_id,
    validate_task_version,
)
from .transform import (
    TransformFunctionPluginBase,
)

assert PluginManager is _CorePluginManager
assert Settings is _CoreSettings

__all__ = [
    "CleanupError",
    "ConnectionFailureKind",
    "ConnectionOpenError",
    "HostTaskResult",
    "IdempotencyCheckResult",
    "IdempotencyMode",
    "TaskConnectionResolver",
    "TaskDefinition",
    "TaskListFailureControl",
    "ResultOutcome",
    "ResultScope",
    "TaskListRunOptions",
    "TaskListTimeoutControl",
    "TaskRunOptions",
    "SubtaskContinuation",
    "Tasks",
    "TaskResults",
    "RunResults",
    "RunError",
    "Genja",
    "GenjaBuilder",
    "task",
    "ConnectionKey",
    "ResolvedConnectionParams",
    "ConnectionBase",
    "ConnectionPluginBase",
    "InventoryPluginBase",
    "PluginManager",
    "PluginBase",
    "TaskProcessorContext",
    "ProcessorPluginBase",
    "RunnerPluginBase",
    "BatchRunnerPluginBase",
    "TransformFunctionPluginBase",
    "Settings",
    "CoreConfig",
    "InventoryConfig",
    "OptionsConfig",
    "SSHConfig",
    "RunnerConfig",
    "RunnerTaskRetryConfig",
    "SessionVerificationConfig",
    "LoggingConfig",
    "CustomTaskFactory",
    "ExplicitInputSchema",
    "GenjaTaskProtocol",
    "PydanticInputSchema",
    "TaskRetryConfig",
    "TaskRetryPolicyKind",
    "TaskDescriptor",
    "TaskExecutionMode",
    "TaskFactory",
    "TaskFactoryStrategy",
    "TaskRegistration",
    "TaskRegistrationError",
    "TaskRegistrationKey",
    "create_registered_task",
    "create_registered_task_by_identity",
    "get_registered_task_descriptor",
    "get_registered_task_descriptor_by_identity",
    "list_registered_tasks",
    "parse_task_identity",
    "validate_task_id",
    "validate_task_version",
    "TaskInfo",
    "Host",
    "TaskRuntimeContext",
    "TaskMessage",
    "TaskMessageLevel",
    "TaskStatus",
    "TaskFailureKind",
    "TaskSuccessResult",
    "TaskFailureResult",
    "TaskSkipResult",
]
