"""Replay original WXWhisper receiver excerpts and optional saved alerter PCM on macOS."""

import hashlib
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

from rapidfuzz.distance import Levenshtein
from whisper_normalizer.english import EnglishTextNormalizer

normalize = EnglishTextNormalizer()


def words(s):
    return normalize(
        re.sub(r"miles (?:an|per) hour|m\.p\.h\.", "mph", s.lower())
    ).split()


def prepare(bench, recordings, pcm, refs):
    import numpy as np
    import soundfile as sf
    from scipy.signal import resample_poly

    files = json.loads((bench / "recordings.json").read_text())
    for i, (station, a, b, ref) in enumerate(
        json.loads((bench / "references.json").read_text())
    ):
        name, start, end, sha, filename = files[i]
        assert (station, a, b) == (name, start, end)
        f = next(
            p
            for p in recordings.rglob(filename)
            if hashlib.sha256(p.read_bytes()).hexdigest() == sha
        )
        x, s = sf.read(f, dtype="float32")
        if x.ndim > 1:
            x = x.mean(1)
        x = resample_poly(x, 16000, s)[round(a * 16000) : round(b * 16000)]
        raw = (np.clip(resample_poly(x, 3, 1), -1, 1) * 32767).astype("<i2").tobytes()
        (pcm / f"{station}-{i}.pcm").write_bytes(raw)
        (refs / f"{station}-{i}.txt").write_text(ref)


def run(engine, pcm, out, rep):
    if engine not in ("rust", "python") or not rep.isdigit():
        raise ValueError("expected rust or python and a numeric trial ID")
    (out / f"{engine}-{rep}.jsonl").touch(exist_ok=False)
    for size in ["small", "medium"]:
        for path in sorted((out / "ref").glob("*.txt")):
            data = (pcm / (path.stem + ".pcm")).read_bytes()
            env = dict(
                os.environ,
                SAME_ENGINE=engine,
                SAME_MODEL=size,
                SAME_RATE="48000",
                SAME_ADAPT="0.6",
                SAME_CORRECT="1",
            )
            start = time.perf_counter()
            proc = subprocess.run(
                ["/usr/bin/time", "-l", "speech/transcribe"],
                env=env,
                input=data,
                capture_output=True,
                check=False,
            )
            elapsed = time.perf_counter() - start
            log = proc.stderr.decode()
            if proc.returncode:
                raise RuntimeError(log)

            def metric(key, log=log):
                return int(re.search(r"(\d+)\s+" + key, log)[1])

            hyp = proc.stdout.decode().strip()
            ref = words(re.sub(r"\[[^\]]+\]", "", path.read_text()))
            row = {
                "engine": engine,
                "size": size,
                "clip": path.stem,
                "rep": rep,
                "seconds": elapsed,
                "audio": len(data) / 96000,
                "sha256": hashlib.sha256(data).hexdigest(),
                "rss": metric("maximum resident set size"),
                "footprint": metric("peak memory footprint"),
                "words": len(ref),
                "errors": Levenshtein.distance(ref, words(hyp)),
                "text": hyp,
            }
            print(
                size, path.stem, round(elapsed, 2), row["errors"], len(ref), flush=True
            )
            with (out / f"{engine}-{rep}.jsonl").open("a") as f:
                print(json.dumps(row), file=f)


if __name__ == "__main__":
    action, source, dest, arg = sys.argv[1:]
    pcm, out = Path(source), Path(dest)
    (out / "ref").mkdir(exist_ok=True, parents=True)
    pcm.mkdir(exist_ok=True, parents=True)
    if action == "prepare":
        prepare(
            Path(arg) / "outputs/WXWhisper/benchmark",
            Path(arg) / "work/rc",
            pcm,
            out / "ref",
        )
    else:
        run(action, pcm, out, arg)
