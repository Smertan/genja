import asyncio

import genja
import pytest
from tests.fixtures.inventory_plugins import AsyncInventoryPlugin, StaticInventoryPlugin
from genja.inventory import Defaults, Group, Host as InventoryHost, Inventory
from genja.task import (
    Host,
    TaskConnection,
    TaskMessage,
    TaskMessageLevel,
    TaskFailureResult,
    TaskSuccessResult,
    task,
)
from tests.fixtures.connection_plugins import ConnectionPlugin


def test_genja_from_settings_file_rejects_invalid_path():
    try:
        genja.Genja.from_settings_file("/nonexistent/path/settings.yaml")
    except ValueError as err:
        assert "failed to build Genja runtime from settings file" in str(err)
    else:
        raise AssertionError("invalid settings path should fail")


def test_genja_from_settings_file_rejects_malformed_content(tmp_path):
    settings_path = tmp_path / "settings.yaml"
    settings_path.write_text("invalid: yaml: content: [")

    try:
        genja.Genja.from_settings_file(str(settings_path))
    except ValueError as err:
        assert "failed to build Genja runtime from settings file" in str(err)
    else:
        raise AssertionError("malformed settings content should fail")


def test_genja_from_settings_loads_file_inventory_from_programmatic_settings(tmp_path):
    hosts_path = tmp_path / "hosts.yaml"
    hosts_path.write_text("router1:\n  hostname: 10.0.0.1\n  platform: ios\n")
    settings = genja.Settings(
        inventory=genja.InventoryConfig(
            options=genja.OptionsConfig(hosts_file=str(hosts_path)),
        ),
        runner=genja.RunnerConfig(plugin="serial"),
    )

    runtime = genja.Genja.from_settings(settings)

    assert runtime.inventory_loaded()
    assert runtime.host_count() == 1
    assert runtime.host_ids() == ["router1"]


def test_genja_from_settings_uses_omitted_inventory_defaults():
    runtime = genja.Genja.from_settings(genja.Settings())

    assert runtime.inventory_loaded()
    assert runtime.host_count() == 0


def test_genja_from_settings_validates_programmatic_settings():
    settings = genja.Settings(
        ssh=genja.SSHConfig(config_file="/nonexistent/genja/ssh_config"),
    )

    try:
        genja.Genja.from_settings(settings)
    except ValueError as err:
        assert "failed to validate runtime settings" in str(err)
    else:
        raise AssertionError("invalid programmatic settings should fail")


def test_genja_from_settings_accepts_python_inventory_plugin_manager():
    manager = genja.PluginManager()
    manager.register_plugin(StaticInventoryPlugin())
    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="python_inventory"),
        runner=genja.RunnerConfig(plugin="serial"),
    )

    runtime = genja.Genja.from_settings(settings, plugin_manager=manager)

    assert runtime.inventory_loaded()
    assert runtime.host_ids() == ["router1", "router2"]


@pytest.mark.asyncio
async def test_genja_from_settings_async_accepts_async_python_inventory_plugin_manager():
    manager = genja.PluginManager()
    manager.register_plugin(AsyncInventoryPlugin())
    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="python_async_inventory"),
        runner=genja.RunnerConfig(plugin="serial"),
    )

    runtime = await genja.Genja.from_settings_async(settings, plugin_manager=manager)

    assert runtime.inventory_loaded()
    assert runtime.host_ids() == ["router1", "router2"]
    assert runtime.settings().inventory.plugin == "python_async_inventory"


@pytest.mark.asyncio
async def test_genja_from_settings_file_async_accepts_async_python_inventory_plugin_manager(
    tmp_path,
):
    settings_path = tmp_path / "settings.yaml"
    settings_path.write_text(
        "inventory:\n  plugin: python_async_inventory\nrunner:\n  plugin: serial\n"
    )
    manager = genja.PluginManager()
    manager.register_plugin(AsyncInventoryPlugin())

    runtime = await genja.Genja.from_settings_file_async(
        str(settings_path),
        plugin_manager=manager,
    )

    assert runtime.inventory_loaded()
    assert runtime.host_ids() == ["router1", "router2"]
    assert runtime.settings().inventory.plugin == "python_async_inventory"


