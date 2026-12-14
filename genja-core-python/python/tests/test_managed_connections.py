import asyncio
import threading

import pytest

import genja
from genja.connection import ConnectionKey
from genja.task import Host, TaskConnection, TaskSuccessResult, task


def make_runtime(plugin):
    plugins = genja.PluginManager()
    plugins.register_plugin(plugin)
    return genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")}, plugin_manager=plugins
    ).with_runner("serial")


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
    result = runtime.run_task(RetainConnection)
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
    assert all(result.host_summary()["passed"] == 1 for result in results)
    assert state == {"created": 1, "active": 0, "max_active": 1, "commands": 2}
