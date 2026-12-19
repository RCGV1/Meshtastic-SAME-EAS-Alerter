from datetime import datetime, timezone
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from sim.player import RATE, ROOT, burst
from test_pipeline import BIN, run


def pcm(event, areas="006085-006087", station="KTEST", now=None):
    now = now or datetime.now(timezone.utc).strftime("%j%H%M")
    header = f"ZCZC-WXR-{event}-{areas}+0030-{now}-{station:<8}-"
    gap = bytes(2 * RATE)
    return gap + (burst(header) + gap) * 3 + gap * 4


class MeshOptions(unittest.TestCase):
    def test_multi_area_and_phone_policy(self):
        result = run(pcm("TOA"), "--simulate", "--timings", "--route",
                     "006085=2,006087=3,006085=3", "--channel-policy", "2=all,3=off",
                     "--template", "{code} {area} {station} {until}")
        self.assertEqual(result.stdout.count(b"channel="), 2)
        self.assertIn(b"channel=2 hops=3] TOA", result.stdout)
        self.assertIn(b"channel=3 hops=3] TOA", result.stdout)
        self.assertIn(b"UTC", result.stdout)
        self.assertEqual(result.stderr.count(b"mesh_port=ALERT_APP"), 1)
        self.assertEqual(result.stderr.count(b"mesh_port=TEXT_MESSAGE_APP"), 1)

    def test_test_channel_isolated(self):
        args = ["--simulate", "--timings", "--route", "006085=2", "--channel-policy", "2=all,5=all"]
        audio = pcm("RWT")
        self.assertFalse(run(audio, *args).stdout)
        result = run(audio, *args, "-t", "5")
        self.assertNotIn(b"ALERT_APP", result.stderr)
        self.assertNotIn(b"channel=2", result.stdout)
        self.assertIn(b"channel=5", result.stdout)

    def test_route_fallback_and_filter(self):
        args = ["--simulate", "--route", "006085=2,006087=3", "-l", "006085", "-a", "6"]
        out = run(pcm("TOR"), *args).stdout
        self.assertIn(b"channel=2", out)
        self.assertNotIn(b"channel=3", out)
        out = run(pcm("TOR", "006085"), "--simulate", "--route", "006087=3", "-a", "6").stdout
        self.assertIn(b"channel=6", out)

    def test_history_across_restart_and_station(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp, "active")
            args = ["--simulate", "--state-file", state, "--fast", "--timings"]
            issued = datetime.now(timezone.utc).strftime("%j%H%M")
            audio = pcm("TOR", now=issued)
            self.assertIn(b"mesh_port=ALERT_APP", run(audio, *args).stderr)
            self.assertFalse(state.exists())
            self.assertFalse(run(audio, *args).stdout)
            active = run(b"", *args, "--active").stdout
            self.assertIn(b"WXR TOR areas=006085,006087 remaining_seconds=", active)
            other = pcm("TOR", "006087-006085", "OTHER", issued)
            self.assertFalse(run(other, *args).stdout)
            self.assertIn(b"channel=3", run(audio, *args, "-a", "3").stdout)
            self.assertIn(b"FFW", run(pcm("FFW"), *args).stdout)

    def test_invalid_options(self):
        for flags in [
            ["--route", "006085=8"], ["--route", "085=1"],
            ["--channel-policy", "1=all,1=off"], ["--channel-policy", "2=any"],
            ["--template", "{event}"], ["--template", "{event} {area} {name}"],
            ["--template", "{event} {area} {ar{event}ea}"], ["--busy-percent", "110"], ["--track-delivery"],
        ]:
            self.assertNotEqual(run(b"", "--simulate", *flags, check=False).returncode, 0)

    def test_watchdog_and_audio_health(self):
        with subprocess.Popen([BIN, "--simulate", "--watchdog-seconds", "1"],
                              stdin=subprocess.PIPE, stderr=subprocess.PIPE) as app:
            self.assertEqual(app.wait(timeout=4), 75)
            self.assertIn(b"Audio stalled", app.stderr.read())
        result = run(b"\xff\x7f" * RATE, "--simulate", "--health-seconds", "1")
        self.assertIn(b"clipped_percent=100.000", result.stderr)

    def test_auto_station_and_service_flags(self):
        with tempfile.TemporaryDirectory() as tmp:
            values = [str(-30 if abs(hz-162525000)<=6000 else -60)
                      for hz in range(162350000,162600000,1000)]
            for exe, body in [
                ("timeout", 'shift 3; exec "$@"'),
                ("rtl_power", 'echo "date,time,162350000,162600000,1000,1,' + ",".join(values) + '"'),
                ("rtl_fm", 'echo "$2"'), (BIN.name, 'cat; printf "%s\\n" "$@"')
            ]:
                f = Path(tmp, exe)
                f.write_text("#!/bin/sh\n"+body+"\n")
                f.chmod(0o755)
            env = dict(PATH=tmp+os.pathsep+"/usr/bin:/bin", FREQUENCY_HZ="auto",
                       ALERT_CHANNEL="0", ROUTES="006085=2", CHANNEL_POLICY="2=off",
                       MESSAGE_TEMPLATE="{event} {area}", TRACK_DELIVERY="1")
            result = subprocess.run([ROOT/"etc/systemd/same-receiver"], env=env, text=True,
                                    capture_output=True, check=True)
            self.assertIn("162525000", result.stdout)
            self.assertIn("--route\n006085=2", result.stdout)
            self.assertIn("--template={event} {area}", result.stdout)
            self.assertIn("--track-delivery", result.stdout)
            self.assertEqual(result.stderr.count("contrast_db"),7)