@pytest.mark.asyncio
async def test_genja_from_settings_async_rejects_sync_only_inventory_plugin():
    manager = genja.PluginManager()
    manager.register_plugin(StaticInventoryPlugin())
    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="python_inventory"),
    )

    with pytest.raises(ValueError, match="sync inventory plugin 'python_inventory'"):
        await genja.Genja.from_settings_async(settings, plugin_manager=manager)


@pytest.mark.asyncio
async def test_genja_from_settings_file_async_rejects_sync_only_inventory_plugin(
    tmp_path,
):
    settings_path = tmp_path / "settings.yaml"
    settings_path.write_text("inventory:\n  plugin: python_inventory\n")
    manager = genja.PluginManager()
    manager.register_plugin(StaticInventoryPlugin())

    with pytest.raises(ValueError, match="sync inventory plugin 'python_inventory'"):
        await genja.Genja.from_settings_file_async(
            str(settings_path),
            plugin_manager=manager,
        )


@pytest.mark.asyncio
async def test_genja_from_settings_rejects_async_only_inventory_plugin():
    manager = genja.PluginManager()
    manager.register_plugin(AsyncInventoryPlugin())
    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="python_async_inventory"),
    )

    with pytest.raises(
        ValueError, match="async inventory plugin 'python_async_inventory'"
    ):
        genja.Genja.from_settings(settings, plugin_manager=manager)


@pytest.mark.asyncio
async def test_genja_from_settings_async_returns_missing_inventory_plugin_error():
    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="missing_inventory"),
    )

    with pytest.raises(ValueError, match="plugin 'missing_inventory' not found"):
        await genja.Genja.from_settings_async(settings)


@pytest.mark.asyncio
async def test_genja_from_settings_async_validates_programmatic_settings():
    settings = genja.Settings(
        ssh=genja.SSHConfig(config_file="/nonexistent/genja/ssh_config"),
    )

    with pytest.raises(ValueError, match="failed to validate runtime settings"):
        await genja.Genja.from_settings_async(settings)


@task(name="runtime_backup")
class RuntimeBackupTask:
    def start(self, task, host, context):
        return TaskSuccessResult(
            changed=True,
            summary=f"runtime handled {host.hostname}",
            messages=[TaskMessage(level=TaskMessageLevel.INFO, text=task.name)],
            metadata={"platform": host.platform},
        )


@task(name="runtime_async_backup")
class RuntimeAsyncBackupTask:
    async def start_async(self, task, host, context):
        await asyncio.sleep(0)
        return TaskSuccessResult(
            summary=f"async runtime handled {host.hostname}",
            metadata={"has_connection": context.has_connection()},
        )


@task(name="runtime_child")
class RuntimeChildTask:
    def start(self, task, host, context):
        return TaskSuccessResult(
            summary=f"child handled {host.hostname}",
            metadata={"has_connection": context.has_connection()},
        )


@task(
    name="runtime_parent",
    sub_tasks=[RuntimeChildTask],
)
class RuntimeParentTask:
    def start(self, task, host, context):
        return TaskSuccessResult(
            summary=f"parent handled {host.hostname}",
            metadata={"has_connection": context.has_connection()},
        )


@task(name="runtime_connection", connection_plugin_name="ssh")
class RuntimeConnectionTask:
    def start(self, task, host, context):
        assert isinstance(context.connection(), TaskConnection)
        connection = context.connection()
        return TaskSuccessResult(
            summary=f"connected to {host.hostname}",
            metadata={
                "connection_alive": connection.is_alive(),
                "connection_hostname": connection.key.hostname,
            },
        )


def test_genja_runtime_runs_python_task_definition():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
        "router2": Host(hostname="10.0.0.2", platform="ios"),
    }).with_runner("serial")
    results = (runtime.run_task(RuntimeBackupTask)).task_results[0]
    data = results.to_dict()
    summary = results.host_summary()

    assert results.task_name == "runtime_backup"
    assert results.passed_hosts == ["router1", "router2"]
    assert results.failed_hosts == []
    assert results.skipped_hosts == []
    assert summary == {"passed": 2, "failed": 0, "skipped": 0, "total": 2}
    assert data["task_name"] == "runtime_backup"
    assert (
        data["hosts"]["router1"]["outcome"]["passed"]["summary"]
        == "runtime handled 10.0.0.1"
    )
    assert (
        data["hosts"]["router2"]["outcome"]["passed"]["metadata"]["platform"] == "ios"
    )


