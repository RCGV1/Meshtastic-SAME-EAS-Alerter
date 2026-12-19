"""Replay 48 kHz mono s16le captures through both receiver and WX1 worker."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess


def replay(path, event, size, engine, binary, worker):
    data = path.read_bytes()
    cmd = [
        binary, "--simulate", "--timings", "--persistent", "--transcribe", worker,
    ]
    if event:
        cmd += [
            "--preview-seconds", "5" if size == "small" else "8",
            "--voice-seconds", "180", "--test-channel", "1", "--fast",
        ]
    else:
        cmd += ["--forecast-seconds", "180"]
    # Match shell redirection. Short pipe reads can shift the capture edges.
    with path.open("rb") as stream:
        result = subprocess.run(
            cmd, stdin=stream, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            env=dict(os.environ, SAME_MODEL=size, SAME_ENGINE=engine, SAME_RATE="48000"),
        )
    log = result.stdout.decode()
    packets = re.findall(r"^\[SIM .*$", log, re.M)
    ok = (result.returncode == 0 and log.count("speech_load_ms=") == 1
          and "failed" not in log.lower() and "ALERT_APP" not in log)
    if event:
        ok = (ok and packets and f"({event})" in packets[0]
              and "Preview ·" in log and "[unverified transcript]" in log
              and 0 <= log.find("packet=1") < log.find("Preview ·"))
        if event in {"RWT", "RMT"}:
            ok = ok and all("channel=1 " in p for p in packets)
    else:
        ok = ok and not packets and "[Weather radio, unverified]" in log
    if not ok:
        raise RuntimeError(f"Replay failed for {path} ({size}, {engine})\n{log}")
    print(json.dumps(dict(
        clip=path.name, engine=engine, model=size, sha256=hashlib.sha256(data).hexdigest(),
        packets=packets, log=log,
    )), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--alert", nargs=2, action="append", metavar=("EVENT", "FILE"), default=[])
    parser.add_argument("--forecast", type=Path, nargs="+", default=[])
    parser.add_argument("--engine", choices=["rust", "python"], default="rust")
    parser.add_argument("--model", choices=["small", "medium", "both"], default="both")
    parser.add_argument("--binary", default="target/release/Meshtastic-SAME-EAS-Alerter")
    parser.add_argument("--worker", default="speech/transcribe")
    args = parser.parse_args()
    if not args.alert and not args.forecast:
        parser.error("Provide --alert or --forecast")
    clips = [(Path(p), e) for e, p in args.alert] + [(p, None) for p in args.forecast]
    for model in (["small", "medium"] if args.model == "both" else [args.model]):
        for clip, code in clips:
            replay(clip, code, model, args.engine, args.binary, args.worker)
