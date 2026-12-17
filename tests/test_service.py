import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from sim.player import APP, ROOT

LAUNCHER = ROOT / "etc/systemd/same-receiver"


class Service(unittest.TestCase):
    def test_unconfigured_service_stops_before_radio_access(self):
        result = subprocess.run(
            [LAUNCHER], check=False, env={"PATH": "/usr/bin:/bin"}, capture_output=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"FREQUENCY_HZ", result.stderr)

    def test_service_preserves_settings(self):
        with tempfile.TemporaryDirectory() as folder:
            for name, body in [
                ("rtl_fm", "echo audio"),
                (APP, 'cat; printf "%s\\n" "$@"'),
            ]:
                script = Path(folder) / name
                script.write_text("#!/bin/sh\n" + body + "\n")
                script.chmod(0o755)
            result = subprocess.run(
                [LAUNCHER],
                check=True,
                capture_output=True,
                text=True,
                env={
                    "PATH": folder + os.pathsep + "/usr/bin:/bin",
                    "FREQUENCY_HZ": "162550000",
                    "ALERT_CHANNEL": "3",
                    "FAST": "1",
                    "PREFIX": "Bay Area",
                    "LOCATIONS": "006085,006087",
                },
            )
            self.assertEqual(
                result.stdout.splitlines(),
                [
                    "audio",
                    "--meshtasticd",
                    "127.0.0.1:4403",
                    "--alert-channel",
                    "3",
                    "--packet-gap-ms",
                    "2000",
                    "--hops",
                    "3",
                    "--timings",
                    "--locations",
                    "006085,006087",
                    "--prefix",
                    "Bay Area",
                    "--fast",
                ],
            )
