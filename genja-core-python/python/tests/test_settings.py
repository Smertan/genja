import json
from pathlib import Path
import sys

import genja
import pytest


def test_core_retention_defaults_and_explicit_none():
    for core in [
        genja.CoreConfig(),
        genja.CoreConfig(
            connection_idle_timeout=None,
            max_idle_connections=None,
            reuse_connections_across_runs=False,
        ),
    ]:
        assert core.connection_idle_timeout is None
        assert core.max_idle_connections is None
        assert core.reuse_connections_across_runs is False


@pytest.mark.parametrize("maximum", [None, 0, 10_000, sys.maxsize * 2 + 1])
def test_core_retention_settings_survive_files_views_and_runner_switch(
    tmp_path, maximum
):
    core = genja.CoreConfig(
        True,
        connection_idle_timeout=0.125,
        max_idle_connections=maximum,
        reuse_connections_across_runs=True,
    )
    runtime = genja.Genja.from_hosts(
        {}, settings=genja.Settings(core=core)
    ).with_runner("serial")
    view = runtime.filter_hosts(lambda host: True).with_runner("threaded")
    for actual in [core, runtime.settings().core, view.settings().core]:
        assert actual.raise_on_error is True
        assert actual.connection_idle_timeout == 0.125
        assert actual.max_idle_connections == maximum
        assert actual.reuse_connections_across_runs is True
    for extension in ["json", "yaml"]:
        path = tmp_path / f"settings.{extension}"
        path.write_text(
            json.dumps({
                "core": {
                    "raise_on_error": True,
                    "connection_idle_timeout": 0.125,
                    "max_idle_connections": maximum,
                    "reuse_connections_across_runs": True,
                }
            })
        )
        loaded = genja.Settings.from_file(str(path)).core
        assert loaded.connection_idle_timeout == core.connection_idle_timeout
        assert loaded.max_idle_connections == maximum
        assert loaded.reuse_connections_across_runs is True
    with pytest.raises(AttributeError):
        core.connection_idle_timeout = None
    with pytest.raises(AttributeError):
        core.max_idle_connections = None
    with pytest.raises(AttributeError):
        core.reuse_connections_across_runs = False


@pytest.mark.parametrize(
    "value",
    [
        0,
        -1,
        True,
        False,
        float("nan"),
        float("inf"),
        -float("inf"),
        1e-300,
        1e300,
        "120",
        [],
        {},
    ],
)
def test_core_idle_timeout_rejects_invalid_values(value):
    with pytest.raises(ValueError, match="connection_idle_timeout"):
        genja.CoreConfig(connection_idle_timeout=value)


@pytest.mark.parametrize("value", [-1, True, False, 1.0, 1.5, "64", 1 << 128, [], {}])
def test_core_idle_capacity_requires_a_nonnegative_integer(value):
    with pytest.raises(ValueError, match="max_idle_connections"):
        genja.CoreConfig(max_idle_connections=value)


@pytest.mark.parametrize("value", [None, 0, 1, "true", "false"])
def test_core_cross_run_reuse_requires_a_boolean(value):
    with pytest.raises((TypeError, ValueError), match="reuse_connections_across_runs"):
        genja.CoreConfig(
            connection_idle_timeout=120, reuse_connections_across_runs=value
        )


def test_core_cross_run_reuse_requires_positive_idle_expiry():
    with pytest.raises(ValueError, match="requires a positive connection_idle_timeout"):
        genja.CoreConfig(reuse_connections_across_runs=True)
    with pytest.raises(ValueError, match="requires a positive connection_idle_timeout"):
        genja.CoreConfig(
            connection_idle_timeout=None, reuse_connections_across_runs=True
        )
    assert (
        genja.CoreConfig(connection_idle_timeout=1e-9).connection_idle_timeout == 1e-9
    )
    assert genja.CoreConfig(max_idle_connections=0).max_idle_connections == 0


@pytest.mark.parametrize("extension", ["json", "yaml"])
@pytest.mark.parametrize(
    "field, value",
    [
        ("connection_idle_timeout", 0),
        ("connection_idle_timeout", True),
        ("connection_idle_timeout", "120"),
        ("max_idle_connections", 1.5),
        ("max_idle_connections", False),
        ("max_idle_connections", "64"),
        ("reuse_connections_across_runs", "true"),
        ("reuse_connections_across_runs", 1),
        ("reuse_connections_across_runs", True),
    ],
)
def test_core_retention_file_errors_identify_the_invalid_field(
    tmp_path, extension, field, value
):
    path = tmp_path / f"settings.{extension}"
    path.write_text(json.dumps({"core": {field: value}}))
    with pytest.raises(ValueError, match=field):
        genja.Settings.from_file(str(path))


def test_runner_rejects_zero_connection_attempts():
    with pytest.raises(
        ValueError, match="max_connection_attempts must be greater than zero"
    ):
        genja.RunnerConfig(max_connection_attempts=0)


