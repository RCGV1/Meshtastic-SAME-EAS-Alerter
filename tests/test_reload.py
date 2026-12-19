"""Exercise the managed receiver without opening any radio or LAN listener."""
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest
from urllib.request import Request, urlopen

from sim.player import ROOT, RATE, fixture
from test_pipeline import BIN


@unittest.skipUnless(os.name == "posix", "Unix receiver service")
class Reload(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        schema = json.loads((ROOT / "src/settings.json").read_text())
        self.v = {row[0]: row[2] for _, rows in schema for row in rows}
        self.v.update(TEST_CHANNEL="1", FREQUENCY_HZ="162550000", PREVIEW_SECONDS="0",
                      FORECAST_SECONDS="0", DEDUP="0", DELIVERY="0", RECORD_ALERTS="1")
        self.save()
        worker = self.root / "wxwhisper"
        worker.write_text("""#!/usr/bin/env python3
import os,sys,time,pathlib
path=pathlib.Path(os.environ['SAME_DATA_DIR'])
with (path/'loaded').open('a') as f: print(os.environ['SAME_MODEL'],file=f)
print('WX1',flush=True)
while n:=sys.stdin.buffer.read(4):
 sys.stdin.buffer.read(int.from_bytes(n,'little'))
 (path/'busy').touch()
 while not (path/'release').exists(): time.sleep(.02)
 print('weather report',flush=True)
""")
        worker.chmod(0o700)
        env = dict(os.environ, **self.v)
        env.update(SAME_INITIAL_PROFILE=json.dumps(self.v), SAME_DATA_DIR=tmp.name,
                   PATH=tmp.name+":"+os.environ["PATH"])
        self.proc = subprocess.Popen([
            BIN, "--simulate", "--test-channel", "1", "--dashboard", "0", "--persistent",
            "--transcribe", "wxwhisper", "--record-dir", self.root / "recordings"
        ], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
            start_new_session=True)
        self.addCleanup(self.close)
        self.url = self.proc.stderr.readline().decode().split()[-1]

    def close(self):
        (self.root / "release").touch()
        if self.proc.poll() is None:
            self.proc.stdin.close()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait()
        if not self.proc.stdin.closed:
            try:
                self.proc.stdin.close()
            except BrokenPipeError:
                pass
        self.proc.stdout.close()
        self.proc.stderr.close()

    def save(self, **values):
        self.v.update(values)
        tmp = self.root / "new"
        tmp.write_text(json.dumps(self.v))
        tmp.replace(self.root / "settings.json")

    def feed(self, data=bytes(9600)):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def state(self):
        with urlopen(Request(self.url + "api"), timeout=2) as res:
            return json.load(res)

    def until(self, check):
        for _ in range(150):
            if check():
                return
            time.sleep(.04)
        self.fail("Timed out waiting for receiver")

    def test_edit_without_restarting_decoder_or_worker(self):
        self.feed()
        self.save(TEST_CHANNEL="3", PREFIX="North", HOPS="5")
        def applied():
            self.feed()
            return self.state()["config"]["test"] == 3
        self.until(applied)
        (self.root / "release").touch()
        self.feed(fixture())
        self.until(lambda: any(e['kind']=='packet' for e in self.state()['events']))
        pkt = next(e['data'] for e in self.state()['events'] if e['kind']=='packet')
        self.assertEqual((pkt['channel'], pkt['hops']), (3,5))
        self.assertIn("North", pkt['text'])
        self.assertEqual((self.root/'loaded').read_text().splitlines(),['small'])
        self.assertIsNone(self.proc.poll())

    def test_speech_off_releases_alert_before_next_edit(self):
        self.feed()
        self.save(SAME_MODEL="off", TEST_CHANNEL="2")
        def channel_is(n):
            self.feed()
            return self.state()["config"]["test"] == n
        self.until(lambda: channel_is(2))
        self.feed(fixture())
        self.feed(bytes(6 * RATE * 2))
        self.until(lambda: any(e["kind"] == "packet" for e in self.state()["events"]))
        self.save(TEST_CHANNEL="4")
        self.until(lambda: channel_is(4))
        self.assertIsNone(self.proc.poll())

    def test_retune_waits_for_alert_worker_and_wav(self):
        pcm = fixture(voice=bytes(6*RATE*2))
        split = 11*RATE*2
        self.feed(pcm[:split])
        self.until(lambda: any(e["kind"]=="header" for e in self.state()["events"]))
        self.save(FREQUENCY_HZ="162400000")
        time.sleep(.65)
        self.feed(pcm[split:])
        self.until(lambda:(self.root/"busy").exists())
        self.feed(bytes(6*RATE*2))
        self.until(lambda:any((self.root/"recordings").glob("*.wav")))
        self.assertIsNone(self.proc.poll())
        (self.root/"release").touch()
        for _ in range(50):
            if self.proc.poll() is not None:
                break
            time.sleep(.03)
            try:
                self.feed()
            except BrokenPipeError:
                break
        self.assertEqual(self.proc.wait(4),0)
        self.assertIn(b"Station change ready",self.proc.stderr.read())
        self.assertIn(b"weather report", self.proc.stdout.read())

    def test_routine_window_and_latest_edit_win(self):
        (self.root/"release").touch()
        self.save(FORECAST_SECONDS="6", DRAFT_SECONDS="0")
        def applied():
            self.feed()
            return self.state()["config"]["forecast"] == 6
        self.until(applied)
        self.feed(bytes(2*RATE*2))
        self.save(FREQUENCY_HZ="162400000")
        time.sleep(.5)
        self.feed()
        self.save(FREQUENCY_HZ="162550000", SAME_MODEL="medium")
        time.sleep(.5)
        self.feed(bytes(5*RATE*2))
        self.until(lambda:(self.root/"busy").exists())
        self.until(lambda:applied() and self.state()["config"]["model"]=="medium")
        self.until(lambda:(self.root/'loaded').read_text().splitlines()==['small','medium'])
        self.assertIsNone(self.proc.poll())

    def test_stalled_inference_does_not_block_next_warning(self):
        from test_mesh_options import pcm
        self.feed(fixture(voice=bytes(3 * RATE * 2)))
        self.until(lambda: (self.root / "busy").exists())
        self.feed(pcm("TOR"))
        self.until(lambda: any(e["kind"] == "packet" and e["data"]["port"] == "ALERT_APP"
                               for e in self.state()["events"]))
        self.assertFalse((self.root / "release").exists())
        (self.root / "release").touch()
        self.until(lambda: any(e["kind"] == "transcript" for e in self.state()["events"]))

    def test_incomplete_save_retains_routing_until_valid_edit(self):
        (self.root / "release").touch()
        (self.root / "settings.json").write_text('{"TEST_CHANNEL":')
        time.sleep(.65)
        self.feed(fixture())
        self.until(lambda: any(e["kind"] == "packet" for e in self.state()["events"]))
        packet = next(e["data"] for e in self.state()["events"] if e["kind"] == "packet")
        self.assertEqual(packet["channel"], 1)
        self.save(TEST_CHANNEL="5")

        def applied():
            self.feed()
            return self.state()["config"]["test"] == 5

        self.until(applied)
        self.assertIsNone(self.proc.poll())
