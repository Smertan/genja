"""Public workflows joining retention, maintenance, reporting, and shutdown."""

import asyncio
from collections import Counter

import genja
import pytest
from genja.task import Host, TaskSuccessResult, task
from tests.fixtures.retention_runtime import retention_runtime


@pytest.mark.asyncio
@pytest.mark.parametrize("expiry", [False, True], ids=["capacity", "expiry"])
async def test_retained_connection_reuses_retires_reopens_and_shuts_down(expiry):
    runtime, created, closed, events = retention_runtime(
        2,
        genja.CoreConfig(
            connection_idle_timeout=1 if expiry else 60,
            max_idle_connections=None if expiry else 1,
            reuse_connections_across_runs=True,
        ),
    )
    seen = {}

    @task(name="lifecycle_read", connection_plugin_name="ssh")
    class Read:
        async def start_async(self, task, host, context):
            connection = context.connection()
            token = await connection.execute_command_async("session identity")
            seen.setdefault(connection.key.hostname, []).append(token)
            return TaskSuccessResult()

    first = runtime.filter_hosts(lambda host: host["hostname"] == "192.0.2.1")
    other = runtime.filter_hosts(lambda host: host["hostname"] == "192.0.2.2")
    warm = await first.run_task_async(Read)
    frozen = warm.cleanup
    original = frozen["entries"][0]["generation"]
    assert warm.cleanup_summary()["retained"] == 1
    reuse = await first.run_task_async(Read)
    assert reuse.cleanup["entries"][0]["generation"] == original
    assert len(set(seen["router0"])) == 1
    if not expiry:
        await other.run_task_async(Read)
    assert await asyncio.to_thread(events["router0"].wait, 5)
    revisit = await first.with_runner("serial").run_task_async(Read)
    latest = revisit.cleanup["entries"][0]["generation"]
    assert latest != original
    assert len(set(seen["router0"])) == 2
    assert revisit.task_results[0].host_summary()["passed"] == 1
    shutdown = await other.shutdown_async()
    assert shutdown["pending_tasks"] == shutdown["pending_openings"] == []
    assert {entry["disposition"] for entry in shutdown["entries"]} == {"closed"}
    assert latest in {entry["generation"] for entry in shutdown["entries"]}
    assert created == ({"router0": 2} if expiry else {"router0": 2, "router1": 1})
    assert Counter(closed) == Counter(created)
    assert warm.cleanup == frozen
    assert warm.task_results[0].host_summary()["passed"] == 1
    assert await runtime.shutdown_async(timeout=180) == shutdown
    with pytest.raises(ValueError):
        await first.run_task_async(Read)


@pytest.mark.asyncio
async def test_default_large_inventory_keeps_one_generation_across_root_gaps_until_finalization():
    runtime, created, closed, _ = retention_runtime(80)
    seen = {}

    @task(name="default_lifecycle_read", connection_plugin_name="ssh")
    class Read:
        async def start_async(self, task, host, context):
            connection = context.connection()
            token = await connection.execute_command_async("session identity")
            seen.setdefault(connection.key.hostname, []).append(token)
            return TaskSuccessResult()

    @task(name="default_lifecycle_gap")
    class Gap:
        async def start_async(self, task, host, context):
            await asyncio.sleep(0.001)
            return TaskSuccessResult()

    tasks = genja.Tasks()
    for root in [Read, Gap, Read]:
        tasks.add_task(root)
    run = await asyncio.wait_for(runtime.run_tasks_async(tasks), 10)
    assert [root.task_name for root in run.task_results] == [
        "default_lifecycle_read",
        "default_lifecycle_gap",
        "default_lifecycle_read",
    ]
    assert all(root.host_summary()["passed"] == 80 for root in run.task_results)
    assert run.cleanup_summary()["total"] == run.cleanup_summary()["closed"] == 80
    assert len(created) == len(seen) == 80
    assert all(count == 1 for count in created.values())
    assert all(len(tokens) == 2 and len(set(tokens)) == 1 for tokens in seen.values())
    assert Counter(closed) == Counter(created)
    assert (await runtime.shutdown_async())["entries"] == []


@pytest.mark.asyncio
async def test_two_plugins_on_one_host_keep_distinct_sessions_and_cleanup_entries():
    created = Counter()
    closed = []
    seen = []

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
            closed.append((self.key.hostname, self.key.plugin_name))
            return self.key

    class Plugin:
        group = "ConnectionPlugin"

        def __init__(self, name):
            self.name = name

        def create(self, key):
            created[self.name] += 1
            return Session(key, f"{self.name}/{created[self.name]}")

    @task(name="lifecycle_ssh", connection_plugin_name="ssh")
    class Ssh:
        async def start_async(self, task, host, context):
            seen.append(await context.connection().execute_command_async("identity"))
            return TaskSuccessResult()

    @task(name="lifecycle_api", connection_plugin_name="api")
    class Api:
        async def start_async(self, task, host, context):
            seen.append(await context.connection().execute_command_async("identity"))
            return TaskSuccessResult()

    plugins = genja.PluginManager()
    for name in ["ssh", "api"]:
        plugins.register_plugin(Plugin(name))
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        plugin_manager=plugins,
    ).with_runner("serial")
    tasks = genja.Tasks()
    for root in [Ssh, Api, Ssh]:
        tasks.add_task(root)
    run = await runtime.run_tasks_async(tasks)
    assert seen == ["ssh/1", "api/1", "ssh/1"]
    assert all(root.host_summary()["passed"] == 1 for root in run.task_results)
    assert run.cleanup_summary()["total"] == run.cleanup_summary()["closed"] == 2
    assert {entry["hostname"] for entry in run.cleanup_details()} == {"router1"}
    assert {entry["plugin_name"] for entry in run.cleanup_details()} == {"ssh", "api"}
    assert created == {"ssh": 1, "api": 1}
    assert Counter(closed) == {("router1", "ssh"): 1, ("router1", "api"): 1}
    assert (await runtime.shutdown_async())["entries"] == []
