from __future__ import annotations

from genja.connection import ConnectionKey
from genja.task import TaskConnection, TaskRuntimeContext


def check_blocking_connection(context: TaskRuntimeContext) -> str | None:
    connection: TaskConnection | None = context.connection()
    if connection is None:
        return None
    key: ConnectionKey = connection.key
    alive: bool = connection.is_alive()
    output: str = connection.execute_command("show version")
    _ = key, alive
    return output


async def check_async_connection(context: TaskRuntimeContext) -> str | None:
    connection = context.connection()
    if connection is None:
        return None
    output: str = await connection.execute_command_async("show version")
    return output