def test_genja_runtime_run_task_async_awaits_async_python_task():
    async def run_case():
        runtime = genja.Genja.from_hosts({
            "router1": Host(hostname="10.0.0.1", platform="ios"),
            "router2": Host(hostname="10.0.0.2", platform="ios"),
        }).with_runner("serial")
        return (await runtime.run_task_async(RuntimeAsyncBackupTask)).task_results[0]

    results = asyncio.run(run_case())

    assert results.task_name == "runtime_async_backup"
    assert results.passed_hosts == ["router1", "router2"]
    assert results.failed_hosts == []
    assert results.skipped_hosts == []
    data = results.to_dict()
    assert (
        data["hosts"]["router1"]["outcome"]["passed"]["summary"]
        == "async runtime handled 10.0.0.1"
    )


def test_genja_runtime_run_tasks_async_preserves_order():
    async def run_case():
        runtime = genja.Genja.from_hosts({
            "router1": Host(hostname="10.0.0.1", platform="ios"),
            "router2": Host(hostname="10.0.0.2", platform="ios"),
        }).with_runner("serial")
        tasks = genja.Tasks()
        tasks.add_task(RuntimeBackupTask)
        tasks.add_task(RuntimeAsyncBackupTask)
        return (
            await runtime.run_tasks_async(
                tasks,
                run_options=genja.TaskRunOptions(max_depth=1),
            )
        ).task_results

    results = asyncio.run(run_case())

    assert [result.task_name for result in results] == [
        "runtime_backup",
        "runtime_async_backup",
    ]
    assert results[0].passed_hosts == ["router1", "router2"]
    assert results[1].passed_hosts == ["router1", "router2"]


def test_genja_runtime_run_task_async_supports_asyncio_gather():
    async def run_case():
        runtime = genja.Genja.from_hosts({
            "router1": Host(hostname="10.0.0.1", platform="ios"),
        }).with_runner("serial")
        first, second = await asyncio.gather(
            runtime.run_task_async(RuntimeBackupTask),
            runtime.run_task_async(RuntimeAsyncBackupTask),
        )
        return first.task_results[0], second.task_results[0]

    first, second = asyncio.run(run_case())

    assert first.task_name == "runtime_backup"
    assert second.task_name == "runtime_async_backup"
    assert first.passed_hosts == ["router1"]
    assert second.passed_hosts == ["router1"]


def test_genja_runtime_runs_ordered_task_list_with_nested_subtasks():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
        "router2": Host(hostname="10.0.0.2", platform="ios"),
    }).with_runner("serial")
    tasks = genja.Tasks()
    tasks.add_task(RuntimeBackupTask)
    tasks.add_task(RuntimeParentTask)

    assert len(tasks) == 2
    assert tasks[0].name == "runtime_backup"
    assert tasks[-1].name == "runtime_parent"
    assert [task.name for task in tasks.to_list()] == [
        "runtime_backup",
        "runtime_parent",
    ]

    results = (
        runtime.run_tasks(tasks, run_options=genja.TaskRunOptions(max_depth=1))
    ).task_results

    assert [result.task_name for result in results] == [
        "runtime_backup",
        "runtime_parent",
    ]
    assert results[0].passed_hosts == ["router1", "router2"]
    assert results[1].passed_hosts == ["router1", "router2"]

    parent_data = results[1].to_dict(raw=True)
    assert "runtime_child" in parent_data["sub_tasks"]
    assert parent_data["sub_tasks"]["runtime_child"]["hosts"]["router1"]["outcome"][
        "Passed"
    ]["metadata"] == {"has_connection": False}


