from pathlib import Path

import numpy as np
import torch
import torchaudio
from torch import nn

torch.set_num_threads(5)
bundle = torchaudio.pipelines.WAV2VEC2_ASR_BASE_960H
labels = bundle.get_labels()


def encoder(size):
    params = dict(bundle._params, encoder_num_layers=10 if size == "small" else 12)
    return torchaudio.models.wav2vec2_model(**params)


def init(size):
    model = encoder("medium")
    state = torch.load("base.pt", weights_only=True, map_location="cpu")
    for key in ["aux.weight", "aux.bias"]:
        state[key] = state[key][[0] + list(range(4, 32))]
    model.load_state_dict(state)
    if size == "small":
        del model.encoder.transformer.layers[7:9]
    return model.eval()


def head(size):
    width = 96 if size == "small" else 384
    return nn.Sequential(
        nn.Linear(768, width), nn.GELU(), nn.Dropout(0.15), nn.Linear(width, 29)
    )


def decode(logits):
    ids = logits.argmax(-1).unique_consecutive().tolist()
    return " ".join(
        "".join(labels[i] for i in ids if i).replace("|", " ").lower().split()
    )


def language(rows):
    counts = {}
    for row in rows[:180]:
        context = "|"
        for ch in row[2].upper().replace(" ", "|") + "|":
            for n in range(min(6, len(context)) + 1):
                key = context[-n:] if n else ""
                counts.setdefault(key, np.zeros(29))[labels.index(ch)] += 1
            context += ch
    lm = {}
    for k in sorted(counts, key=len):
        base = lm[k[1:]] if k else np.ones(29) / 29
        lm[k] = (counts[k] + 3 * base) / (counts[k].sum() + 3)
    return {k: (np.log(p) * 0.68 + 1.15).tolist() for k, p in lm.items()}


def beam(logits, lm):
    # Viterbi CTC with character backoff, allow unseen words.
    scores = {("|", 0): 0.0}
    values, indices = (logits / 1.45).topk(7)
    for vs, ids in zip(values.tolist(), indices.tolist()):
        nxt = {}
        for (s, last), score in scores.items():
            ctx = s[-6:]
            while ctx not in lm:
                ctx = ctx[1:]
            for v, i in zip(vs, ids):
                if v < vs[0] - 9:
                    break
                add = i and i != last
                key = (s + labels[i] if add else s, i)
                val = score + v + (lm[ctx][i] if add else 0)
                if val > nxt.get(key, -1e30):
                    nxt[key] = val
        scores = dict(sorted(nxt.items(), key=lambda a: -a[1])[:24])
    return " ".join(next(iter(scores))[0].lower().replace("|", " ").split())


def transcribe():
    import json
    import math
    import os
    import sys

    rate = int(os.environ.get("SAME_RATE", "48000"))
    if not 1000 <= rate <= 384000:
        sys.exit("Invalid SAME_RATE")
    raw = sys.stdin.buffer.read()
    if len(raw) % 2:
        sys.exit("Incomplete PCM sample")
    x = torch.from_numpy(np.frombuffer(raw, dtype="<i2").astype("float32")) / 32768
    if len(x) < rate // 5 or x.abs().max() < 0.0002:
        return
    if rate != 16000:
        from scipy.signal import resample_poly

        g = math.gcd(rate, 16000)
        x = torch.from_numpy(resample_poly(x.numpy(), 16000 // g, rate // g))
    size = os.environ.get("SAME_MODEL", "small")
    if size not in ("small", "medium"):
        sys.exit("Expected SAME_MODEL small or medium")
    root = Path(os.environ.get("SAME_MODELS", Path(__file__).parent))
    state = torch.load(
        root / (size + ".pth"), map_location="cpu", weights_only=True, mmap=True
    )
    m = encoder(size).eval()
    m.load_state_dict(state["model"], assign=True)
    h = head(size).eval()
    h.load_state_dict(state["adapter"])
    lm = json.loads((root / "lm.json").read_text())
    words = []
    with torch.inference_mode():
        while len(x):
            end = len(x)
            if end > 20 * 16000:
                energy = x[15 * 16000 : 20 * 16000].view(-1, 800).square().mean(1)
                end = 15 * 16000 + int(energy.argmin()) * 800 + 400
            clip, x = x[:end], x[end:]
            if len(clip) < 3200 or clip.std() < 0.0001:
                continue
            f = m.extract_features(clip[None])[0][-1][0]
            words.append(beam(m.aux(f) + h(f), lm))
    print(" ".join(filter(None, words)))


if __name__ == "__main__":
    transcribe()
