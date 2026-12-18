import sys
import textwrap
import asyncio

import genja
import pytest
from genja.connection import ConnectionFailureKind, ConnectionOpenError
from genja.task import Host, TaskSuccessResult, task
from tests.fixtures.connection_plugins import ConnectionPlugin


@task(name="classified_opening", connection_plugin_name="classified")
class ClassifiedOpeningTask:
    def start(self, task, host, context):
        return TaskSuccessResult(summary="connected")


def test_connection_error_enum_validation_and_public_exports():
    assert genja.ConnectionFailureKind is ConnectionFailureKind
    assert genja.ConnectionOpenError is ConnectionOpenError
    error = ConnectionOpenError("diagnostic")
    assert error.kind is ConnectionFailureKind.UNCLASSIFIED
    assert str(error) == "diagnostic"
    assert ConnectionFailureKind.TRANSIENT.value == "transient"
    for invalid in ["transient", None, 1]:
        with pytest.raises(TypeError, match="ConnectionFailureKind"):
            ConnectionOpenError("diagnostic", kind=invalid)


@pytest.mark.asyncio
@pytest.mark.parametrize("async_open", [False, True])
@pytest.mark.parametrize("invoke_async", [False, True])
@pytest.mark.parametrize(
    "failure", ["transient", "permanent", "unclassified", "ordinary", "lookalike"]
)
async def test_python_opening_failure_classification(async_open, invoke_async, failure):
    attempts = []
    closes = []

    class LookalikeError(Exception):
        kind = ConnectionFailureKind.TRANSIENT

    def opening():
        attempts.append("open")
        if failure == "transient" and len(attempts) > 1:
            return
        try:
            raise OSError("backend cause")
        except OSError as cause:
            if failure == "ordinary":
                raise RuntimeError("ordinary failure") from cause
            if failure == "lookalike":
                raise LookalikeError("lookalike failure") from cause
            raise ConnectionOpenError(
                "classified failure", kind=ConnectionFailureKind(failure)
            ) from cause

    class SyncConnection:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            opening()

        def is_alive(self):
            return True

        def close(self):
            closes.append("close")
            return self.key

    class AsyncConnection:
        def __init__(self, key):
            self.key = key

        async def open(self, params):
            await asyncio.sleep(0)
            opening()

        def is_alive(self):
            return True

        def close(self):
            closes.append("close")
            return self.key

    class Plugin:
        name = "classified"
        group = "ConnectionPlugin"

        def create(self, key):
            return AsyncConnection(key) if async_open else SyncConnection(key)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {"host": Host(hostname="127.0.0.1")}, plugin_manager=plugins
    ).with_runner("serial")
    results = (
        (await runtime.run_task_async(ClassifiedOpeningTask)).task_results[0]
        if invoke_async
        else (runtime.run_task(ClassifiedOpeningTask)).task_results[0]
    )
    host = results.to_dict(raw=True)["hosts"]["host"]
    metadata = host["execution_metadata"]
    connection = metadata["connection"]
    expected_kind = failure if failure in {"transient", "permanent"} else "unclassified"
    assert connection["last_failure"]["kind"] == expected_kind
    assert "backend cause" in connection["last_failure"]["message"]
    assert "failed in open" in connection["last_failure"]["message"]
    assert len(closes) == (2 if failure == "transient" else 1)
    close = connection["cleanup"]["close"]
    assert close["state"] == "closed"
    assert close["close_returned"] is True
    assert close["close_success"] is True
    assert "error" not in close
    normalized = results.to_dict()["hosts"]["host"]
    assert normalized["execution_metadata"]["connection"]["cleanup"]["close"] == close
    if failure == "transient":
        assert "Passed" in host["outcome"]
        assert "passed" in normalized["outcome"]
        assert connection["attempts"] == 2
        assert connection["recovered"] is True
        assert metadata["attempts"] == 1
    else:
        assert "Failed" in host["outcome"]
        assert "failed" in normalized["outcome"]
        assert (
            normalized["outcome"]["failed"]["message"]
            == host["outcome"]["Failed"]["message"]
        )
        assert connection["attempts"] == 1
        assert connection["stop_reason"] == f"{expected_kind}_failure"
        assert metadata["attempts"] == 0


@pytest.mark.parametrize("async_close", [False, True])
@pytest.mark.parametrize("close_result", ["error", "dict", "none"])
def test_failed_close_preserves_opening_failure_and_structured_diagnostics(
    async_close, close_result
):
    opens = []

    class Connection:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            opens.append("open")
            raise ConnectionOpenError(
                "opening failed", kind=ConnectionFailureKind.TRANSIENT
            )

        def close(self):
            return self.close_async() if async_close else self.close_result()

        async def close_async(self):
            return self.close_result()

        def close_result(self):
            if close_result == "dict":
                return self.key.to_dict()
            if close_result == "none":
                return None
            try:
                raise OSError("close root cause")
            except OSError as exc:
                raise ConnectionError("close hook failed") from exc

        def is_alive(self):
            return False

    class Plugin:
        name = "classified"
        group = "ConnectionPlugin"

        def create(self, key):
            return Connection(key)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {"host": Host(hostname="127.0.0.1")}, plugin_manager=plugins
    ).with_runner("serial")
    with pytest.raises(genja.RunError) as raised:
        runtime.run_task(ClassifiedOpeningTask)
    host = raised.value.run_results.task_results[0].to_dict(raw=True)["hosts"]["host"]
    assert raised.value.run_results.cleanup["entries"][0]["disposition"] == "failed"
    connection = host["execution_metadata"]["connection"]
    assert "opening failed" in connection["last_failure"]["message"]
    assert connection["attempts"] == 1
    assert connection["stop_reason"] == "cleanup_unconfirmed"
    close = connection["cleanup"]["close"]
    assert close["state"] == "failed"
    assert close["close_returned"] is True
    assert close["close_success"] is False
    assert host["outcome"]["Failed"]["details"]["connection_close"] == close
    diagnostic = close["error"]["message"]
    if close_result == "error":
        assert "close hook failed" in diagnostic
        assert "close root cause" in diagnostic
        assert "Traceback" in diagnostic
    else:
        assert "close() must return a ConnectionKey instance" in diagnostic
    assert len(opens) == 1


