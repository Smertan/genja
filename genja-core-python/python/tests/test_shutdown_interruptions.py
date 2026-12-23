"""Actual Unix signals target isolated applications rather than pytest's process."""

import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import sys
import threading
import time

import pytest

pytestmark = pytest.mark.skipif(
    os.name != "posix", reason="Unix process signal delivery"
)


class ApplicationProcess:
    def __init__(self, mode):
        environment = os.environ.copy()
        source = str(Path(__file__).resolve().parents[1])
        environment["PYTHONPATH"] = (
            source + os.pathsep + environment.get("PYTHONPATH", "")
        )
        self.process = subprocess.Popen(
            [
                sys.executable,
                "-X",
                "faulthandler",
                "-u",
                "-m",
                "tests.fixtures.shutdown_application",
                mode,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=environment,
        )
        self.lines = queue.Queue()
        self.output = []
        self.errors = []
        self.stdout_reader = threading.Thread(target=self._read_stdout, daemon=True)
        self.stderr_reader = threading.Thread(target=self._read_stderr, daemon=True)
        self.stdout_reader.start()
        self.stderr_reader.start()

    def _read_stdout(self):
        for line in self.process.stdout:
            self.lines.put(line.rstrip("\n"))

    def _read_stderr(self):
        self.errors.extend(self.process.stderr.readlines())

    def wait_line(self, prefix):
        deadline = time.monotonic() + 10
        while True:
            try:
                line = self.lines.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty:
                pytest.fail(
                    f"waiting for {prefix}: {self.output}; {''.join(self.errors)}"
                )
            self.output.append(line)
            if line.startswith(prefix):
                return

    def finish(self):
        status = self.process.wait(timeout=10)
        self.stdout_reader.join(timeout=5)
        self.stderr_reader.join(timeout=5)
        assert not self.stdout_reader.is_alive()
        assert not self.stderr_reader.is_alive()
        while not self.lines.empty():
            self.output.append(self.lines.get_nowait())
        if status < 0 and status != -signal.SIGKILL:
            output = "\n".join(self.output)
            errors = "".join(self.errors)
            pytest.fail(
                f"application terminated by signal {-status}\n"
                f"stdout:\n{output}\nstderr:\n{errors}",
                pytrace=False,
            )
        return status

    def report(self):
        reports = [
            line.removeprefix("shutdown report: ")
            for line in self.output
            if line.startswith("shutdown report: ")
        ]
        assert len(reports) == 1, (self.output, self.errors)
        assert "".join(self.errors).count("finished shutdown:") == 1
        return json.loads(reports[0])

    def __enter__(self):
        return self

    def __exit__(self, *args):
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait(timeout=5)
        self.stdout_reader.join(timeout=5)
        self.stderr_reader.join(timeout=5)
        self.process.stdin.close()
        self.process.stdout.close()
        self.process.stderr.close()


@pytest.mark.parametrize("mode", ["normal", "error"])
def test_application_attempts_shutdown_after_normal_and_failed_runs(mode):
    with ApplicationProcess(mode) as child:
        assert child.finish() == 0, (child.output, child.errors)
        report = child.report()
        assert report["pending_tasks"] == report["pending_openings"] == []
        assert len(report["entries"]) == 2
        assert {entry["disposition"] for entry in report["entries"]} == {
            "failed" if mode == "error" else "closed"
        }
        assert "HANDLERS_RESTORED" in child.output
        if mode == "error":
            assert "ORIGINAL_RUN_ERROR" in child.output


@pytest.mark.parametrize("interrupt", [signal.SIGINT, signal.SIGTERM])
def test_application_interrupt_drains_work_and_skips_queued_hosts(interrupt):
    with ApplicationProcess("drain") as child:
        child.wait_line("READY")
        child.process.send_signal(interrupt)
        child.wait_line("shutdown requested:")
        child.wait_line("ADMISSION_STOPPED")
        child.process.stdin.write("release\n")
        child.process.stdin.flush()
        assert child.finish() == 0, (child.output, child.errors)
        report = child.report()
        assert report["pending_tasks"] == report["pending_openings"] == []
        assert len(report["entries"]) == 1
        assert report["entries"][0]["disposition"] == "closed"
        assert child.output.index("BODY_FINISHED") < child.output.index("CLOSED")
        assert "STARTS=1" in child.output
        assert "CLOSES=1" in child.output
        assert "HANDLERS_RESTORED" in child.output


@pytest.mark.parametrize("mode", ["pending", "blocking"])
def test_application_reports_work_outside_the_shutdown_bound(mode):
    with ApplicationProcess(mode) as child:
        child.wait_line("READY")
        child.process.send_signal(signal.SIGINT)
        assert child.finish() == 0, (child.output, child.errors)
        report = child.report()
        assert len(report["pending_tasks"]) == 1
        assert report["entries"][0]["disposition"] == "deferred"
        assert report["elapsed_seconds"] < 2
        assert "STARTS=1" in child.output
        assert "CLOSES=0" in child.output
        assert "HANDLERS_RESTORED" in child.output


def test_application_cancellation_preserves_error_and_observes_actual_work():
    with ApplicationProcess("cancel") as child:
        assert child.finish() == 0, (child.output, child.errors)
        report = child.report()
        assert len(report["pending_tasks"]) == 1
        assert report["entries"][0]["disposition"] == "deferred"
        assert "ORIGINAL_CANCELLATION" in child.output
        assert "CLOSES=0" in child.output
        assert "HANDLERS_RESTORED" in child.output


def test_interpreter_exit_refuses_late_backend_cleanup_without_claiming_success():
    with ApplicationProcess("late_cleanup") as child:
        assert child.finish() == 0, (child.output, child.errors)
        assert "LATE_CLEANUP_REFUSED" in child.output
        assert "CLOSED" not in child.output


def test_further_interrupt_can_abandon_application_cleanup():
    with ApplicationProcess("force") as child:
        child.wait_line("READY")
        child.process.send_signal(signal.SIGINT)
        child.wait_line("ADMISSION_STOPPED")
        child.process.send_signal(signal.SIGINT)
        assert child.finish() == 130, (child.output, child.errors)
        # No assertion that destructors or connection close callbacks ran.


def test_sigkill_has_no_graceful_cleanup_guarantee():
    with ApplicationProcess("force") as child:
        child.wait_line("READY")
        child.process.kill()
        assert child.finish() == -signal.SIGKILL
