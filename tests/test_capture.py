import os
import tempfile
import unittest
import wave
from pathlib import Path

from test_pipeline import run

from sim.player import RATE, fixture


class Capture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.audio = fixture(voice=b"\x12\x13" * (RATE * 9))

    def test_full_audio_and_retention(self):
        with tempfile.TemporaryDirectory() as tmp:
            other = Path(tmp, "same-personal.wav")
            other.write_bytes(b"keep")
            args = [
                "--simulate",
                "-t",
                "0",
                "--record-dir",
                tmp,
                "--keep-recordings",
                "1",
            ]
            for _ in range(2):
                result = run(self.audio, *args)
                self.assertEqual(result.stdout.count(b"channel="), 1)
                (path,) = Path(tmp).glob("same-*-RWT.wav")
                with wave.open(str(path)) as wav:
                    self.assertEqual(wav.getparams()[:3], (1, 2, RATE))
                    pcm = wav.readframes(wav.getnframes())
                    self.assertTrue(self.audio.startswith(pcm))
                    self.assertEqual(self.audio.rstrip(b"\0"), pcm.rstrip(b"\0"))
                if os.name == "posix":
                    self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            self.assertEqual(other.read_bytes(), b"keep")

    def test_filters_and_bad_flags(self):
        with tempfile.TemporaryDirectory() as tmp:
            run(self.audio, "--simulate", "--record-dir", tmp)
            run(
                self.audio, "--simulate", "-t", "0", "-l", "006087", "--record-dir", tmp
            )
            self.assertFalse(list(Path(tmp).iterdir()))
            for args in [
                ["--keep-recordings", "1"],
                ["--live-seconds", "12"],
                [
                    "--transcribe",
                    "echo",
                    "--live-seconds",
                    "10",
                    "--forward-transcripts",
                ],
            ]:
                self.assertNotEqual(run(b"", *args, check=False).returncode, 0)

    def test_record_even_if_speech_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = run(
                self.audio,
                "--simulate",
                "-t",
                "0",
                "--record-dir",
                tmp,
                "--transcribe",
                "/nonexistent",
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(len(list(Path(tmp).glob("*.wav"))), 1)

    def test_disk_error_does_not_block_packet(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp, "bad")
            p.touch()
            result = run(
                self.audio, "--simulate", "-t", "0", "--record-dir", p, check=False
            )
            self.assertIn(b"channel=0", result.stdout)
            self.assertIn(b"Recording failed", result.stderr)
            self.assertNotEqual(result.returncode, 0)

    def test_partial_transcripts_preserve_pcm(self):
        with tempfile.TemporaryDirectory() as tmp:
            adapter = Path(tmp, "copy")
            adapter.write_text('#!/bin/sh\ncat >> "$0.pcm"\necho segment\n')
            adapter.chmod(0o755)
            args = ["--simulate", "-t", "0", "--transcribe", adapter]
            run(self.audio, *args)
            capture = Path(tmp, "copy.pcm")
            original = capture.read_bytes()
            capture.unlink()
            result = run(self.audio, *args, "--live-seconds", "5", "--record-dir", tmp)
            self.assertEqual(capture.read_bytes(), original)
            self.assertGreater(result.stdout.count(b"segment"), 1)
            self.assertEqual(result.stdout.count(b"channel="), 1)
            self.assertEqual(len(list(Path(tmp).glob("*.wav"))), 1)