def test_python_invocation_can_select_subtask_continuation():
    child_starts = []

    @task(name="continuation_child")
    class Child:
        def start(self, task, host, context):
            child_starts.append(host.hostname)
            return TaskSuccessResult(summary="child ran")

    @task(name="continuation_parent", sub_tasks=[Child])
    class Parent:
        def start(self, task, host, context):
            return TaskFailureResult(message="parent failed")

    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    }).with_runner("serial")

    default = (
        runtime.run_task(Parent, run_options=genja.TaskRunOptions(max_depth=1))
    ).task_results[0]
    default_child = default.to_dict(raw=True)["sub_tasks"]["continuation_child"]
    assert (
        default_child["hosts"]["router1"]["outcome"]["Skipped"]["reason"]
        == "parent_not_successful"
    )
    assert child_starts == []

    always = (
        runtime.run_task(
            Parent,
            run_options=genja.TaskRunOptions(
                max_depth=1,
                subtask_continuation=genja.SubtaskContinuation.ALWAYS,
            ),
        )
    ).task_results[0]
    always_child = always.to_dict(raw=True)["sub_tasks"]["continuation_child"]
    assert "Passed" in always_child["hosts"]["router1"]["outcome"]
    assert child_starts == ["10.0.0.1"]


def test_genja_runtime_run_tasks_rejects_plain_task_iterable():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    }).with_runner("serial")

    try:
        (
            runtime.run_tasks(
                [RuntimeBackupTask, RuntimeParentTask],
                run_options=genja.TaskRunOptions(max_depth=1),
            )
        ).task_results
    except ValueError as err:
        assert "tasks must be a genja.Tasks instance" in str(err)
    else:
        raise AssertionError("plain task iterables should be rejected")


def test_task_results_to_dict_normalizes_non_raw_and_preserves_raw_shape():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    }).with_runner("serial")
    results = (runtime.run_task(RuntimeBackupTask)).task_results[0]

    normalized = results.to_dict()
    raw = results.to_dict(raw=True)

    assert (
        normalized["hosts"]["router1"]["outcome"]["passed"]["summary"]
        == "runtime handled 10.0.0.1"
    )
    assert (
        raw["hosts"]["router1"]["outcome"]["Passed"]["summary"]
        == "runtime handled 10.0.0.1"
    )


def test_genja_inventory_accessors_expose_host_payloads():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
        "router2": Host(hostname="10.0.0.2", port=2222, platform="nxos"),
    })

    inventory = runtime.inventory()
    raw_hosts = runtime.hosts_raw()
    inventory_hosts = runtime.iter_inventory_hosts()

    assert inventory["router1"]["hostname"] == "10.0.0.1"
    assert raw_hosts["router2"]["platform"] == "nxos"
    assert inventory_hosts == [
        ("router1", inventory["router1"]),
        ("router2", inventory["router2"]),
    ]


def test_inventory_models_serialize_to_expected_python_payloads():
    inventory = Inventory(
        hosts={
            "router1": InventoryHost(
                hostname="10.0.0.1",
                platform="ios",
                groups=["core"],
                data={"site": "a"},
            )
        },
        groups={
            "core": Group(
                platform="ios",
                data={"role": "core"},
            )
        },
        defaults=Defaults(
            username="admin",
            port=22,
        ),
    )

    data = inventory.to_dict()

    assert data["hosts"]["router1"]["groups"] == ["core"]
    assert data["groups"]["core"]["data"] == {"role": "core"}
    assert data["defaults"] == {"username": "admin", "port": 22}


def test_genja_from_inventory_preserves_groups_and_defaults():
    runtime = genja.Genja.from_inventory(
        Inventory(
            hosts={
                "router1": InventoryHost(
                    hostname="10.0.0.1",
                    groups=["core"],
                )
            },
            groups={
                "core": Group(
                    platform="ios",
                    data={"role": "core"},
                )
            },
            defaults=Defaults(
                username="admin",
                port=22,
            ),
        )
    )

    inventory_full = runtime.inventory_full()
    inventory_raw = runtime.inventory_raw()

    assert inventory_full["hosts"]["router1"]["groups"] == ["core"]
    assert inventory_full["groups"]["core"]["platform"] == "ios"
    assert inventory_raw["defaults"]["username"] == "admin"
    assert inventory_raw["defaults"]["port"] == 22


def test_genja_filter_accessors_and_execution_respect_selected_hosts():
    runtime = genja.Genja.from_hosts({
        "router1": Host(
            hostname="10.0.0.1",
            platform="ios",
            data={"site": {"role": "core"}},
        ),
        "router2": Host(
            hostname="10.0.0.2",
            platform="nxos",
            data={"site": {"role": "edge"}},
        ),
    }).with_runner("serial")

    filtered = runtime.filter_by_key_value("data.site.role", "^core$")
    results = (filtered.run_task(RuntimeBackupTask)).task_results[0]

    assert results.passed_hosts == ["router1"]
    assert filtered.inventory()["router2"]["hostname"] == "10.0.0.2"
    assert filtered.hosts_raw()["router1"]["platform"] == "ios"


