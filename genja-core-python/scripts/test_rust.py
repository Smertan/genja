"""Run PyO3 Rust tests with the selected Python interpreter and its Linux library."""

import os
import subprocess
import sys
import sysconfig


def main() -> int:
    env = os.environ.copy()
    env["PYO3_PYTHON"] = sys.executable
    # A recreated .venv keeps the same executable path. Explicitly invalidate
    # PyO3's cached interpreter configuration when its version or base changes.
    env["PYO3_ENVIRONMENT_SIGNATURE"] = "|".join(
        (
            env.get("PYO3_ENVIRONMENT_SIGNATURE", ""),
            sys.implementation.name,
            str(sys.version_info),
            sys.base_prefix,
            str(sysconfig.get_config_var("LIBDIR")),
        )
    )
    if sys.platform.startswith("linux"):
        library_dir = sysconfig.get_config_var("LIBDIR")
        if library_dir:
            existing = env.get("LD_LIBRARY_PATH")
            env["LD_LIBRARY_PATH"] = (
                os.pathsep.join((library_dir, existing)) if existing else library_dir
            )
    command = [
        "cargo",
        "test",
        "-p",
        "genja-core-python",
        "--lib",
        "--",
        "--test-threads=1",
        *sys.argv[1:],
    ]
    return subprocess.run(command, env=env).returncode


if __name__ == "__main__":
    raise SystemExit(main())
