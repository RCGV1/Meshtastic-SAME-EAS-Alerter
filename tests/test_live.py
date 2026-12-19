import tempfile
import time
import unittest
from pathlib import Path

from test_pipeline import run

from sim.player import RATE, burst, fixture


class Live(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pcm = fixture(voice=b"\x00\x20" * RATE * 10)

    def test_single_resident_process_and_complete_final_audio(self):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp, "worker")
            exe.write_text("""#!/usr/bin/env python3
import sys,struct,os
from pathlib import Path
assert sys.argv[1:]==['--worker']
assert os.environ['SAME_RATE']=='48000'
root=Path(__file__).parent
with (root/'starts').open('a') as f:print(os.getpid(),file=f)
print('WX1',flush=True)
i=0
while size:=sys.stdin.buffer.read(4):
    data=sys.stdin.buffer.read(struct.unpack('<I',size)[0])
    (root/str(i)).write_bytes(data)
    print('Preview words here. Discard this.' if i%2==0 else 'Complete transcript',flush=True)
    i+=1
""")
            exe.chmod(0o755)
            args = [
                "--simulate",
                "--test-channel",
                "1",
                "--transcribe",
                exe,
                "--persistent",
                "--preview-seconds",
                "5",
                "--forward-transcripts",
                "--timings",
            ]
            result = run(self.pcm * 2, *args)
            self.assertEqual(len(Path(tmp, "starts").read_text().splitlines()), 1)
            self.assertEqual(result.stdout.count(b"Preview words here."), 2)
            self.assertNotIn(b"Discard this.", result.stdout)
            self.assertEqual(result.stdout.count(b"Complete transcript"), 2)
            self.assertNotIn(b"ALERT_APP", result.stderr)
            for i in [0, 2]:
                part = Path(tmp, str(i)).read_bytes()
                final = Path(tmp, str(i + 1)).read_bytes()
                self.assertEqual(len(part), RATE * 2 * 5)
                self.assertTrue(final.startswith(part))
                self.assertGreater(len(final), len(part))
            self.assertEqual(result.stderr.count(b"speech_load_ms="), 1)

    def test_restarts_dead_worker(self):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp, "worker")
            exe.write_text("""#!/usr/bin/env python3
from pathlib import Path
import sys,struct
print('WX1',flush=True)
size=struct.unpack('<I',sys.stdin.buffer.read(4))[0]
data=sys.stdin.buffer.read(size)
state=Path(__file__).with_suffix('.pcm')
if not state.exists():
    state.write_bytes(data)
    sys.exit(1)
assert data==state.read_bytes()
print('successful retry',flush=True)
""")
            exe.chmod(0o755)
            result = run(
                self.pcm, "--simulate", "-t", "2", "--transcribe", exe, "--persistent"
            )
            self.assertIn(b"successful retry", result.stdout)
            self.assertEqual(result.stdout.count(b"channel="), 1)
            self.assertEqual(result.stderr.count(b"restarting"), 1)

    def test_phone_port_after_decode(self):
        # Only the local protobuf decoder sees these constructed packets.
        now = time.strftime("%j%H%M", time.gmtime())
        silence = bytes(RATE * 2)
        for event, mode, expected in [
            ("TOR", None, True),
            ("TOR", "off", False),
            ("TOA", None, False),
            ("TOA", "all", True),
            ("RWT", "all", False),
            ("SPS", "all", False),
            ("ZZW", "all", False),
        ]:
            with self.subTest(code=event, mode=mode):
                header = f"ZCZC-WXR-{event}-006085+0100-{now}-LABTEST -"
                pcm = silence + (burst(header) + silence) * 3 + silence * 4
                args = [
                    "--simulate",
                    "--fast",
                    "--timings",
                    "-t",
                    "2",
                    "--packet-bytes",
                    "40",
                ]
                if mode:
                    args.extend(["--alert-app", mode])
                result = run(pcm, *args)
                ports = [
                    l.split(b"=")[1]
                    for l in result.stderr.splitlines()
                    if l.startswith(b"mesh_port=")
                ]
                self.assertGreaterEqual(len(ports), 2)
                self.assertEqual(
                    ports[0], b"ALERT_APP" if expected else b"TEXT_MESSAGE_APP"
                )
                self.assertTrue(all(p == b"TEXT_MESSAGE_APP" for p in ports[1:]))

    def test_bad_combinations(self):
        for flags in [
            ["--persistent"],
            ["--preview-seconds", "5"],
            ["--alert-app", "watch"],
            ["--transcribe", "x", "--preview-seconds", "6", "--live-seconds", "20"],
        ]:
            self.assertNotEqual(
                run(b"", "--simulate", *flags, check=False).returncode, 0
            )

    def test_forwarded_speech_cannot_inherit_critical_port(self):
        now = time.strftime("%j%H%M", time.gmtime())
        silence = bytes(RATE * 2)
        header = f"ZCZC-WXR-TOR-006085+0100-{now}-LABTEST -"
        pcm = silence + (burst(header) + silence) * 3 + silence * 5
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp, "words")
            exe.write_text("#!/bin/sh\ncat >/dev/null\necho emergency\n")
            exe.chmod(0o755)
            result = run(
                pcm,
                "--simulate",
                "--timings",
                "--transcribe",
                exe,
                "--forward-transcripts",
            )
            ports = [
                line
                for line in result.stderr.splitlines()
                if line.startswith(b"mesh_port=")
            ]
            self.assertEqual(
                ports, [b"mesh_port=ALERT_APP", b"mesh_port=TEXT_MESSAGE_APP"]
            )
