import http.client
import json
import os
import secrets
import shutil
import socket
import ssl
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from test_dashboard import dashboard
from test_pipeline import BIN


@unittest.skipUnless(os.name == "posix" and shutil.which("openssl"), "Unix with OpenSSL")
class Web(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.code = secrets.token_hex(6)
        (self.root / "pair").write_text(self.code)
        subprocess.run([
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
            "-days", "1", "-keyout", "key.pem", "-out", "cert.pem",
        ], cwd=tmp.name, check=True, stderr=subprocess.DEVNULL)
        self.ctx = ssl.create_default_context(cafile=str(self.root / "cert.pem"))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            self.port = sock.getsockname()[1]
        self.host = f"127.0.0.1:{self.port}"
        proc = subprocess.Popen([
            BIN, "web", "--dir", tmp.name, "--listen", self.host,
            "--launcher", shutil.which("false"), "--feed", "/dev/null"
        ], stderr=subprocess.DEVNULL)
        self.addCleanup(proc.wait, 3)
        self.addCleanup(proc.terminate)
        self.cookie = ""
        for _ in range(100):
            try:
                self.req("/settings", 401)
                return
            except ConnectionRefusedError:
                time.sleep(.02)
        self.fail("Web server did not start")

    def req(self, path, expected, body=None, origin=None):
        con = http.client.HTTPSConnection("127.0.0.1", self.port, context=self.ctx, timeout=3)
        try:
            con.request("GET" if body is None else "POST", path,
                        None if body is None else json.dumps(body),
                        {"Cookie": self.cookie, "Content-Type": "application/json",
                         "Origin": origin or "https://" + self.host})
            res = con.getresponse()
            data = json.loads(res.read())
            self.assertEqual(res.status, expected, data)
            if res.getheader("Set-Cookie"):
                cookie = res.getheader("Set-Cookie")
                self.assertTrue(cookie.startswith("__Host-same="))
                for flag in ("Secure", "HttpOnly", "SameSite=Strict", "Path=/"):
                    self.assertIn(flag, cookie.split("; "))
                self.cookie = cookie.split(";")[0]
            return data
        finally:
            con.close()

    def test_pair_logout(self):
        self.req("/api", 401)
        self.req("/pair", 403, {"code": "incorrect"})
        self.req("/pair", 403, {"code": self.code}, "https://example.org")
        self.req("/pair", 200, {"code": self.code})
        self.assertFalse(self.req("/settings", 200)["configured"])
        self.req("/logout", 200, {})
        self.req("/settings", 401)

    def test_only_paired_operator_can_save(self):
        self.req("/settings", 401, {"values": {}})
        self.req("/pair", 200, {"code": self.code})
        cfg = self.req("/settings", 200)
        self.req("/settings", 403, cfg, "https://example.org")
        self.req("/logout", 200, {})
        self.req("/settings", 401, cfg)
        self.assertFalse((self.root / "settings.json").exists())

    def test_receiver_settings(self):
        self.req("/pair", 200, {"code": self.code})
        cfg = self.req("/settings", 200)
        self.assertEqual(cfg["values"]["DELIVERY"], "0")
        self.assertEqual(cfg["values"]["ALERT_APP"], "critical")
        cfg["confirm"] = True
        for key, bad in [("DELIVERY", "1"), ("DRAFT_SECONDS", "1"), ("FORECAST_SECONDS", "3"), ("TRANSCRIPT_MODE", "smart")]:
            self.req("/settings", 400, dict(cfg, values={**cfg["values"], key: bad}))
        self.assertEqual(cfg["values"]["TRANSCRIPT_MODE"], "full")
        self.assertEqual(cfg["values"]["EARLY_TRANSCRIPT"], "0")
        self.assertEqual(cfg["values"]["FORWARD_TRANSCRIPTS"], "0")
        cfg["values"]["TRANSCRIPT_MODE"] = "concise"
        cfg["values"]["DRAFT_SECONDS"] = "3"
        self.req("/settings", 200, cfg)
        self.req("/settings", 400, cfg)
        self.assertEqual(json.loads((self.root / "settings.json").read_text()), cfg["values"])
        self.assertTrue(self.req("/settings", 200)["configured"])

    def test_saved_profile_runs_without_tls(self):
        # Run with a missing certificate and a short-lived stand-in launcher.
        self.req("/pair", 200, {"code": self.code})
        cfg = self.req("/settings", 200)
        state = self.root / "independent"
        state.mkdir()
        (state / "settings.json").write_text(json.dumps(cfg["values"]))
        launcher = state / "launch"
        launcher.write_text('#!/bin/sh\nprintf "%s" "$DELIVERY" > "$SAME_DATA_DIR/started"\n')
        launcher.chmod(0o700)
        proc = subprocess.Popen([
            BIN, "web", "--dir", state, "--listen", self.host, "--launcher", launcher,
            "--feed", "/dev/null",
        ], stderr=subprocess.DEVNULL)
        try:
            for _ in range(100):
                if (state / "started").exists() and (state / "started").read_text() == "0":
                    break
                time.sleep(.02)
            else:
                self.fail("Receiver required the web certificate or port")
            self.assertIsNone(proc.poll())
        finally:
            proc.terminate()
            proc.wait(3)


class Drafts(unittest.TestCase):
    @patch.dict(os.environ, DRAFT_SECONDS="2")
    def test_draft_is_replaced_and_never_forwarded(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = Path(tmp) / "worker"
            worker.write_text("""#!/usr/bin/env python3
import sys
print("WX1",flush=True)
while n:=sys.stdin.buffer.read(4):
 data=sys.stdin.buffer.read(int.from_bytes(n,'little'))
 print(len(data),flush=True)
""")
            worker.chmod(0o755)
            with dashboard("--persistent", "--transcribe", worker, "--forecast-seconds", "6") as (proc, read):
                for size in [2, 4, 6]:
                    proc.stdin.write(bytes(192000))
                    proc.stdin.flush()
                    for _ in range(100):
                        state = json.loads(read("api"))
                        if size == 6 and state["events"] or size < 6 and state["draft"] and state["draft"]["text"] == str(size*96000):
                            break
                        time.sleep(.02)
                    else:
                        self.fail("No draft or final transcript")
                    if size < 6:
                        self.assertFalse(state["events"])
                self.assertIsNone(state["draft"])
                self.assertEqual([e["kind"] for e in state["events"]], ["transcript"])

    @patch.dict(os.environ, DRAFT_SECONDS="4")
    def test_delayed_final_yields_no_extra_drafts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            worker = root / "worker"
            worker.write_text("""#!/usr/bin/env python3
from pathlib import Path
import sys,time
root = Path(__file__).parent
print("WX1", flush=True)
while n := sys.stdin.buffer.read(4):
    size = int.from_bytes(n, 'little')
    sys.stdin.buffer.read(size)
    with (root / 'calls').open('a') as log:
        print(size // 96000, file=log)
    if size == 6 * 96000:
        (root / 'busy').touch()
        while not (root / 'go').exists():
            time.sleep(.01)
    print('caption', flush=True)
""")
            worker.chmod(0o700)
            with dashboard("--persistent", "--transcribe", worker, "--forecast-seconds", "6") as (proc, read):
                try:
                    proc.stdin.write(bytes(6 * 96000))
                    proc.stdin.flush()
                    for _ in range(150):
                        if (root / 'busy').exists():
                            break
                        time.sleep(.02)
                    self.assertTrue((root / 'busy').exists())
                    proc.stdin.write(bytes(6 * 96000))
                    proc.stdin.flush()
                    for _ in range(150):
                        if json.loads(read("api"))["bytes"] >= 12 * 96000:
                            break
                        time.sleep(.02)
                    self.assertGreaterEqual(json.loads(read("api"))["bytes"], 12 * 96000)
                finally:
                    (root / 'go').touch()
            self.assertEqual((root / 'calls').read_text().splitlines(), ["4", "6", "6"])
