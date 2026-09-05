#!/usr/bin/env python3
"""Isolate known host-dependent Linux test inputs after Cargo launches tests."""

import os
from pathlib import Path
import resource
import subprocess
import sys
import tempfile


def main():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    # Detach from any interactive controlling terminal so PTY-based TUI tests
    # read their own slave window size instead of /dev/tty, and interactive
    # subshells in Command::output() never stop on SIGTTIN.
    try:
        os.setsid()
    except OSError:
        pass
    if os.isatty(0):
        devnull = os.open(os.devnull, os.O_RDONLY)
        try:
            os.dup2(devnull, 0)
        finally:
            os.close(devnull)
    env = os.environ.copy()
    # Binary lookup helpers must resolve the binary, not this Cargo runner.
    env.pop("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER", None)
    # Headless TUI tests must not probe the developer's live desktop clipboard
    # or inherit terminal geometry overrides.
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "COLUMNS", "LINES"):
        env.pop(key, None)
    program = Path(sys.argv[1]).name
    if program.startswith("codex_http_client-"):
        # Cargo injects a CA path even when the invoking shell has none. These
        # tests exercise native trust-store behavior and set their own CA cases.
        env.pop("SSL_CERT_FILE", None)
        env.pop("CODEX_CA_CERTIFICATE", None)
    # Host model-provider keys would replace credentials that scenarios assign
    # to their own executors, and would enable opt-in live API tests.
    for key in ("OPENAI_API_KEY", "CODEX_API_KEY"):
        env.pop(key, None)
    core_scenarios = env.get("CARGO_PKG_NAME") == "codex-core" and program.startswith(
        "all-"
    )
    if core_scenarios:
        # Each executor test sets its own sandbox markers. The launching harness
        # must not supply a network-disabled marker to unrestricted shell cases.
        env.pop("CODEX_SANDBOX_NETWORK_DISABLED", None)
    # These tests launch real binaries or daemon entry points. One that misses
    # BETTER_CODEX_HOME must not reach the developer's credentials or daemon.
    launches_codex = env.get("CARGO_PKG_NAME") in {
        "codex-app-server-daemon",
        "codex-cli",
    }
    if launches_codex:
        env.pop("BETTER_CODEX_HOME", None)
    if (
        program.startswith(("codex_skills_extension-", "codex_core-"))
        or core_scenarios
        or launches_codex
    ):
        # Use separate roots: fixtures can create a .git marker at TMPDIR's
        # parent, and host-installed skills must not enter discovery assertions.
        # Executor shell snapshots read startup files from HOME, which can export
        # host credentials over the environment a core scenario configured.
        temp_parent = "/var/tmp"
        if not os.access(temp_parent, os.W_OK):
            fallback = Path("/tmp/better-codex-test-roots")
            fallback.mkdir(parents=True, exist_ok=True)
            temp_parent = str(fallback)
        with tempfile.TemporaryDirectory(
            prefix="better-codex-test-", dir=temp_parent
        ) as home:
            original = Path(env["HOME"])
            env.setdefault("CARGO_HOME", str(original / ".cargo"))
            env.setdefault("RUSTUP_HOME", str(original / ".rustup"))
            env["HOME"] = home
            temp = Path(home) / "tmp"
            temp.mkdir()
            env["TMPDIR"] = str(temp)
            return subprocess.run(sys.argv[1:], env=env).returncode
    os.execvpe(sys.argv[1], sys.argv[1:], env)


if __name__ == "__main__":
    sys.exit(main())
