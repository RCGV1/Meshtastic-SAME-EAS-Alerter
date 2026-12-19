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

    def test_concise_forwarding_limits_only_speech(self):
        from test_mesh_options import pcm
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp, "words")
            exe.write_text("#!/bin/sh\ncat >/dev/null\necho 'Please stand by. Winds near 60 mph. Warning until 9 PM. Take shelter now!'\n")
            exe.chmod(0o755)
            args = ["--simulate", "--timings", "--transcribe", exe, "--forward-transcripts",
                    "--route", "006085=2,006087=3", "--channel-policy", "3=off"]
            data = pcm("TOR")
            full = run(data, *args)
            brief = run(data, *args, "--transcript-mode", "concise")
            self.assertIn(b"Please stand by.", full.stdout)
            self.assertNotIn(b"Please stand by.", brief.stdout)
            self.assertNotIn(b"Winds near", brief.stdout)
            for channel in (2, 3):
                selector = f"channel={channel} ".encode()
                packets = [p for p in brief.stdout.splitlines() if selector in p]
                self.assertEqual(len(packets), 3)
                self.assertIn(packets[0], full.stdout.splitlines())
                self.assertTrue(packets[1].endswith(b"TOR 1/2 [unverified excerpt] Warning until 9 PM."))
                self.assertTrue(packets[2].endswith(b"TOR 2/2 [unverified excerpt] Take shelter now!"))
            self.assertEqual(brief.stderr.count(b"mesh_port=ALERT_APP"), 1)
            self.assertEqual(brief.stderr.count(b"mesh_port=TEXT_MESSAGE_APP"), 5)

    def test_mode_never_enables_forwarding(self):
        for flags in (["--early-transcript"], ["--forward-transcripts", "--early-transcript"], ["--transcript-mode", "concise"],
                      ["--forward-transcripts", "--transcript-mode", "invalid"]):
            result = run(b"", "--simulate", "--transcribe", "unused", *flags, check=False)
            self.assertNotEqual(result.returncode, 0)

    def test_early_speech_requires_agreement_and_keeps_final(self):
        import subprocess
        from test_mesh_options import pcm
        from test_pipeline import BIN

        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp, "worker")
            exe.write_text("""#!/usr/bin/env python3
from pathlib import Path
import sys, struct
print("WX1", flush=True)
while size := sys.stdin.buffer.read(4):
    seconds = len(sys.stdin.buffer.read(struct.unpack("<I", size)[0])) // 96000
    line = "Winds near 40 mph." if seconds == 6 else "Winds near 60 mph."
    print(line + " Take shelter now!", flush=True)
    Path(__file__).with_name(str(seconds)).touch()
""")
            exe.chmod(0o755)
            cmd = [BIN, "--simulate", "--timings", "--persistent", "--transcribe", exe,
                   "--forward-transcripts", "--early-transcript", "--transcript-mode", "concise"]
            with subprocess.Popen(cmd, stdin=-1, stdout=-1, stderr=-1) as p:
                try:
                    p.stdin.write(pcm("TOR") + bytes(2 * RATE * 2))
                    for seconds in [6, 8, 10]:
                        p.stdin.write(bytes(2 * RATE * 2))
                        p.stdin.flush()
                        for _ in range(200):
                            if Path(tmp, str(seconds)).exists():
                                break
                            time.sleep(.01)
                        else:
                            self.fail(f"missing {seconds}s pass")
                        time.sleep(.03)
                    out, err = p.communicate(bytes(2 * RATE * 3), timeout=5)
                finally:
                    if p.poll() is None:
                        p.kill()
            self.assertEqual(p.returncode, 0, err)
            self.assertNotIn(b"40 mph", out)
            self.assertEqual(out.count(b"Winds near 60 mph."), 1)
            self.assertIn(b"TOR [provisional] Winds near 60 mph.", out)
            self.assertIn(b"TOR 1/1 [unverified excerpt] Take shelter now!", out)
            self.assertEqual(err.count(b"mesh_port=ALERT_APP"), 1)
            self.assertEqual(err.count(b"mesh_port=TEXT_MESSAGE_APP"), 2)
