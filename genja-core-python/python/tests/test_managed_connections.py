import asyncio
import threading

import pytest

import genja
from genja.connection import ConnectionKey
from genja.task import Host, TaskConnection, TaskSuccessResult, task


def make_runtime(plugin, settings=None):
    plugins = genja.PluginManager()
    plugins.register_plugin(plugin)
    return genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        plugin_manager=plugins,
        settings=settings,
    ).with_runner("serial")


@pytest.mark.parametrize("async_close", [False, True])
@pytest.mark.parametrize("fail_close", [False, True])
@pytest.mark.parametrize("reason", ["idle_expiry", "idle_capacity"])
@pytest.mark.asyncio
async def test_configured_idle_maintenance_closes_python_sessions_in_background(
    async_close, fail_close, reason
):
    closed = threading.Event()
    closes = []

    class Session:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            pass

        def is_alive(self):
            return True

        def close(self):
            def complete():
                closes.append(self.key)
                closed.set()
                if fail_close:
                    raise RuntimeError("idle close failed")
                return self.key

            if async_close:

                async def finish():
                    await asyncio.sleep(0)
                    return complete()

                return finish()
            return complete()

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            return Session(key)

    @task(name="idle_expiry", connection_plugin_name="ssh")
    class Read:
        def start(self, task, host, context):
            assert context.connection() is not None
            return TaskSuccessResult()

    runtime = make_runtime(
        Plugin(),
        genja.Settings(
            core=genja.CoreConfig(
                reuse_connections_across_runs=True,
                **(
                    {"connection_idle_timeout": 0.05}
                    if reason == "idle_expiry"
                    else {"max_idle_connections": 0, "connection_idle_timeout": 60}
                ),
            )
        ),
    )
    try:
        run = await runtime.run_task_async(Read)
    except genja.RunError as error:
        assert fail_close
        run = error.run_results
    results = run.task_results[0]
    assert results.host_summary()["passed"] == 1
    assert await asyncio.to_thread(closed.wait, 3)
    assert len(closes) == 1
    assert results.host_summary()["passed"] == 1
    if fail_close:
        later = (
            (await runtime.run_task_async(Read))
            .task_results[0]
            .to_dict()["hosts"]["router1"]
        )
        assert "failed" in later["outcome"]
        close = later["execution_metadata"]["connection"]["cleanup"]["close"]
        assert close["reason"] == reason
        assert "idle close failed" in close["error"]["message"]


@pytest.mark.asyncio
@pytest.mark.parametrize("workers", [1, 4])
async def test_python_idle_capacity_is_shared_across_hosts_independently_of_workers(
    workers,
):
    closed = threading.Event()
    keys = []

    class Session:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            pass

        def is_alive(self):
            return True

        def close(self):
            keys.append(self.key)
            closed.set()
            return self.key

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            return Session(key)

    @task(name="capacity_read", connection_plugin_name="ssh")
    class Read:
        def start(self, task, host, context):
            assert context.connection() is not None
            return TaskSuccessResult()

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1"), "router2": Host(hostname="192.0.2.2")},
        settings=genja.Settings(
            core=genja.CoreConfig(max_idle_connections=1),
            runner=genja.RunnerConfig(plugin="threaded", worker_count=workers),
        ),
        plugin_manager=plugins,
    )
    results = (await runtime.run_task_async(Read)).task_results[0]
    assert results.host_summary()["passed"] == 2
    assert await asyncio.to_thread(closed.wait, 3)
    assert len(keys) == 2
    assert runtime.settings().core.connection_idle_timeout is None


def test_connection_retained_by_python_task_expires_after_execution():
    retained = []

    class Session:
        def __init__(self, key):
            self.key = key
            self.alive = False

        def open(self, params):
            self.alive = True

        def is_alive(self):
            return self.alive

        def execute_command(self, command):
            return f"output:{command}"

        def close(self):
            self.alive = False
            return self.key

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            return Session(key)

    @task(name="retain_connection", connection_plugin_name="ssh")
    class RetainConnection:
        def start(self, task, host, context):
            connection = context.connection()
            assert isinstance(connection, TaskConnection)
            assert connection.key == ConnectionKey(
                hostname="router1", plugin_name="ssh"
            )
            assert connection.execute_command("show version") == "output:show version"
            retained.append(connection)
            return TaskSuccessResult()

    runtime = make_runtime(Plugin())
    result = (runtime.run_task(RetainConnection)).task_results[0]
    assert result.host_summary()["passed"] == 1
    with pytest.raises(RuntimeError, match="access expired"):
        retained[0].execute_command("show version")
    with pytest.raises(RuntimeError, match="access expired"):
        retained[0].is_alive()
    assert not hasattr(retained[0], "open")
    assert not hasattr(retained[0], "close")


@pytest.mark.asyncio
async def test_concurrent_python_invocations_serialize_managed_command_operations():
    state = {"created": 0, "active": 0, "max_active": 0, "commands": 0}
    lock = threading.Lock()

    class Session:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            pass

        def is_alive(self):
            return True

        async def execute_command(self, command):
            with lock:
                state["active"] += 1
                state["max_active"] = max(state["max_active"], state["active"])
            try:
                await asyncio.sleep(0.01)
                return command
            finally:
                with lock:
                    state["active"] -= 1
                    state["commands"] += 1

        def close(self):
            return self.key

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            with lock:
                state["created"] += 1
            return Session(key)

    @task(name="managed_command", connection_plugin_name="ssh")
    class Command:
        async def start_async(self, task, host, context):
            connection = context.connection()
            assert (
                await connection.execute_command_async("show version") == "show version"
            )
            return TaskSuccessResult()

    runtime = make_runtime(Plugin())
    results = await asyncio.gather(
        runtime.run_task_async(Command), runtime.run_task_async(Command)
    )
    assert all(
        result.task_results[0].host_summary()["passed"] == 1 for result in results
    )
    assert state == {"created": 1, "active": 0, "max_active": 1, "commands": 2}
