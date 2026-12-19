"""Recompute normalized word edits and summarize repeated matched CLI trials."""

import csv
import json
import re
import sys
from pathlib import Path
from statistics import median

from benchmark import words
from rapidfuzz.distance import Levenshtein


def summarize(out):
    groups = {}
    hashes = {}
    for path in sorted(out.glob("*-*.jsonl")):
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        for row in rows:
            clip = row["clip"]
            if hashes.setdefault(clip, row["sha256"]) != row["sha256"]:
                raise ValueError(f"PCM mismatch for {clip}")
            ref = words(
                re.sub(r"\[[^\]]+\]", "", (out / "ref" / (clip + ".txt")).read_text())
            )
            row.update(
                words=len(ref), errors=Levenshtein.distance(ref, words(row["text"]))
            )
            groups.setdefault((row["size"], clip, row["engine"]), []).append(row)
    records = []
    for (size, clip, engine), runs in sorted(groups.items()):
        assert len({r["rep"] for r in runs}) == len(runs)
        assert len({r["text"] for r in runs}) == 1, (size, clip, engine)
        r = runs[0]
        records.append(
            {
                "size": size,
                "clip": clip,
                "engine": engine,
                "reps": len(runs),
                "audio": r["audio"],
                "words": r["words"],
                "errors": r["errors"],
                "seconds": median(x["seconds"] for x in runs),
                "rss": max(x["rss"] for x in runs),
                "footprint": max(x["footprint"] for x in runs),
            }
        )
    with (out / "summary.csv").open("w") as f:
        writer = csv.DictWriter(f, fieldnames=records[0].keys())
        writer.writeheader()
        writer.writerows(records)
    for group in ("receiver", "archive", "all"):
        for size in ("small", "medium"):
            for engine in ("python", "rust"):
                matching = [
                    r
                    for r in records
                    if r["size"] == size
                    and r["engine"] == engine
                    and (
                        group == "all"
                        or r["clip"][0].isupper() == (group == "receiver")
                    )
                ]
                if not matching:
                    continue
                audio, seconds, errors, n = [
                    sum(r[k] for r in matching)
                    for k in ("audio", "seconds", "errors", "words")
                ]
                rss, foot = [
                    max(r[k] for r in matching) / 2**20 for k in ("rss", "footprint")
                ]
                print(
                    f"{group} {size} {engine} {audio:.2f}s in {seconds:.2f}s {audio / seconds:.1f}x {errors}/{n} {errors / n:.2%} RSS {rss:.0f} MiB footprint {foot:.0f} MiB"
                )


if __name__ == "__main__":
    summarize(Path(sys.argv[1]))
