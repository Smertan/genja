class TestConnection:
    __test__ = False

    def __init__(self, key):
        self.key = key
        self.alive = False
        self.opened_with: dict[str, object] | None = None

    def open(self, params):
        self.opened_with = params.to_dict()
        self.alive = True

    def close(self):
        self.alive = False
        return self.key

    def is_alive(self):
        return self.alive


class ConnectionPlugin:
    name = "ssh"

    group = "ConnectionPlugin"

    def create(self, key):
        return TestConnection(key)


class AsyncConnection:
    def __init__(self, key):
        self.key = key
        self.alive = False
        self.opened_with: dict[str, object] | None = None

    async def open(self, params):
        self.opened_with = params.to_dict()
        self.alive = True

    async def execute_command(self, command):
        assert self.opened_with is not None
        return f"{self.opened_with['hostname']}:{command}"

    async def close(self):
        self.alive = False
        return self.key

    async def is_alive(self):
        return self.alive


class AsyncConnectionPlugin:
    name = "async_ssh"

    group = "ConnectionPlugin"

    def create(self, key):
        return AsyncConnection(key)


class ClosePolicyConnection:
    def __init__(self, key, mode):
        self.key = key
        self.mode = mode

    def close(self):
        if self.mode.startswith("async_"):
            return self._close_async()
        return self._close_result()

    async def _close_async(self):
        return self._close_result()

    def _close_result(self):
        if self.mode.endswith("error"):
            try:
                raise ValueError("close root cause")
            except ValueError as cause:
                raise RuntimeError("close hook failed") from cause
        if self.mode.endswith("none"):
            return None
        if self.mode.endswith("invalid"):
            return 42
        if self.mode.endswith("dict"):
            return self.key.to_dict()
        return self.key


class ClosePolicyPlugin:
    def __init__(self, mode):
        self.mode = mode

    def create(self, key):
        if self.mode == "missing":
            raise RuntimeError("factory failed")
        return ClosePolicyConnection(key, self.mode)
