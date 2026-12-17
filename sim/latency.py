"""Measure first SAME burst to TCP text on a loopback radio, without RF."""

import argparse
import socket
import statistics
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from player import RATE, fixture


def read_frame(stream):
    while stream.read(1) == b"\x94":
        marker = stream.read(1)
        if marker == b"\xc3":
            return stream.read(int.from_bytes(stream.read(2), "big"))
        if marker != b"\x94":
            break
    raise RuntimeError("unexpected radio prefix")


def device(listener, delay):
    conn, _ = listener.accept()
    with conn, conn.makefile("rb") as stream:
        conn.settimeout(15)
        request = read_frame(stream)
        assert request[0] == 0x18
        # Same varint nonce in FromRadio.config_complete_id (field 7).
        reply = b"\x38" + request[1:]
        time.sleep(delay / 1000)
        conn.sendall(b"\x94\xc3" + len(reply).to_bytes(2, "big") + reply)
        packet = read_frame(stream)
        arrival = time.perf_counter()
        assert packet[0] == 0x0A and b"Required Weekly Test" in packet
        return arrival


def trial(binary, pcm, delay, fast):
    with socket.socket() as listener, ThreadPoolExecutor(1) as pool:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(12)
        result = pool.submit(device, listener, delay)
        host = "127.0.0.1:" + str(listener.getsockname()[1])
        with subprocess.Popen(
            [binary, "--host", host, "-t", "2"] + (["--fast"] if fast else []),
            stdin=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as app:
            start = time.perf_counter()
            # 10 ms blocks. The fixture starts with one second of silence.
            step = RATE // 50
            for pos in range(0, len(pcm), step):
                if result.done():
                    break
                app.stdin.write(pcm[pos : pos + step])
                app.stdin.flush()
                time.sleep(
                    max(0, start + (pos + step) / (2 * RATE) - time.perf_counter())
                )
            app.stdin.close()
            elapsed = (result.result() - start - 1) * 1000
            if app.wait(timeout=10):
                raise RuntimeError(app.stderr.read().decode())
            return elapsed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--delay-ms", type=int, default=100)
    parser.add_argument("--fast", action="store_true")
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    signal = fixture()
    runs = [
        trial(args.binary.resolve(), signal, args.delay_ms, args.fast)
        for _ in range(args.runs)
    ]
    print("First burst to TCP (ms)", [round(r, 2) for r in runs])
    print(
        f"Median {statistics.median(runs):.2f} ms with {args.delay_ms} ms simulated configuration delay"
    )