def test_runner_connection_timeout_defaults_and_preserves_runner_switch():
    assert genja.RunnerConfig().connection_timeout is None
    assert genja.RunnerConfig(connection_timeout=None).connection_timeout is None
    settings = genja.Settings(runner=genja.RunnerConfig(connection_timeout=0.25))
    assert settings.runner.connection_timeout == 0.25
    assert "connection_timeout=Some(0.25)" in repr(settings.runner)
    runtime = genja.Genja.from_hosts({}, settings=settings).with_runner("serial")
    assert runtime.settings().runner.connection_timeout == 0.25


def test_runner_switch_preserves_task_deadline_and_retry_settings():
    settings = genja.Settings(
        runner=genja.RunnerConfig(
            task_timeout=3.0,
            task_retry=genja.RunnerTaskRetryConfig(
                allow=True, max_attempts=4, delay_ms=7
            ),
            connection_timeout=0.25,
            cleanup_timeout=0.5,
        )
    )
    runtime = genja.Genja.from_hosts({}, settings=settings).with_runner("serial")
    runner = runtime.settings().runner
    assert runner.task_timeout == 3.0
    assert runner.task_retry.allow is True
    assert runner.task_retry.max_attempts == 4
    assert runner.task_retry.delay_ms == 7
    assert runner.connection_timeout == 0.25
    assert runner.cleanup_timeout == 0.5


@pytest.mark.parametrize(
    "value", [0, -1, True, False, float("nan"), float("inf"), 1e100, 1e-100, "bad"]
)
def test_runner_connection_timeout_rejects_invalid_values(value):
    with pytest.raises(ValueError, match="connection_timeout"):
        genja.RunnerConfig(connection_timeout=value)


def test_runner_cleanup_timeout_defaults_and_preserves_runner_switch():
    assert genja.RunnerConfig().cleanup_timeout == 5.0
    assert genja.RunnerConfig(cleanup_timeout=None).cleanup_timeout == 5.0
    settings = genja.Settings(runner=genja.RunnerConfig(cleanup_timeout=0.25))
    assert settings.runner.cleanup_timeout == 0.25
    assert "cleanup_timeout=0.25" in repr(settings.runner)
    runtime = genja.Genja.from_hosts({}, settings=settings).with_runner("serial")
    assert runtime.settings().runner.cleanup_timeout == 0.25


@pytest.mark.parametrize(
    "value", [0, -1, True, False, float("nan"), float("inf"), 1e100, 1e-100, "bad"]
)
def test_runner_cleanup_timeout_rejects_invalid_values(value):
    with pytest.raises(ValueError, match="cleanup_timeout"):
        genja.RunnerConfig(cleanup_timeout=value)


def test_settings_from_file_loads_yaml():
    settings_file = Path(__file__).parent / "fixtures" / "settings.yaml"
    settings = genja.Settings.from_file(str(settings_file))

    assert settings.core.raise_on_error is False
    assert settings.inventory.plugin == "FileInventoryPlugin"
    assert settings.inventory.options.hosts_file == "./inventory/hosts.yaml"
    assert settings.inventory.transform_function_options is None
    assert settings.ssh.config_file is None
    assert settings.runner.plugin == "threaded"
    assert settings.runner.worker_count == 10
    assert settings.runner.task_retry.allow is True
    assert settings.runner.task_retry.max_attempts == 4
    assert settings.runner.task_retry.delay_ms == 250
    assert settings.logging.level == "info"
    assert settings.logging.max_file_count == 10


def test_runner_retry_policy_can_be_selected_during_initialization():
    runner = genja.RunnerConfig(
        task_retry=genja.RunnerTaskRetryConfig(
            allow=True,
            max_attempts=6,
            delay_ms=1000,
            policy=genja.TaskRetryPolicyKind.EXPONENTIAL,
            factor=3,
            max_delay_ms=60_000,
        )
    )

    assert runner.task_retry.policy == "exponential"
    assert runner.task_retry.factor == 3
    assert runner.task_retry.max_delay_ms == 60_000

    with pytest.raises(ValueError, match="factor.*max_delay_ms"):
        genja.RunnerTaskRetryConfig(policy="exponential", factor=1, max_delay_ms=0)


def test_settings_can_be_constructed_programmatically():
    settings = genja.Settings(
        core=genja.CoreConfig(raise_on_error=True),
        inventory=genja.InventoryConfig(
            plugin="custom-inventory",
            options=genja.OptionsConfig(
                hosts_file="./hosts.yaml",
                groups_file="./groups.yaml",
            ),
            transform_function="normalize_inventory",
            transform_function_options={"suffix": "-lab"},
        ),
        ssh=genja.SSHConfig(config_file="./ssh_config"),
        runner=genja.RunnerConfig(
            plugin="serial",
            worker_count=2,
            max_task_depth=4,
            max_connection_attempts=5,
            task_retry=genja.RunnerTaskRetryConfig(
                allow=True,
                max_attempts=3,
                delay_ms=250,
            ),
        ),
        logging=genja.LoggingConfig(
            enabled=False,
            level="debug",
            log_file="./genja.log",
            to_console=False,
            file_size=4096,
            max_file_count=3,
        ),
    )

    assert settings.core.raise_on_error is True
    assert settings.inventory.plugin == "custom-inventory"
    assert settings.inventory.options.hosts_file == "./hosts.yaml"
    assert settings.inventory.options.groups_file == "./groups.yaml"
    assert settings.inventory.options.defaults_file is None
    assert settings.inventory.transform_function == "normalize_inventory"
    assert settings.inventory.transform_function_options == {"suffix": "-lab"}
    assert settings.ssh.config_file == "./ssh_config"
    assert settings.runner.plugin == "serial"
    assert settings.runner.worker_count == 2
    assert settings.runner.max_task_depth == 4
    assert settings.runner.max_connection_attempts == 5
    assert settings.runner.task_retry.allow is True
    assert settings.runner.task_retry.max_attempts == 3
    assert settings.runner.task_retry.delay_ms == 250
    assert settings.logging.enabled is False
    assert settings.logging.level == "debug"
    assert settings.logging.log_file == "./genja.log"
    assert settings.logging.to_console is False
    assert settings.logging.file_size == 4096
    assert settings.logging.max_file_count == 3


