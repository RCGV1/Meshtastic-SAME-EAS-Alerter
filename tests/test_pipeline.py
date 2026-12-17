import subprocess
import tempfile
import unittest
from pathlib import Path

from sim.player import APP, RATE, ROOT, fixture

BIN = ROOT / "target" / "debug" / APP


def run(audio, *args, check=True):
    return subprocess.run(
        [BIN, *args], input=audio, capture_output=True, check=check, timeout=15
    )


class Pipeline(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.audio = fixture(True, b"\x55\x11" * RATE, 100)

    def test_filters(self):
        self.assertFalse(run(self.audio, "--simulate").stdout)
        self.assertFalse(
            run(self.audio, "--simulate", "-t", "0", "-l", "006085").stdout
        )
        out = run(self.audio, "--simulate", "-t", "7", "-l", "073000").stdout
        self.assertIn(b"channel=7", out)
        self.assertIn(b"ANZ530", out)
        self.assertEqual(out.count(b"RWT"), 1)

    def test_invalid_input(self):
        for args in [
            ["--simulate", "--host", "localhost:1234"],
            ["--simulate", "--ntfy", "https://example.org"],
            ["-t", "8"],
            ["--rate", "0"],
            ["-l", "xyz"],
            ["--coast-guard"],
            ["--forward-transcripts"],
        ]:
            self.assertNotEqual(run(b"", *args, check=False).returncode, 0)
        self.assertNotEqual(run(b"x", "--simulate", check=False).returncode, 0)

    def test_speech(self):
        with tempfile.TemporaryDirectory() as tmp:
            adapter = Path(tmp) / "speech"
            adapter.write_text("""#!/usr/bin/env python3
import os, sys
assert os.environ['SAME_RATE'] == '48000'
assert len(sys.stdin.buffer.read()) >= 96000
print('test voice')
""")
            adapter.chmod(0o755)
            args = ["--transcribe", adapter]
            out = run(
                self.audio, "--simulate", "-t", "1", *args, "--forward-transcripts"
            ).stdout
            self.assertEqual(out.count(b"channel=1"), 2)
            self.assertIn(b"unverified transcript] test voice", out)
            local = run(
                self.audio, "--coast-guard", "--forecast-seconds", "30", *args
            ).stdout
            self.assertEqual(local.strip(), b"[CCG marine, unverified] test voice")
            out = run(
                bytes(RATE * 12), "--simulate", "--forecast-seconds", "5", *args
            ).stdout
            self.assertIn(b"Weather radio", out)
            self.assertNotIn(b"channel", out)
