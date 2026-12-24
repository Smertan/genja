# Python Examples

These examples use the shared host inventory in `genja/examples/inventory`.

Install the Python package from the repository before running them locally:

```bash
cd genja-core-python
maturin develop
cd ..
```

Then run examples from any working directory:

```bash
python /path/to/genja/genja/examples/python/basic_runtime.py
python /path/to/genja/genja/examples/python/filter_hosts.py
python /path/to/genja/genja/examples/python/run_task.py
python /path/to/genja/genja/examples/python/run_task_tree.py
python /path/to/genja/genja/examples/python/task_registration.py
python /path/to/genja/genja/examples/python/shutdown_observation.py
```

The shutdown example uses a local task and needs no device inventory. Its
application-owned `run_application` helper catches Ctrl-C and Unix SIGTERM,
observes Genja shutdown on the same loop, and restores its signal handlers.
It supports Python 3.10+ and uses a five-second shutdown interval so an early
interrupt quickly demonstrates pending-work reporting. Increase that example
setting to allow the two-minute task to finish. A further interrupt can abandon
cleanup. See
[Bounded Manager Shutdown](../../../docs/connection.md#bounded-manager-shutdown)
for observation limits and the corresponding Rust flow.

The same file provides `run_application_async(runtime, task_class)` for an
existing asyncio application. Await it on the caller's loop; it uses Genja's
async context manager and installs no handlers. Both helpers return
`(run, shutdown_report)` on success. The async variant raises `CleanupError` on
normal incomplete context exit; the standalone variant returns an incomplete
report for the application to inspect. Body errors and cancellation retain
their cleanup diagnostics.

The adjacent `pyproject.toml` declares `task_registration_tasks` for CLI
discovery. Install `genja-py[cli]` v0.5.x in the selected Python environment,
then run from this directory:

```bash
genja task list
genja task describe python:acme.examples.backup_config@1.0.0
genja tui
```

The wheel-installed `genja` command includes the `tui` feature.
The Rust `task_browser` example can use this same project file to show a mixed
Rust/Python list. See [Mixed Rust And Python Discovery](../../../docs/examples.md#mixed-rust-and-python-discovery).