def test_programmatic_settings_preserve_omitted_defaults():
    defaults = genja.Settings()
    settings = genja.Settings(
        runner=genja.RunnerConfig(plugin="serial"),
        logging=genja.LoggingConfig(level="debug"),
    )

    assert settings.core.raise_on_error == defaults.core.raise_on_error
    assert settings.inventory.plugin == defaults.inventory.plugin
    assert settings.runner.plugin == "serial"
    assert settings.runner.worker_count == defaults.runner.worker_count
    assert settings.runner.max_task_depth == defaults.runner.max_task_depth
    assert (
        settings.runner.max_connection_attempts
        == defaults.runner.max_connection_attempts
    )
    assert settings.runner.task_retry.allow == defaults.runner.task_retry.allow
    assert (
        settings.runner.task_retry.max_attempts
        == defaults.runner.task_retry.max_attempts
    )
    assert settings.runner.task_retry.delay_ms == defaults.runner.task_retry.delay_ms
    assert settings.logging.enabled == defaults.logging.enabled
    assert settings.logging.level == "debug"
    assert settings.logging.log_file == defaults.logging.log_file


def test_programmatic_runner_retry_omitted_fields_use_defaults():
    defaults = genja.Settings()
    settings = genja.Settings(
        runner=genja.RunnerConfig(
            task_retry=genja.RunnerTaskRetryConfig(
                allow=True,
                delay_ms=500,
            ),
        )
    )

    assert settings.runner.task_retry.allow is True
    assert (
        settings.runner.task_retry.max_attempts
        == defaults.runner.task_retry.max_attempts
    )
    assert settings.runner.task_retry.delay_ms == 500


def test_old_python_runner_retry_names_are_unavailable():
    assert not hasattr(genja, "RunnerRetryConfig")
    assert not hasattr(genja.RunnerConfig(), "retry")

    with pytest.raises(TypeError):
        genja.RunnerConfig(retry=genja.RunnerTaskRetryConfig(allow=True))


def test_programmatic_settings_are_accepted_by_runtime():
    settings = genja.Settings(runner=genja.RunnerConfig(plugin="serial"))

    runtime = genja.Genja.from_hosts({}, settings=settings)

    assert runtime.settings().runner.plugin == "serial"


def test_programmatic_settings_validate_ssh_config(tmp_path):
    ssh_config = tmp_path / "ssh_config"
    ssh_config.write_text("not a valid ssh config\n")
    settings = genja.Settings(ssh=genja.SSHConfig(config_file=str(ssh_config)))

    with pytest.raises(ValueError, match="invalid settings"):
        settings.validate()

    with pytest.raises(ValueError, match="invalid SSH config"):
        settings.ssh.validate()


def test_runtime_rejects_invalid_programmatic_ssh_config(tmp_path):
    ssh_config = tmp_path / "ssh_config"
    ssh_config.write_text("not a valid ssh config\n")
    settings = genja.Settings(ssh=genja.SSHConfig(config_file=str(ssh_config)))

    with pytest.raises(ValueError, match="failed to validate runtime settings"):
        genja.Genja.from_hosts({}, settings=settings)


def test_inventory_transform_function_options_are_exposed(tmp_path):
    settings_file = tmp_path / "settings.yaml"
    settings_file.write_text(
        "\n".join([
            "inventory:",
            "  plugin: FileInventoryPlugin",
            "  options:",
            "    hosts_file: ./hosts.yaml",
            "  transform_function: normalize_inventory",
            "  transform_function_options:",
            "    suffix: -lab",
            "    defaults:",
            "      platform: linux",
        ])
    )

    settings = genja.Settings.from_file(str(settings_file))

    assert settings.inventory.transform_function == "normalize_inventory"
    assert settings.inventory.transform_function_options == {
        "suffix": "-lab",
        "defaults": {"platform": "linux"},
    }


def test_settings_from_file_rejects_unknown_fields(tmp_path):
    settings_file = tmp_path / "settings.yaml"
    settings_file.write_text(
        "\n".join([
            "runner:",
            "  worker_counts: 10",
        ])
    )

    with pytest.raises(ValueError, match="worker_counts"):
        genja.Settings.from_file(str(settings_file))
