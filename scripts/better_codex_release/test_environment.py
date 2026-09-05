"""Exercise native and explicit-target cache restoration with a tiny V8 archive."""

import gzip
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from environment import cargo_env
from environment import default_target_dir


class EnvironmentTests(unittest.TestCase):
    def test_restores_both_layouts_without_overwriting_existing_libraries(self):
        with tempfile.TemporaryDirectory(prefix="better-codex-env-") as temporary:
            root = Path(temporary)
            archive = root / "v8.a.gz"
            with gzip.open(archive, "wb") as stream:
                stream.write(b"V8 test archive")
            target = root / "cache with spaces"
            existing = target / "debug/gn_out/obj/librusty_v8.a"
            existing.parent.mkdir(parents=True)
            existing.write_bytes(b"existing library")
            affinity = os.sched_getaffinity(0)
            self.addCleanup(os.sched_setaffinity, 0, affinity)
            with patch.dict(
                os.environ,
                {
                    "CARGO_TARGET_DIR": str(target),
                    "RUSTY_V8_ARCHIVE": str(archive),
                    "RUSTY_V8_SRC_BINDING_PATH": str(root / "binding.rs"),
                },
            ):
                env = cargo_env(root)
            self.assertEqual(existing.read_bytes(), b"existing library")
            for relative in [
                "release",
                "x86_64-unknown-linux-gnu/debug",
                "x86_64-unknown-linux-gnu/release",
            ]:
                self.assertEqual(
                    (target / relative / "gn_out/obj/librusty_v8.a").read_bytes(),
                    b"V8 test archive",
                )
            self.assertLessEqual(int(env["CARGO_BUILD_JOBS"]), 6)

    def test_uses_shared_dist_target_dir_for_linked_worktrees(self):
        with tempfile.TemporaryDirectory(prefix="better-codex-wt-") as temporary:
            base = Path(temporary)
            main = base / "main"
            main.mkdir()
            subprocess.run(
                ["git", "init", "-b", "main", str(main)],
                check=True,
                capture_output=True,
            )
            subprocess.run(
                ["git", "-C", str(main), "config", "user.name", "Test"], check=True
            )
            subprocess.run(
                [
                    "git",
                    "-C",
                    str(main),
                    "config",
                    "user.email",
                    "test@example.invalid",
                ],
                check=True,
            )
            subprocess.run(
                ["git", "-C", str(main), "commit", "--allow-empty", "-m", "init"],
                check=True,
                capture_output=True,
            )
            (main / "dist").mkdir()
            worktree = main / "dist/worktrees/release"
            subprocess.run(
                [
                    "git",
                    "-C",
                    str(main),
                    "worktree",
                    "add",
                    "-b",
                    "release",
                    str(worktree),
                ],
                check=True,
                capture_output=True,
            )
            self.assertEqual(default_target_dir(main), main / "codex-rs/target")
            self.assertEqual(
                default_target_dir(worktree), main.resolve() / "dist/cargo-target"
            )


if __name__ == "__main__":
    unittest.main()