def test_genja_filter_hosts_accepts_simple_predicate_and_preserves_original():
    runtime = genja.Genja.from_hosts({
        "router1": {"hostname": "10.0.0.1", "platform": "ios"},
        "router2": {"hostname": "10.0.0.2", "platform": "nxos"},
    })

    filtered = runtime.filter_hosts(lambda host: host["platform"] == "ios")

    assert filtered.host_ids() == ["router1"]
    assert runtime.host_ids() == ["router1", "router2"]


def test_genja_filter_hosts_supports_multi_field_and_nested_predicates():
    runtime = genja.Genja.from_hosts({
        "router1": {
            "hostname": "10.0.0.1",
            "platform": "ios",
            "data": {"site": {"name": "lab-a"}, "priority": 10},
        },
        "router2": {
            "hostname": "10.0.0.2",
            "platform": "ios",
            "data": {"site": {"name": "lab-b"}, "priority": 20},
        },
        "router3": {
            "hostname": "10.0.0.3",
            "platform": "nxos",
            "data": {"site": {"name": "lab-a"}, "priority": 30},
        },
    })

    filtered = runtime.filter_hosts(
        lambda host: (
            host["platform"] == "ios"
            and host["data"]["site"]["name"] == "lab-b"
            and host["data"]["priority"] >= 20
        )
    )

    assert filtered.host_ids() == ["router2"]


def test_genja_filter_hosts_chains_with_existing_filters_and_truthiness():
    runtime = genja.Genja.from_hosts({
        "router1": {
            "hostname": "10.0.0.1",
            "platform": "ios",
            "data": {"role": "core"},
        },
        "router2": {
            "hostname": "10.0.0.2",
            "platform": "ios",
            "data": {"role": "edge"},
        },
        "router3": {
            "hostname": "10.0.0.3",
            "platform": "nxos",
            "data": {"role": "core"},
        },
    })

    filtered = (
        runtime
        .filter_by_key("platform")
        .filter_by_key_value("platform", "^ios$")
        .filter_hosts(lambda host: host["data"]["role"] == "edge")
    )

    assert filtered.host_ids() == ["router2"]


def test_genja_filter_hosts_rejects_non_callable_predicate():
    runtime = genja.Genja.from_hosts({
        "router1": {"hostname": "10.0.0.1", "platform": "ios"},
    })

    with pytest.raises(TypeError, match="predicate must be callable"):
        runtime.filter_hosts("not callable")


def test_genja_filter_hosts_predicate_exceptions_include_host_context():
    runtime = genja.Genja.from_hosts({
        "router1": {"hostname": "10.0.0.1", "platform": "ios"},
        "router2": {"hostname": "10.0.0.2", "platform": "nxos"},
    })

    def predicate(host):
        if host["platform"] == "nxos":
            raise RuntimeError("unsupported platform")
        return False

    with pytest.raises(ValueError, match="router2.*unsupported platform"):
        runtime.filter_hosts(predicate)


def test_genja_runtime_hides_depth_from_python_task_context():
    runtime = genja.Genja.from_hosts({
        "router1": Host(hostname="10.0.0.1", platform="ios"),
    }).with_runner("serial")
    results = (
        runtime.run_task(
            RuntimeParentTask,
            run_options=genja.TaskRunOptions(max_depth=1),
        )
    ).task_results[0]
    data = results.to_dict(raw=True)

    assert data["hosts"]["router1"]["outcome"]["Passed"]["metadata"] == {
        "has_connection": False
    }

    child_results = data["sub_tasks"]["runtime_child"]
    assert child_results["hosts"]["router1"]["outcome"]["Passed"]["metadata"] == {
        "has_connection": False
    }


