import json
import struct
import subprocess
import tempfile
import time
import unittest
from contextlib import contextmanager
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from sim.player import fixture
from test_pipeline import BIN


@contextmanager
def dashboard(*flags):
    with subprocess.Popen(
        [BIN, "--simulate", "--dashboard", "0", *flags],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as proc:
        try:
            url = proc.stderr.readline().decode().split()[-1]
            assert url.startswith("http://127.0.0.1:")
            def read(path, **headers):
                with urlopen(Request(url + path, headers=headers), timeout=3) as response:
                    return response.read()
            yield proc, read
        finally:
            proc.stdin.close()
            proc.wait(timeout=5)
            assert proc.returncode == 0, proc.stderr.read()


class Dashboard(unittest.TestCase):
    def test_audio_and_serialized_packets(self):
        with dashboard("-t", "1", "--fast", "--packet-bytes", "40") as (proc, read):
            self.assertIn(b"SAME decoder", read(""))
            data = fixture()
            proc.stdin.write(data)
            proc.stdin.flush()
            for _ in range(80):
                state = json.loads(read("api"))
                packets = [e["data"] for e in state["events"] if e["kind"] == "packet"]
                if state["bytes"] == len(data) and len(packets) >= 2:
                    break
                time.sleep(.05)
            self.assertEqual(state["bytes"], len(data))
            self.assertTrue(any(e["kind"] == "header" for e in state["events"]))
            self.assertGreaterEqual(len(packets), 2)
            for packet in packets:
                frame = bytes.fromhex(packet["frame"])
                self.assertEqual(frame[:2], b"\x94\xc3")
                self.assertEqual(len(frame)-4, int.from_bytes(frame[2:4], "big"))
                self.assertIn(packet["text"].encode(), frame)
                self.assertEqual(packet["port"], "TEXT_MESSAGE_APP")
            pcm = read(f"pcm?after={len(data)-512}")
            self.assertEqual(pcm, struct.pack("<Q",len(data)) + data[-512:])

    def test_only_final_recordings(self):
        with tempfile.TemporaryDirectory() as tmp, dashboard("--record-dir", tmp) as (_,read):
            name = "same-01797536753000000000-TOR.wav"
            Path(tmp,name).write_bytes(b"RIFF")
            Path(tmp,name+".part").touch()
            Path(tmp,name.replace("TOR","RWT")).symlink_to(Path(tmp,name))
            Path(tmp,"private.wav").touch()
            self.assertEqual(json.loads(read("files")), [name])
            self.assertEqual(read("files/"+name), b"RIFF")
            for path in ["files/private.wav","files/"+name+".part","files/"+name.replace("TOR","RWT")]:
                with self.assertRaises(HTTPError) as err:
                    read(path)
                self.assertEqual(err.exception.code,404)

    def test_local_read_only(self):
        with dashboard() as (_,read):
            for headers in [{"Host":"other.invalid"},{"Sec-Fetch-Site":"cross-site"}]:
                with self.assertRaises(HTTPError) as err:
                    read("api",**headers)
                self.assertEqual(err.exception.code,403)
            self.assertEqual(json.loads(read("files")),[])

    def test_compressed_page_and_incremental_updates(self):
        import gzip
        with dashboard("--test-channel", "1") as (proc, read):
            body = read("", **{"Accept-Encoding": "gzip"})
            self.assertLess(len(body), 16 * 1024)
            self.assertEqual(gzip.decompress(body), read(""))
            data = fixture()
            proc.stdin.write(data)
            proc.stdin.flush()
            for _ in range(100):
                first = json.loads(read("api?since="))
                if first["bytes"] == len(data) and first["events"]:
                    break
                time.sleep(.02)
            self.assertTrue(first["events"])
            self.assertTrue(first["peaks"])
            self.assertTrue(first["reset"])
            time.sleep(.2)
            previous = json.loads(read("api"))
            delta = json.loads(read("api?since=" + previous["cursor"]))
            self.assertFalse(delta["reset"])
            self.assertNotIn("config", delta)
            self.assertEqual(delta["events"], [])
            self.assertTrue(json.loads(read("api?since=old"))["reset"])

    def test_occupied_monitor_port_preserves_alerts_and_speech(self):
        import socket
        with socket.socket() as busy, tempfile.TemporaryDirectory() as tmp:
            busy.bind(("127.0.0.1", 0))
            busy.listen()
            worker = Path(tmp, "worker")
            worker.write_text("#!/bin/sh\ncat >/dev/null\necho recovered-speech\n")
            worker.chmod(0o700)
            result = subprocess.run(
                [BIN, "--simulate", "-t", "1", "--dashboard", str(busy.getsockname()[1]),
                 "--transcribe", worker], input=fixture(), capture_output=True, timeout=10, check=True)
            self.assertIn(b"Dashboard unavailable", result.stderr)
            self.assertIn(b"channel=1", result.stdout)
            self.assertIn(b"recovered-speech", result.stdout)
