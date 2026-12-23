"""Child process exercising the runnable application helper, not pytest's signals."""

import asyncio
import atexit
import importlib.util
import logging
from pathlib import Path
import signal
import sys
import threading


def main(mode):
    logging.basicConfig(level=logging.INFO)
    if mode == "late_cleanup":

        def observe_late_cleanup():
            # Registered before Genja imports, so its exit fence runs first.
            report = runtime.shutdown()
            assert {entry["disposition"] for entry in report["entries"]} == {"failed"}
            assert closed == []
            print("LATE_CLEANUP_REFUSED", flush=True)

        atexit.register(observe_late_cleanup)

    before_library = (signal.getsignal(signal.SIGINT), signal.getsignal(signal.SIGTERM))
    import genja
    from genja.task import Host, TaskSuccessResult, task

    assert before_library == (
        signal.getsignal(signal.SIGINT),
        signal.getsignal(signal.SIGTERM),
    )
    example = (
        Path(__file__).resolve().parents[4]
        / "genja/examples/python/shutdown_observation.py"
    )
    before_import = (signal.getsignal(signal.SIGINT), signal.getsignal(signal.SIGTERM))
    spec = importlib.util.spec_from_file_location(
        "application_shutdown_example", example
    )
    application = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = application
    spec.loader.exec_module(application)
    assert before_import == (
        signal.getsignal(signal.SIGINT),
        signal.getsignal(signal.SIGTERM),
    )

    def previous_handler(signum, frame):
        raise AssertionError("application helper did not install its own handler")

    signal.signal(signal.SIGINT, previous_handler)
    signal.signal(signal.SIGTERM, previous_handler)
    starts = []
    closed = []

    class Session:
        def __init__(self, key):
            self.key = key

        def open(self, params):
            pass

        def is_alive(self):
            return True

        def close(self):
            closed.append(self.key.hostname)
            print("CLOSED", flush=True)
            if mode == "error":
                raise ConnectionError("controlled application close failure")
            return self.key

    class Plugin:
        name = "ssh"
        group = "ConnectionPlugin"

        def create(self, key):
            return Session(key)

    plugins = genja.PluginManager()
    plugins.register_plugin(Plugin())
    runtime = genja.Genja.from_hosts(
        {f"router{index}": Host(hostname="192.0.2.1") for index in range(2)},
        settings=genja.Settings(
            core=genja.CoreConfig(
                shutdown_timeout=0.08
                if mode in ("pending", "blocking", "cancel")
                else 5,
                connection_idle_timeout=60,
                reuse_connections_across_runs=mode != "error",
            ),
            runner=genja.RunnerConfig(plugin="serial", worker_count=1),
        ),
        plugin_manager=plugins,
    )
    assert signal.getsignal(signal.SIGINT) is previous_handler
    assert signal.getsignal(signal.SIGTERM) is previous_handler

    async def watch_admission():
        while True:
            try:
                runtime._context_enter_native(True)
            except ValueError:
                print("ADMISSION_STOPPED", flush=True)
                return
            await asyncio.sleep(0.001)

    def cancel_invocation():
        for invocation in asyncio.all_tasks():
            if invocation.get_name() == "application-invocation":
                invocation.cancel("application cancellation")
                return
        raise AssertionError("application invocation not found")

    if mode == "blocking":

        @task(name="blocking_interrupt_work", connection_plugin_name="ssh")
        class Work:
            def start(self, task, host, context):
                starts.append(host.hostname)
                print("READY", flush=True)
                threading.Event().wait(60)
                return TaskSuccessResult()

    else:

        @task(name="interrupt_work", connection_plugin_name="ssh")
        class Work:
            async def start_async(self, task, host, context):
                starts.append(host.hostname)
                if mode in ("normal", "error", "late_cleanup"):
                    return TaskSuccessResult()
                loop = asyncio.get_running_loop()
                asyncio.create_task(watch_admission())
                release = asyncio.Event()
                if mode == "drain":

                    def accept_release():
                        sys.stdin.readline()
                        loop.remove_reader(sys.stdin.fileno())
                        release.set()

                    loop.add_reader(sys.stdin.fileno(), accept_release)
                if mode == "cancel":
                    loop.call_soon(cancel_invocation)
                print("READY", flush=True)
                try:
                    await release.wait()
                except asyncio.CancelledError:
                    # Actual work can ignore cancellation; the report must say pending.
                    print("CANCELLATION_IGNORED", flush=True)
                    await asyncio.Event().wait()
                print("BODY_FINISHED", flush=True)
                return TaskSuccessResult()

    if mode == "late_cleanup":
        run = runtime.run_task(Work)
        assert run.cleanup_summary()["retained"] == 2
        return

    try:
        run, report = application.run_application(runtime, Work)
    except BaseException as error:
        if mode == "error":
            assert isinstance(error, genja.RunError)
            assert error.run_results.task_results[0].host_summary()["passed"] == 2
            assert error.run_results.cleanup_summary()["failed"] == 2
            print("ORIGINAL_RUN_ERROR", flush=True)
        elif mode == "cancel":
            assert isinstance(error, asyncio.CancelledError)
            print("ORIGINAL_CANCELLATION", flush=True)
        else:
            assert isinstance(error, KeyboardInterrupt), repr(error)
        if not hasattr(error, "genja_shutdown_report"):
            assert mode == "force"
            assert signal.getsignal(signal.SIGINT) is previous_handler
            assert signal.getsignal(signal.SIGTERM) is previous_handler
            raise SystemExit(130)
        report = error.genja_shutdown_report
    else:
        assert mode == "normal"
        assert run.task_results[0].host_summary()["passed"] == 2
    assert signal.getsignal(signal.SIGINT) is previous_handler
    assert signal.getsignal(signal.SIGTERM) is previous_handler
    assert runtime.shutdown() == report  # Re-observe without a second summary.
    print(f"STARTS={len(starts)}", flush=True)
    print(f"CLOSES={len(closed)}", flush=True)
    print("HANDLERS_RESTORED", flush=True)


if __name__ == "__main__":
    main(sys.argv[1])