def test_genja_runtime_passes_python_connection_into_runtime_context():
    plugins = genja.PluginManager()
    plugins.register_plugin(ConnectionPlugin())

    runtime = genja.Genja.from_hosts(
        {
            "router1": Host(
                hostname="10.0.0.1",
                port=22,
                username="admin",
                password="secret",
                platform="ios",
            ),
        },
        plugin_manager=plugins,
    ).with_runner("serial")
    results = (runtime.run_task(RuntimeConnectionTask)).task_results[0]
    data = results.to_dict()

    assert results.passed_hosts == ["router1"], data["hosts"]["router1"]
    assert data["hosts"]["router1"]["outcome"]["passed"]["metadata"] == {
        "connection_alive": True,
        "connection_hostname": "router1",
    }


def test_connection_execution_metadata_is_preserved_in_raw_and_normalized_results():
    plugins = genja.PluginManager()
    plugins.register_plugin(ConnectionPlugin())
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="10.0.0.1")}, plugin_manager=plugins
    ).with_runner("serial")
    first = (runtime.run_task(RuntimeConnectionTask)).task_results[0]
    raw = first.to_dict(raw=True)["hosts"]["router1"]["execution_metadata"]
    normal = first.to_dict()["hosts"]["router1"]["execution_metadata"]
    assert raw["connection"] == normal["connection"]
    assert normal["attempts"] == 1
    assert normal["connection"]["attempts"] == 1
    assert normal["connection"]["outcome"] == "opened"
    assert "cleanup" not in normal["connection"]
    assert "recovered" not in normal["connection"]
    assert "retry_exhausted" not in normal["connection"]
    second = (runtime.run_task(RuntimeConnectionTask)).task_results[0].to_dict()
    cached = second["hosts"]["router1"]["execution_metadata"]["connection"]
    assert cached["attempts"] == 1
    assert cached["cache_reused"] is False
    assert cached["outcome"] == "opened"
    assert "last_failure" not in cached
    assert "recovered" not in cached
    assert "retry_exhausted" not in cached
    no_connection = (runtime.run_task(RuntimeBackupTask)).task_results[0].to_dict()
    assert "connection" not in no_connection["hosts"]["router1"]["execution_metadata"]


def test_genja_runtime_opens_python_connection_for_dry_run():
    calls: list[str] = []

    @task(
        name="runtime_connection_dry_run",
        connection_plugin_name="ssh",
        supports_dry_run=True,
    )
    class RuntimeConnectionDryRunTask:
        def start(self, task, host, context):
            calls.append("start")
            return TaskSuccessResult(summary="started")

        def dry_run(self, task, host, context):
            calls.append("dry_run")
            assert task.supports_dry_run is True
            assert context.dry_run is True
            assert isinstance(context.connection(), TaskConnection)
            connection = context.connection()
            return TaskSuccessResult(
                changed=True,
                summary=f"would connect to {host.hostname}",
                metadata={
                    "connection_alive": connection.is_alive(),
                    "connection_hostname": connection.key.hostname,
                },
            )

    plugins = genja.PluginManager()
    plugins.register_plugin(ConnectionPlugin())

    runtime = genja.Genja.from_hosts(
        {
            "router1": Host(
                hostname="10.0.0.1",
                port=22,
                username="admin",
                password="secret",
                platform="ios",
            ),
        },
        plugin_manager=plugins,
    ).with_runner("serial")
    results = (
        runtime.run_task(
            RuntimeConnectionDryRunTask,
            run_options=genja.TaskRunOptions(dry_run=True),
        )
    ).task_results[0]
    data = results.to_dict()

    assert calls == ["dry_run"]
    assert data["hosts"]["router1"]["execution_metadata"]["dry_run"] is True
    assert results.passed_hosts == ["router1"], data["hosts"]["router1"]
    assert data["hosts"]["router1"]["outcome"]["passed"]["metadata"] == {
        "connection_alive": True,
        "connection_hostname": "router1",
    }


def test_genja_builder_registers_plugin_and_builds_runtime():
    runtime = (
        genja.Genja
        .builder({
            "router1": Host(
                hostname="10.0.0.1",
                port=22,
                username="admin",
                password="secret",
                platform="ios",
            ),
        })
        .with_plugin(ConnectionPlugin())
        .with_runner("serial")
        .build()
    )

    results = (runtime.run_task(RuntimeConnectionTask)).task_results[0]
    assert results.passed_hosts == ["router1"], results.to_dict()
