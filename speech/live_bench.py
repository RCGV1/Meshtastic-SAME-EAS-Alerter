#!/usr/bin/env python3
"""Measure persistent CPU WXWhisper from 48 kHz mono s16le files on Linux."""

import argparse
import hashlib
import json
import os
import struct
import subprocess
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("size", choices=["small", "medium"])
    parser.add_argument("precision", choices=["q8", "full"])
    parser.add_argument("clips", nargs="*", type=Path)
    parser.add_argument("--onsets", type=Path)
    parser.add_argument("--binary", default="./wxwhisper")
    parser.add_argument("--windows", type=int, nargs="+")
    args = parser.parse_args()
    env = dict(
        os.environ,
        SAME_MODEL=args.size,
        SAME_PRECISION=args.precision,
        SAME_DEVICE="cpu",
        SAME_RATE="48000",
        SAME_ADAPT="0.6",
        SAME_CORRECT="1",
    )
    env.setdefault("RAYON_NUM_THREADS", "4")

    def emit(**data):
        print(
            json.dumps(dict(size=args.size, precision=args.precision, **data)),
            flush=True,
        )

    start = time.monotonic()
    with subprocess.Popen(
        [args.binary, "--worker"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        env=env,
    ) as child:
        if child.stdout.readline() != b"WX1\n":
            raise RuntimeError("worker startup failed")
        emit(load=time.monotonic() - start)
        onsets = {}
        if args.onsets:
            onsets = {
                Path(key): float(value)
                for key, value in (
                    l.split() for l in args.onsets.read_text().splitlines()
                )
                if float(value) > 0
            }
        clips = sorted(
            onsets or args.clips, key=lambda p: (not p.stem.islower(), p.name)
        )
        for window in args.windows or (
            [6, 4, 10, 15] if onsets else [6, 10, 15, 0, 3, 25]
        ):
            for path in clips:
                data = path.read_bytes()
                digest = hashlib.sha256(data).hexdigest()
                if window and len(data) <= window * 96000:
                    continue
                offsets = [onsets.get(path, 0)]
                if not onsets and window in (6, 10, 15) and path.stem.islower():
                    offsets.append(window - 1)
                for offset in offsets:
                    pcm = (
                        data[round(96000 * offset) : round(96000 * (offset + window))]
                        if window
                        else data
                    )
                    start = time.monotonic()
                    child.stdin.write(struct.pack("<I", len(pcm)))
                    child.stdin.write(pcm)
                    child.stdin.flush()
                    line = child.stdout.readline()
                    elapsed = time.monotonic() - start
                    if not line:
                        raise RuntimeError("worker stopped")
                    peak = int(
                        next(
                            s
                            for s in Path(f"/proc/{child.pid}/status")
                            .read_text()
                            .splitlines()
                            if s.startswith("VmHWM:")
                        ).split()[1]
                    )
                    emit(
                        clip=path.stem,
                        sha256=digest,
                        window=window,
                        offset=offset,
                        audio=len(pcm) / 96000,
                        seconds=elapsed,
                        rss_kib=peak,
                        text=line.decode().strip(),
                    )
        child.stdin.close()
        if child.wait():
            raise RuntimeError("worker exit failure")


if __name__ == "__main__":
    main()
