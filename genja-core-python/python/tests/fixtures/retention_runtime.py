"""Shared managed-session fixture for retention and context-exit workflows."""

import threading

import genja
from genja.task import Host


def retention_runtime(host_count, core=None, *, close_error=False):
    """Build a runtime and expose session creation, closure, and close events."""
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
            if close_error:
                raise ConnectionError("controlled finalization failure")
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
