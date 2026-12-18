"""Retention regressions across runtime invocations and filtered views."""

import asyncio
import threading

import genja
import pytest
from genja.task import (
    Host,
    IdempotencyCheckResult,
    IdempotencyMode,
    TaskSuccessResult,
    task,
)


def _runtime(host_count, core=None):
    created = {}
    closed = []
    events = {f"router{index}": threading.Event() for index in range(host_count)}
    lock = threading.Lock()

    class Session:
        def __init__(self, key, token):
            self.key = key
            self.token = token
            self.alive = False

        def open(self, params):
            self.alive = True

        def is_alive(self):
            return self.alive

        def execute_command(self, command):
            assert self.alive
            return self.token

        def close(self):
            self.alive = False
            with lock:
                closed.append(self.key.hostname)
            events[self.key.hostname].set()
            return self.key

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            with lock:
                created[key.hostname] = created.get(key.hostname, 0) + 1
                token = f"{key.hostname}/{created[key.hostname]}"
            return Session(key, token)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {
            f"router{index}": Host(hostname=f"192.0.2.{index + 1}")
            for index in range(host_count)
        },
        settings=genja.Settings(
            core=core or genja.CoreConfig(),
            runner=genja.RunnerConfig(plugin="threaded", worker_count=2),
        ),
        plugin_manager=plugins,
    )
    return runtime, created, closed, events


@pytest.mark.asyncio
@pytest.mark.parametrize("runner", ["serial", "threaded"])
async def test_async_checks_and_commands_use_caller_loop_without_deadline(runner):
    runtime, created, _, _ = _runtime(2)
    runtime = runtime.with_runner(runner)
    caller_loop = asyncio.get_running_loop()
    checks = []
    bodies = []

    @task(
        name="retention_loop_identity",
        connection_plugin_name="ssh",
        idempotency=IdempotencyMode.CHECK,
    )
    class Read:
        async def check_async(self, task, host, context):
            assert asyncio.get_running_loop() is caller_loop
            checks.append(await context.connection().execute_command_async("check"))
            return IdempotencyCheckResult.change_required()

        async def start_async(self, task, host, context):
            assert asyncio.get_running_loop() is caller_loop
            bodies.append(await context.connection().execute_command_async("read"))
            return TaskSuccessResult()

    result = await asyncio.wait_for(runtime.run_task_async(Read), 5)
    assert result.host_summary()["passed"] == 2
    assert sorted(checks) == sorted(bodies)
    assert len(checks) == 2
    assert created == {"router0": 1, "router1": 1}


@pytest.mark.asyncio
async def test_unlimited_large_inventory_reuses_sessions_across_filtered_revisits():
    runtime, created, closed, _ = _runtime(80)
    seen = {}
    caller_loop = asyncio.get_running_loop()

    @task(name="retention_inventory_read", connection_plugin_name="ssh")
    class Read:
        async def start_async(self, task, host, context):
            assert asyncio.get_running_loop() is caller_loop
            connection = context.connection()
            token = await connection.execute_command_async("session identity")
            seen.setdefault(connection.key.hostname, []).append(token)
            return TaskSuccessResult()

    first_addresses = {f"192.0.2.{index + 1}" for index in range(40)}
    first = runtime.filter_hosts(lambda host: host["hostname"] in first_addresses)
    other = runtime.filter_hosts(lambda host: host["hostname"] not in first_addresses)
    for view in [first, other, first.with_runner("serial")]:
        result = await asyncio.wait_for(view.run_task_async(Read), 10)
        assert result.host_summary()["passed"] == 40
    assert len(created) == 80
    assert all(count == 1 for count in created.values())
    assert len(seen) == 80
    assert sum(len(tokens) for tokens in seen.values()) == 120
    assert all(len(set(tokens)) == 1 for tokens in seen.values())
    assert closed == []


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "limits",
    [
        {"connection_idle_timeout": 0.02},
        {"max_idle_connections": 0},
        {"connection_idle_timeout": 0.02, "max_idle_connections": 0},
    ],
    ids=["expiry", "capacity", "combined"],
)
async def test_concurrent_filtered_runs_protect_shared_usage_during_other_host_cleanup(
    limits,
):
    runtime, created, closed, events = _runtime(2, genja.CoreConfig(**limits))
    view = runtime.filter_hosts(lambda host: host["hostname"] == "192.0.2.1")
    other = runtime.filter_hosts(lambda host: host["hostname"] == "192.0.2.2")
    entered = [asyncio.Event(), asyncio.Event()]
    release = [asyncio.Event(), asyncio.Event()]
    tokens = []
    caller_loop = asyncio.get_running_loop()

    def hold(index):
        @task(name=f"retention_hold_{index}", connection_plugin_name="ssh")
        class Hold:
            async def start_async(self, task, host, context):
                assert asyncio.get_running_loop() is caller_loop
                connection = context.connection()
                tokens.append(
                    await connection.execute_command_async("session identity")
                )
                entered[index].set()
                await release[index].wait()
                assert (
                    await connection.execute_command_async("still alive") == tokens[0]
                )
                return TaskSuccessResult()

        return Hold

    @task(name="retention_unrelated", connection_plugin_name="ssh")
    class Read:
        async def start_async(self, task, host, context):
            await context.connection().execute_command_async("session identity")
            return TaskSuccessResult()

    pending = []
    try:
        pending.append(asyncio.create_task(view.run_task_async(hold(0))))
        await asyncio.wait_for(entered[0].wait(), 3)
        pending.append(
            asyncio.create_task(view.with_runner("serial").run_task_async(hold(1)))
        )
        await asyncio.wait_for(entered[1].wait(), 3)
        result = await asyncio.wait_for(other.run_task_async(Read), 3)
        assert result.host_summary()["passed"] == 1
        assert await asyncio.to_thread(events["router1"].wait, 3)
        assert not events["router0"].is_set()
        assert len(set(tokens)) == 1
        release[0].set()
        first = await asyncio.wait_for(pending[0], 3)
        assert first.host_summary()["passed"] == 1
        assert not pending[1].done()
        assert not events["router0"].is_set()
        release[1].set()
        second = await asyncio.wait_for(pending[1], 3)
        assert second.host_summary()["passed"] == 1
        assert await asyncio.to_thread(events["router0"].wait, 3)
        assert created == {"router0": 1, "router1": 1}
        assert sorted(closed) == ["router0", "router1"]
    finally:
        for gate in release:
            gate.set()
        await asyncio.wait_for(asyncio.gather(*pending, return_exceptions=True), 3)
