"""Prepare the shared GNU Linux Cargo environment, including restored V8 caches."""

import gzip
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys


def default_target_dir(root: Path) -> Path:
    resolved = root.resolve()
    common = subprocess.run(
        [
            "git",
            "-C",
            str(resolved),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        capture_output=True,
        text=True,
    )
    if common.returncode == 0:
        common_root = Path(common.stdout.strip()).parent
        if common_root != resolved and (common_root / "dist").is_dir():
            return common_root / "dist/cargo-target"
    return root / "codex-rs/target"


def cargo_env(root: Path) -> dict[str, str]:
    os.environ["CODEX_REPO_ROOT"] = str(root)
    sys.path.insert(0, str(root / "scripts"))
    from codex_package.v8 import cargo_v8_env

    allowed = sorted(os.sched_getaffinity(0))[:6]
    os.sched_setaffinity(0, allowed)
    env = {
        **os.environ,
        **cargo_v8_env("x86_64-unknown-linux-gnu"),
        "CARGO_BUILD_JOBS": str(len(allowed)),
        "RUST_TEST_THREADS": str(len(allowed)),
        "RAYON_NUM_THREADS": str(len(allowed)),
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER": shlex.join(
            [sys.executable, str(Path(__file__).with_name("test_runner.py"))]
        ),
    }
    # Host aws-lc installations (e.g. /usr/lib/aws-lc/libcrypto.so) shadow
    # OpenSSL's -lcrypto when crates link both aws-lc-sys and openssl-sys.
    env.setdefault("AWS_LC_SYS_USE_SYSTEM", "0")
    if "CARGO_TARGET_DIR" not in env:
        shared_target = default_target_dir(root)
        if shared_target != root / "codex-rs/target":
            env["CARGO_TARGET_DIR"] = str(shared_target)
    if (
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER" not in env
        and "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS" not in env
        and "RUSTFLAGS" not in env
        and shutil.which("clang", path=env.get("PATH"))
        and shutil.which("ld.lld", path=env.get("PATH"))
    ):
        env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER"] = "clang"
        env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"] = (
            "-C link-arg=-fuse-ld=lld"
        )
    # rust-cache prunes gn_out but can retain the build-script fingerprint.
    # Tests use the native target directory; packaging uses an explicit triple.
    if archive := env.get("RUSTY_V8_ARCHIVE"):
        target = Path(env.get("CARGO_TARGET_DIR", root / "codex-rs/target"))
        for prefix in (target, target / "x86_64-unknown-linux-gnu"):
            for profile in ("debug", "release"):
                library = prefix / profile / "gn_out/obj/librusty_v8.a"
                if not library.exists():
                    library.parent.mkdir(parents=True, exist_ok=True)
                    # Bazel builds a plain archive. Published artifacts are compressed.
                    opener = gzip.open if archive.endswith(".gz") else open
                    with opener(archive, "rb") as source, library.open("wb") as dest:
                        shutil.copyfileobj(source, dest)
    return env


def test_helpers(root: Path, env: dict[str, str]) -> None:
    command = [
        "cargo",
        "build",
        "-p",
        "codex-linux-sandbox",
        "-p",
        "codex-bwrap",
        "-p",
        "codex-code-mode-host",
        "-p",
        "codex-cli",
        "-p",
        "codex-exec-server-cli",
        "-p",
        "codex-message-board-mcp",
        "-p",
        "codex-rmcp-client",
        "--bins",
    ]
    if (root / "codex-rs/v8-poc/Cargo.toml").is_file():
        command.extend(["-p", "codex-v8-poc", "--features", "codex-v8-poc/sandbox"])
    subprocess.run(command, cwd=root / "codex-rs", env=env, check=True)