@pytest.mark.parametrize("async_close", [False, True])
@pytest.mark.parametrize("close_fails", [False, True])
def test_blocked_close_returns_pending_cleanup_and_late_completion_keeps_host_guard(
    async_close, close_fails
):
    import threading

    release = threading.Event()
    finished = threading.Event()
    opens = []
    closes = []

    class Connection:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            opens.append("open")
            raise ConnectionOpenError(
                "opening failed", kind=ConnectionFailureKind.TRANSIENT
            )

        def close(self):
            return self.close_async() if async_close else self.close_result()

        async def close_async(self):
            return self.close_result()

        def close_result(self):
            closes.append("close")
            try:
                assert release.wait(timeout=5), "test must release backend close"
                if close_fails:
                    raise ConnectionError("late close failure")
                return self.key
            finally:
                finished.set()

        def is_alive(self):
            return False

    class Plugin:
        name = "classified"
        group = "ConnectionPlugin"

        def create(self, key):
            return Connection(key)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {"host": Host(hostname="127.0.0.1")},
        settings=genja.Settings(runner=genja.RunnerConfig(cleanup_timeout=0.02)),
        plugin_manager=plugins,
    ).with_runner("serial")
    try:
        with pytest.raises(genja.RunError) as raised:
            runtime.run_task(ClassifiedOpeningTask)
        results = raised.value.run_results.task_results[0]
        host = results.to_dict(raw=True)["hosts"]["host"]
        connection = host["execution_metadata"]["connection"]
        assert connection["stop_reason"] == "cleanup_unconfirmed"
        close = connection["cleanup"]["close"]
        assert close["state"] == "pending"
        assert close["close_requested"] is True
        assert close["close_returned"] is False
        assert close["close_success"] is False
        assert host["outcome"]["Failed"]["details"]["connection_close"] == close
        assert "opening failed" in connection["last_failure"]["message"]
        release.set()
        assert finished.wait(timeout=5)
        later = (
            (runtime.run_task(ClassifiedOpeningTask))
            .task_results[0]
            .to_dict(raw=True)["hosts"]["host"]
        )
        assert "Skipped" in later["outcome"]
        assert opens == ["open"]
        assert closes == ["close"]
        assert results.to_dict(raw=True)["hosts"]["host"] == host
    finally:
        release.set()
        assert finished.wait(timeout=5)


def test_python_connection_timeout_reports_unconfirmed_opening():
    import threading

    release = threading.Event()
    closed = threading.Event()

    class Connection:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            release.wait()

        def close(self):
            closed.set()
            return self.key

        def is_alive(self):
            return False

    class Plugin:
        name = "classified"
        group = "ConnectionPlugin"

        def create(self, key):
            return Connection(key)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    settings = genja.Settings(
        runner=genja.RunnerConfig(connection_timeout=0.02, cleanup_timeout=0.02)
    )
    runtime = genja.Genja.from_hosts(
        {"host": Host(hostname="127.0.0.1")}, settings=settings, plugin_manager=plugins
    ).with_runner("serial")
    try:
        with pytest.raises(genja.RunError) as raised:
            runtime.run_task(ClassifiedOpeningTask)
        host = raised.value.run_results.task_results[0].to_dict(raw=True)["hosts"][
            "host"
        ]
        connection = host["execution_metadata"]["connection"]
        assert connection["attempts"] == 1
        assert connection["timeout"]["attempt_timeouts"] == 1
        assert connection["stop_reason"] == "cleanup_unconfirmed"
        assert connection["cleanup"]["local_termination_confirmed"] is False
        assert host["execution_metadata"]["attempts"] == 0
        later = (
            (runtime.run_task(ClassifiedOpeningTask))
            .task_results[0]
            .to_dict(raw=True)["hosts"]["host"]
        )
        assert "Skipped" in later["outcome"]
    finally:
        release.set()
        assert closed.wait(timeout=2)


def test_plugin_manager_register_plugin_accepts_python_connection_plugin():
    plugins = genja.PluginManager()
    plugins.register_plugin(ConnectionPlugin())

    assert "ssh" in plugins.plugin_names()
    assert ("ssh", "Connection") in plugins.plugin_names_and_groups()


def test_plugin_manager_loads_python_connections_from_pyproject(tmp_path):
    module_path = tmp_path / "connection_plugins.py"
    module_path.write_text(
        textwrap.dedent(
            """
            from tests.fixtures.connection_plugins import ConnectionPlugin as BaseConnectionPlugin

            class ConnectionPlugin(BaseConnectionPlugin):
                pass
            """
        )
    )
    pyproject_path = tmp_path / "pyproject.toml"
    pyproject_path.write_text(
        textwrap.dedent(
            """
            [tool.genja.plugins.connection]
            ssh = "connection_plugins:ConnectionPlugin"
            """
        )
    )

    sys.path.insert(0, str(tmp_path))
    try:
        plugins = genja.PluginManager()
        plugins.load_python_plugins_from_pyproject(str(pyproject_path))
    finally:
        sys.path.remove(str(tmp_path))
        sys.modules.pop("connection_plugins", None)

    assert "ssh" in plugins.plugin_names()
    assert ("ssh", "Connection") in plugins.plugin_names_and_groups()
