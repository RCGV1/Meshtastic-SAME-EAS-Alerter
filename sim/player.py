#!/usr/bin/env python3
"""In-process SDR substitute. Play only a lab weekly test into a child process."""

import argparse
import math
import random
import subprocess
import sys
import time
import wave
from array import array
from pathlib import Path

RATE = 48000
ROOT = Path(__file__).resolve().parents[1]
APP = "Meshtastic-SAME-EAS-Alerter"


def burst(message):
    # 520 5/6 bits/s, LSB first, 3 or 4 complete cycles per bit.
    data = b"\xab" * 16 + message.encode("ascii")
    samples = array("h")
    for i in range(len(data) * 8):
        cycles = 3 + ((data[i // 8] >> (i % 8)) & 1)
        end = round((i + 1) * RATE * 0.00192)
        count = end - len(samples)
        samples.extend(
            round(12500 * math.sin(math.tau * cycles * j / count)) for j in range(count)
        )
    if sys.byteorder != "little":
        samples.byteswap()
    return samples.tobytes()


def fixture(marine=False, voice=b"", noise=0):
    silence = bytes(RATE * 2)
    area = "073530" if marine else "006085"
    header = f"ZCZC-WXR-RWT-{area}+0015-0011200-LABTEST -"
    pcm = silence + (burst(header) + silence) * 3 + silence * 2
    pcm += voice + silence + (burst("NNNN") + silence) * 3 + silence * 2
    if noise:
        rng = random.Random(17)
        samples = array("h", pcm)
        for i, value in enumerate(samples):
            samples[i] = max(-32768, min(32767, value + rng.randint(-noise, noise)))
        pcm = samples.tobytes()
    return pcm


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--marine", action="store_true")
    parser.add_argument("--fast", action="store_true")
    parser.add_argument("--timings", action="store_true")
    parser.add_argument("--speak", action="store_true")
    parser.add_argument("--realtime", action="store_true")
    parser.add_argument("--noise", type=int, default=0)
    parser.add_argument("--wav", type=Path, help="Replay an entire mono 16-bit PCM WAV")
    parser.add_argument("--voice", type=Path, help="48 kHz mono s16le file")
    parser.add_argument("--transcribe", type=Path)
    parser.add_argument("--binary", type=Path)
    args = parser.parse_args()
    binary = args.binary
    if not binary:
        subprocess.run(["cargo", "build", "--locked"], cwd=ROOT, check=True)
        binary = ROOT / "target" / "debug" / APP
    command = [str(binary.resolve()), "--simulate", "--test-channel", "2"]
    if args.fast:
        command.append("--fast")
    if args.timings:
        command.append("--timings")
    if args.speak:
        command.append("--speak")
    if args.transcribe:
        command.extend(["--transcribe", str(args.transcribe.resolve())])
    if args.wav:
        if args.voice or args.marine or args.noise:
            parser.error("--wav replaces the generated fixture")
        with wave.open(str(args.wav)) as wav:
            if wav.getnchannels() != 1 or wav.getsampwidth() != 2:
                parser.error("WAV must be mono 16-bit PCM")
            command.extend(["--rate", str(wav.getframerate())])
            pcm = wav.readframes(wav.getnframes()) + bytes(wav.getframerate() * 6)
            step = wav.getframerate() // 10 * 2
    else:
        pcm = fixture(
            args.marine, args.voice.read_bytes() if args.voice else b"", args.noise
        )
        step = RATE // 10 * 2
    with subprocess.Popen(command, stdin=subprocess.PIPE) as app:
        for start in range(0, len(pcm), step):
            app.stdin.write(pcm[start : start + step])
            if args.realtime:
                time.sleep(0.1)
        app.stdin.close()
        sys.exit(app.wait())


if __name__ == "__main__":
    main()
