import socket
import subprocess
import unittest
from contextlib import contextmanager

from sim.player import APP, ROOT, fixture

BIN = ROOT / "target" / "debug" / APP


def receive(stream):
    header = stream.read(4)
    assert header[:2] == b"\x94\xc3"
    return stream.read(int.from_bytes(header[2:], "big"))


def handshake(listener):
    conn, _ = listener.accept()
    conn.settimeout(5)
    with conn.makefile("rb") as stream:
        request = receive(stream)
        assert request == b"\x18\xac\x9e\x04", request
        conn.sendall(b"\x94\xc3\x00\x04\x38" + request[1:])
    return conn


@contextmanager
def daemon(*args):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(5)
        endpoint = "127.0.0.1:" + str(listener.getsockname()[1])
        with subprocess.Popen(
            [BIN, "--meshtasticd", endpoint, "-t", "2", "--fast", *args],
            stdin=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as app:
            try:
                yield listener, app
            finally:
                if app.poll() is None:
                    app.kill()


class Daemon(unittest.TestCase):
    def test_warm_connection_and_reuse(self):
        # Finish the handshake before delivering the first PCM byte.
        with (
            daemon("--packet-bytes", "40", "--packet-gap-ms", "0") as (listener, app),
            handshake(listener) as conn,
            conn.makefile("rb") as stream,
        ):
            app.stdin.write(fixture())
            app.stdin.close()
            packets = []
            while stream.peek(1):
                packets.append(receive(stream))
            self.assertGreaterEqual(len(packets), 2)
            self.assertTrue(all(p.startswith(b"\x0a") for p in packets))
            self.assertIn(b"Required Weekly Test", packets[0])
            self.assertIn(b"LABTEST", packets[-1])
            self.assertEqual(app.wait(timeout=5), 0)

    def test_idle_daemon_restart(self):
        with daemon() as (listener, app):
            handshake(listener).close()
            with handshake(listener) as conn, conn.makefile("rb") as stream:
                app.stdin.write(fixture())
                app.stdin.close()
                self.assertIn(b"Required Weekly Test", receive(stream))
                self.assertEqual(app.wait(timeout=5), 0)

    def test_handshake_timeout_does_not_mark_alert_delivered(self):
        import tempfile
        from pathlib import Path
        from test_mesh_options import pcm
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp) / "sent"
            with daemon("--timeout-ms", "300", "--attempts", "1",
                        "--state-file", state) as (listener, app):
                # No handshake responses. Keep the TCP listener local and open.
                app.stdin.write(pcm("TOR"))
                app.stdin.close()
                self.assertNotEqual(app.wait(timeout=8), 0)
                self.assertIn(b"Radio write failed", app.stderr.read())
                self.assertFalse(state.exists() and state.read_bytes())
