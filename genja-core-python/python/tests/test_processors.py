import sys
import textwrap

import genja
import pytest
from tests.fixtures.processor_plugins import AuditProcessor
from genja.task import Host, TaskSuccessResult, task


@task(name="processor_backup", processors=["audit"])
class ProcessorBackupTask:
    def start(self, task, host, context):
        return TaskSuccessResult(
            summary=f"backed up {host.hostname}",
            metadata={"platform": host.platform},
        )


@pytest.mark.parametrize("runner", ["serial", "threaded"])
def test_fatal_processor_error_preserves_collected_roots_and_original_cause(runner):
    class FailingAudit(AuditProcessor):
        def on_task_finish(self, context, results):
            raise RuntimeError("controlled processor failure")

    @task(name="before_processor_failure")
    class Before:
        def start(self, task, host, context):
            return TaskSuccessResult()

    plugins = genja.PluginManager()
    plugins.register_plugin(FailingAudit())
    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="192.0.2.1")},
        plugin_manager=plugins,
    ).with_runner(runner)
    tasks = genja.Tasks()
    tasks.add_task(Before)
    tasks.add_task(ProcessorBackupTask)
    tasks.add_task(Before)
    with pytest.raises(genja.RunError) as raised:
        runtime.run_tasks(tasks)
    error = raised.value
    assert error.__cause__ is error.execution_error
    assert "controlled processor failure" in str(error.execution_error)
    assert [root.task_name for root in error.run_results.task_results] == [
        "before_processor_failure",
        "processor_backup",
    ]
    assert all(
        root.passed_hosts == ["router1"] for root in error.run_results.task_results
    )
    assert error.run_results.cleanup["entries"] == []
    assert error.run_results.cleanup_summary()["total"] == 0
    assert error.run_results.cleanup_details() == []


def test_plugin_manager_register_plugin_executes_python_processor():
    plugins = genja.PluginManager()
    processor = AuditProcessor()
    plugins.register_plugin(processor)

    runtime = genja.Genja.from_hosts(
        {"router1": Host(hostname="10.0.0.1", platform="ios")},
        plugin_manager=plugins,
    ).with_runner("serial")
    results = (runtime.run_task(ProcessorBackupTask)).task_results[0]
    data = results.to_dict()

    assert data["summary"] == "processed by audit"
    assert data["hosts"]["router1"]["outcome"]["passed"]["metadata"] == {
        "platform": "ios",
        "processor": "audit",
        "hostname": "router1",
    }
    assert processor.events == [
        ("task_start", "processor_backup", None),
        ("instance_start", "processor_backup", "router1"),
        ("instance_finish", "processor_backup", "router1"),
        ("task_finish", "processor_backup", None),
    ]


def test_plugin_manager_loads_python_processors_from_pyproject(tmp_path):
    module_path = tmp_path / "processor_plugins.py"
    module_path.write_text(
        textwrap.dedent(
            """
            from tests.fixtures.processor_plugins import AuditProcessor as BaseAuditProcessor

            class AuditProcessor(BaseAuditProcessor):
                def on_instance_finish(self, context, result):
                    data = super().on_instance_finish(context, result)
                    data["outcome"]["Passed"]["metadata"]["loaded_from"] = "pyproject"
                    return data
            """
        )
    )
    pyproject_path = tmp_path / "pyproject.toml"
    pyproject_path.write_text(
        textwrap.dedent(
            """
            [tool.genja.plugins.processor]
            audit = "processor_plugins:AuditProcessor"
            """
        )
    )

    sys.path.insert(0, str(tmp_path))
    try:
        plugins = genja.PluginManager()
        plugins.load_python_plugins_from_pyproject(str(pyproject_path))

        runtime = genja.Genja.from_hosts(
            {"router1": Host(hostname="10.0.0.1", platform="ios")},
            plugin_manager=plugins,
        ).with_runner("serial")
        results = (runtime.run_task(ProcessorBackupTask)).task_results[0]
    finally:
        sys.path.remove(str(tmp_path))
        sys.modules.pop("processor_plugins", None)

    data = results.to_dict()
    assert (
        data["hosts"]["router1"]["outcome"]["passed"]["metadata"]["loaded_from"]
        == "pyproject"
    )
