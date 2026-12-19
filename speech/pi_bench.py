#!/usr/bin/env python3
"""Linux per-process benchmark. Input is mono signed 16-bit LE PCM at 48 kHz."""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


def trial(binary, clip, size, mode):
    env = dict(
        os.environ,
        SAME_MODEL=size,
        SAME_RATE="48000",
        SAME_DEVICE="cpu",
        SAME_ADAPT="0.6",
        SAME_CORRECT="1",
        SAME_PRECISION=mode,
    )
    duration = clip.stat().st_size / 96000
    if duration <= 0 or clip.stat().st_size % 2:
        raise ValueError(f"Invalid recording {clip}")
    digest = hashlib.sha256(clip.read_bytes()).hexdigest()
    with clip.open("rb") as audio, tempfile.TemporaryFile() as output:
        start = time.monotonic()
        with subprocess.Popen([binary], stdin=audio, stdout=output, env=env) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
            elapsed = time.monotonic() - start
            if proc.returncode:
                raise subprocess.CalledProcessError(proc.returncode, binary)
        output.seek(0)
        text = output.read().decode().strip()
    if not text:
        raise ValueError(f"No speech recognized in {clip}")
    return {
        "clip": clip.stem,
        "sha256": digest,
        "size": size,
        "precision": mode,
        "audio": duration,
        "seconds": elapsed,
        "rtf": elapsed / duration,
        "rss_kib": usage.ru_maxrss,
        "text": text,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("clips", type=Path, nargs="+")
    parser.add_argument("--binary", default="/opt/same-alerter/current/wxwhisper")
    parser.add_argument("--precision", choices=["q8", "full"], default="q8")
    parser.add_argument("--size", choices=["small", "medium", "both"], default="both")
    args = parser.parse_args()
    os.environ.setdefault("SAME_MODELS", "/opt/same-alerter/current/models")
    os.environ.setdefault("RAYON_NUM_THREADS", "4")
    for size in ["small", "medium"] if args.size == "both" else [args.size]:
        for clip in args.clips:
            print(
                json.dumps(trial(args.binary, clip, size, args.precision)), flush=True
            )


if __name__ == "__main__":
    main()
