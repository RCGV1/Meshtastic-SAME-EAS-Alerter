"""Real receiver, controlled driver processes. No RF or network delivery."""
import json
import os
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from urllib.request import urlopen

from sim.player import ROOT, fixture
from test_pipeline import BIN

DRIVER = """#!/usr/bin/env python3
import os,sys,time,json
from pathlib import Path
base=Path(os.environ["SAME_DATA_DIR"])
key=Path(sys.argv[0]).name
with (base/(key+'.calls')).open('a') as f:
 print(json.dumps(sys.argv[1:]),file=f)
while True:
 if (base/(key+'.stall')).exists():time.sleep(.05);continue
 if (base/(key+'.exit')).exists():sys.exit(1)
 path=base/(key+'.raw')
 if path.exists():
  data=path.read_bytes()
  path.unlink()
 else:data=b'\\x40\\x00'*2400
 sys.stdout.buffer.write(data)
 sys.stdout.buffer.flush()
 time.sleep(.05)
"""


@unittest.skipUnless(os.name=="posix","Requires subprocess groups")
class Sources(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir=Path(tmp.name)
        self.profile={f[0]:f[2] for _,rows in json.loads((ROOT/'src/settings.json').read_text()) for f in rows}
        self.profile.update(FREQUENCY_HZ="162550000", SDR_BACKEND="rtl", SDR_DEVICE="10001",
                            BACKUP_BACKEND="soapy", BACKUP_DEVICE="driver=hackrf,serial=abc",
                            BACKUP_HZ="162425000", SAME_MODEL="off", TEST_CHANNEL="1",
                            FORECAST_SECONDS="0", WATCHDOG_SECONDS="1")
        for name in ("rtl_fm","rx_fm","arecord"):
            p=self.dir/name
            p.write_text(DRIVER)
            p.chmod(0o755)

    def start(self,**settings):
        self.save(**settings)
        env=dict(os.environ,**self.profile)
        env.update(SAME_INITIAL_PROFILE=json.dumps(self.profile),SAME_DATA_DIR=str(self.dir),
                   PATH=os.pathsep.join([str(self.dir),str(BIN.parent),env['PATH']]),
                   DASHBOARD_PORT="0")
        self.proc=subprocess.Popen([ROOT/"etc/systemd/same-receiver"],env=env,start_new_session=True,
                                   stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        self.addCleanup(self.close)
        line=self.proc.stderr.readline()
        self.assertTrue(line.startswith(b"Dashboard http"),line)
        self.url=line.decode().split()[-1]+"api"
        # The dashboard binds before the capture supervisor registers its
        # slots. Wait for registration, even when both devices are offline.
        expected = 1 if self.profile["BACKUP_BACKEND"] == "off" else 2
        self.until(lambda state: len(state.get("inputs", [])) == expected)

    def close(self):
        try:
            os.killpg(self.proc.pid,signal.SIGTERM)
        except ProcessLookupError:
            pass
        self.proc.wait(4)
        self.proc.stderr.close()
        self.proc.stdout.close()

    def save(self,**settings):
        self.profile.update(settings)
        p=self.dir/'tmp'
        p.write_text(json.dumps(self.profile))
        p.replace(self.dir/'settings.json')

    def state(self):
        with urlopen(self.url,timeout=3) as r:
            return json.load(r)

    def until(self,valid):
        for _ in range(160):
            state=self.state()
            if valid(state):
                return state
            time.sleep(.05)
        self.fail(str(state)[:900])

    def inject(self,name,pcm):
        p=self.dir/"pending"
        p.write_bytes(pcm)
        p.replace(self.dir/(name+".raw"))

    def test_duplicate_and_distinct_events(self):
        self.start()
        self.until(lambda s:len(s["inputs"])==2 and all(i["status"]=="Receiving" for i in s["inputs"]))
        self.assertIn('10001',(self.dir/'rtl_fm.calls').read_text())
        self.assertIn('driver=hackrf,serial=abc',(self.dir/'rx_fm.calls').read_text())
        data=fixture()
        self.inject("rtl_fm",data)
        self.inject("rx_fm",data)
        state=self.until(lambda s:any(e["kind"]=="duplicate" for e in s["events"]))
        self.assertEqual(sum(e["kind"]=="packet" and e["data"]["index"]==1 for e in state["events"]),1)
        self.inject("rx_fm",fixture(marine=True))
        state=self.until(lambda s:sum(e["kind"]=="packet" and e["data"]["index"]==1 for e in s["events"])==2)
        self.assertEqual({e["data"]["input"] for e in state["events"] if e["kind"]=="header"},{0,1})
        self.assertEqual({e["data"]["port"] for e in state["events"] if e["kind"]=="packet"},{"TEXT_MESSAGE_APP"})

    def test_stall_and_recovery(self):
        self.start()
        self.until(lambda s:len(s["inputs"])==2 and all(i["status"]=="Receiving" for i in s["inputs"]))
        stall=self.dir/'rtl_fm.stall'
        stall.touch()
        self.until(lambda s:s["inputs"][1]["monitor"])
        self.inject("rx_fm",fixture())
        self.until(lambda s:any(e["kind"]=="packet" for e in s["events"]))
        stall.unlink()
        s=self.until(lambda s:s["inputs"][0]["starts"]>=2 and s["inputs"][0]["monitor"] and s["inputs"][0]["status"]=="Receiving")
        self.assertEqual(s["inputs"][1]["starts"],1)

    def test_change_backup_only(self):
        self.start()
        self.until(lambda s:len(s["inputs"])==2 and all(i["status"]=="Receiving" for i in s["inputs"]))
        self.save(BACKUP_BACKEND="alsa",BACKUP_DEVICE="plughw:2,0")
        s=self.until(lambda s:s["inputs"][1]["starts"]==2 and s["inputs"][1]["status"]=="Receiving")
        self.assertEqual(s["inputs"][0]["starts"],1)
        self.assertIn('plughw:2,0',(self.dir/'arecord.calls').read_text())
        self.save(BACKUP_BACKEND="off")
        s=self.until(lambda s:len(s["inputs"])==1)
        self.assertEqual(s["inputs"][0]["starts"],1)

    def test_single_non_rtl_source(self):
        self.start(SDR_BACKEND="soapy", SDR_DEVICE="driver=bladerf", BACKUP_BACKEND="off")
        self.until(lambda s:len(s["inputs"])==1 and s["inputs"][0]["status"]=="Receiving")
        self.assertFalse((self.dir/'rtl_fm.calls').exists())
        self.inject("rx_fm",fixture())
        self.until(lambda s:any(e["kind"]=="header" for e in s["events"]))

    def test_start_without_primary_and_recover(self):
        offline = self.dir / "rtl_fm.exit"
        offline.touch()
        self.start()
        self.until(lambda s: len(s["inputs"]) == 2 and s["inputs"][1]["monitor"])
        self.inject("rx_fm", fixture())
        self.until(lambda s: any(e["kind"] == "packet" for e in s["events"]))
        offline.unlink()
        state = self.until(lambda s: s["inputs"][0]["starts"] >= 2
                           and s["inputs"][0]["status"] == "Receiving")
        self.assertEqual(state["inputs"][1]["starts"], 1)

    def test_scanner_label_change_preserves_capture(self):
        self.start(SDR_BACKEND="alsa", SDR_DEVICE="plughw:1,0", BACKUP_BACKEND="off")
        self.until(lambda s: len(s["inputs"]) == 1 and s["inputs"][0]["status"] == "Receiving")
        self.save(FREQUENCY_HZ="162475000")
        state = self.until(lambda s: "162.475" in s["inputs"][0]["label"])
        self.assertEqual(state["inputs"][0]["starts"], 1)
        self.inject("arecord", fixture())
        self.until(lambda s: any(e["kind"] == "packet" for e in s["events"]))

    def test_missing_end_marker_releases_extended_capture(self):
        from test_mesh_options import pcm
        self.start(BACKUP_BACKEND="off", VOICE_SECONDS="140", WATCHDOG_SECONDS="30")
        self.inject("rtl_fm", pcm("TOR"))
        self.until(lambda s: any(e["kind"] == "packet" for e in s["events"]))
        self.save(FREQUENCY_HZ="162475000")
        time.sleep(.65)
        self.assertEqual(self.state()["inputs"][0]["starts"], 1)
        # Only silence follows. The decoder's synthetic EOM at 135 s is
        # deliberately ignored because the capture window extends past it.
        self.inject("rtl_fm", bytes(145 * 96000))
        state = self.until(lambda s: s["inputs"][0]["starts"] == 2)
        self.assertIn("162.475", state["inputs"][0]["label"])

    def test_both_devices_fail_and_return_independently(self):
        for device in ("rtl_fm", "rx_fm"):
            (self.dir / (device + ".exit")).touch()
        self.start()
        self.until(lambda s: len(s["inputs"]) == 2 and all(i["starts"] for i in s["inputs"]))
        (self.dir / "rx_fm.exit").unlink()
        self.until(lambda s: s["inputs"][1]["monitor"] and s["inputs"][1]["status"] == "Receiving")
        self.inject("rx_fm", fixture())
        self.until(lambda s: any(e["kind"] == "packet" for e in s["events"]))
        (self.dir / "rtl_fm.exit").unlink()
        self.until(lambda s: s["inputs"][0]["monitor"] and s["inputs"][0]["status"] == "Receiving")
        self.inject("rtl_fm", fixture(marine=True))
        self.until(lambda s: sum(e["kind"] == "packet" for e in s["events"]) == 2)
