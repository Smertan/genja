import logging

import genja


def test_rust_log_records_are_forwarded_to_python_logging(caplog, monkeypatch):
    monkeypatch.setenv("GENJA_LOGGING_TO_CONSOLE", "not-a-bool")

    with caplog.at_level(logging.WARNING):
        genja.Settings()

    assert any(
        record.levelno == logging.WARNING
        and record.name == "genja_core.settings.env_defaults"
        and 'Invalid GENJA_LOGGING_TO_CONSOLE value "not-a-bool"; using default false'
        in record.message
        for record in caplog.records
    )


def test_cleanup_logging_honors_python_level_changes_after_first_record(caplog):
    runtime = genja.Genja.from_hosts({}).with_runner("serial")

    with caplog.at_level(logging.WARNING, logger="genja.cleanup"):
        first = runtime.run_tasks(genja.Tasks())
    with caplog.at_level(logging.INFO, logger="genja.cleanup"):
        visible = runtime.run_tasks(genja.Tasks())
    with caplog.at_level(logging.WARNING, logger="genja.cleanup"):
        last = runtime.run_tasks(genja.Tasks())

    messages = [
        record.getMessage()
        for record in caplog.records
        if record.name == "genja.cleanup"
    ]
    for run in (first, last):
        assert not any(
            f"run_id={run.cleanup['run_id']} " in message for message in messages
        )
    matching = [
        message
        for message in messages
        if f"run_id={visible.cleanup['run_id']} " in message
    ]
    assert len(matching) == 1
    assert "total=0 closed=0 failed=0" in matching[0]
