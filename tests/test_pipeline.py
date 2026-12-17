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

    def test_fast_mode_deduplicates(self):
        out = run(self.audio, "--simulate", "-t", "2", "--fast", "--timings")
        self.assertEqual(out.stdout.count(b"RWT"), 1)
        self.assertIn(b"header=matching-pair", out.stderr)
        self.assertIn(b"queued_to_write_ms=", out.stderr)

    def test_fast_mode_keeps_filters(self):
        self.assertFalse(run(self.audio, "--fast", "--simulate").stdout)
        self.assertFalse(
            run(self.audio, "--fast", "--simulate", "-t", "2", "-l", "006085").stdout
        )

    def test_format_options(self):
        out = run(
            self.audio, "--simulate", "-t", "2", "--compact", "--prefix", "WX"
        ).stdout
        self.assertIn(b"WX Required Weekly Test", out)
        self.assertIn(b"ANZ530", out)
        self.assertNotIn(b"LABTEST", out)

    def test_fast_fallback_on_disagreement(self):
        from sim.player import burst

        silence = bytes(2 * RATE)
        pcm = silence
        for area in ["006085", "006087", "006085"]:
            pcm += burst(f"ZCZC-WXR-RWT-{area}+0015-0011200-LABTEST -") + silence
        out = run(pcm + silence * 4, "--simulate", "-t", "2", "--fast", "--timings")
        self.assertIn(b"header=transport", out.stderr)
        self.assertNotIn(b"matching-pair", out.stderr)
        self.assertEqual(out.stdout.count(b"Santa Clara"), 1)

    def test_extended_voice_reaches_real_end_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            adapter = Path(tmp) / "duration"
            adapter.write_text("""#!/usr/bin/env python3
import sys
raw = sys.stdin.buffer.read()
assert b'late words' in raw
print('full clip')
""")
            adapter.chmod(0o755)
            voice = bytes(RATE * 2 * 138) + b"late words"
            result = run(
                fixture(voice=voice),
                "--simulate",
                "-t",
                "0",
                "--transcribe",
                adapter,
                "--voice-seconds",
                "180",
                "--timings",
            )
            self.assertIn(b"full clip", result.stdout)
            self.assertIn(b"transcription_ms=", result.stderr)
            self.assertNotIn(b"capture limit", result.stderr)
