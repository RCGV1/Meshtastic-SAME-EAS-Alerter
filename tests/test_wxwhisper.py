"""Launcher boundary tests without weights, networking or a Python ML runtime."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


class WXWhisper(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.script = self.root / "speech" / "transcribe"
        self.script.parent.mkdir()
        shutil.copy2(Path(__file__).resolve().parents[1] / "speech/transcribe", self.script)
        self.upstream = self.root / "target/WXWhisper/transcribe"
        self.upstream.parent.mkdir(parents=True)
        self.upstream.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$SAME_ENGINE" "$SAME_MODEL" "$SAME_MODELS" '
            '"$WXWHISPER_BIN" "$SAME_RATE" "$SAME_STATUS" "$@"\ncat\n'
        )
        self.upstream.chmod(0o755)

    def launch(self, **env):
        return subprocess.run(
            [self.script, "--worker"],
            cwd=self.root,
            env={"PATH": os.defpath, "SAME_RATE": "48000", **env},
            capture_output=True,
            input=b"\x00\x01",
        )

    def test_small_rust_defaults_and_worker_arguments(self):
        result = self.launch()
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = result.stdout.splitlines()
        self.assertEqual(lines[:3], [b"rust", b"small", b""])
        self.assertTrue(lines[3].endswith(b"/target/release/wxwhisper"))
        self.assertEqual(lines[4:], [b"48000", b"", b"--worker", b"\x00\x01"])

    def test_beta_overrides_reach_upstream(self):
        result = self.launch(
            SAME_MODEL="medium", SAME_ENGINE="python", SAME_MODELS="/custom models",
            SAME_STATUS="0", WXWHISPER_BIN="/custom worker",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            b"python", b"medium", b"/custom models", b"/custom worker",
            b"48000", b"0", b"--worker", b"\x00\x01",
        ])

    def test_missing_checkout_explains_setup(self):
        self.upstream.unlink()
        result = self.launch()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"speech/setup", result.stderr)
