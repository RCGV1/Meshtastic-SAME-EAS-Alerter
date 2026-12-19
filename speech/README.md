# WXWhisper in Rust

The Pi service preloads one Candle process and reuses its weights across alerts. The generic --transcribe option still accepts single-use executables. Add --persistent to use the WXWhisper worker. Audio processing, inference, the trained adapter, English decoding and place corrections all run in Rust. No interpreter, network or weight conversion is needed for inference. SAME decoding and packet delivery stay independent. Speech is experimental and can omit cancellations, change times or invent place names.

## Build and run

The receiver uses the [WXWhisper beta](https://github.com/RCGV1/WXWhisper) launcher, models and Rust or Python worker directly. The receiver owns audio capture, previews and packet routing. A plain `cargo build` needs no WXWhisper checkout.

From the repository root, use Git, stable Rust, curl and Python 3.11+ for one-time setup. Set SAME_PYTHON if needed. Choose one command.

```sh
speech/setup small cpu
speech/setup both metal
speech/setup medium accelerate
```

Setup fetches the commit in `speech/WXWHISPER_REV` under `target/WXWhisper`, verifies the selected weights with the upstream downloader and builds both binaries with their own lockfiles. Subsequent runs reuse verified weights. Rust inference works offline. Cargo clean removes this cache including weights. To update, change the pin to a reviewed full commit hash and rerun setup with your model and device. Use `speech/setup --check` to test the pinned source without downloading base weights.

The launcher defaults to Small. Set SAME_MODEL=medium when installing Medium only. To supply a separate beta model tree, set SAME_MODELS to its root. Each size needs config.json, weights.npz, weather.safetensors and status.safetensors. For pre-beta models set SAME_STATUS=0. Keep places.json.gz at the root for location corrections.

```sh
speech/transcribe < voice-48k.pcm
SAME_MODEL=medium speech/transcribe < voice-48k.pcm
target/release/Meshtastic-SAME-EAS-Alerter --simulate --fast --test-channel 0 --voice-seconds 180 --transcribe speech/transcribe < broadcast-48k.pcm
```

Input is mono signed little-endian 16-bit PCM until EOF. The receiver supplies SAME_RATE in Hz. Standalone input defaults to 48000. The executable returns one line of text, or no output for silence. The first Metal use can take extra seconds for kernel compilation.

| Setting | Default | Options |
|---|---|---|
| SAME_MODEL | small | small or medium |
| SAME_DEVICE | metal in Metal builds, cpu otherwise | cpu or metal |
| SAME_PRECISION | full | q8 compresses CPU projections and tied embeddings in memory, preserving adapter precision and original files |
| SAME_ADAPT | 0.6 | residual strength, 0 disables the adapter |
| SAME_CORRECT | 1 | 0 disables time and place corrections |
| WXWHISPER_BIN | target/release/wxwhisper | custom binary path for speech/transcribe |
| SAME_ENGINE | rust | python selects the upstream MLX backend |
| SAME_STATUS | 1 | 0 disables the extra decoding passes for ambiguous status |

The optional US gazetteer is a filtered and rounded extract from [GeoNames](https://download.geonames.org/export/dump/US.zip) under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Location lists require at least three nearby matches. This cannot determine alert coverage. The embedded byte vocabulary, suppression list and 80-band mel filter are from the English OpenAI Whisper assets in mlx-whisper 0.4.3. See target/WXWhisper/rust/src/Whisper.txt and target/WXWhisper/rust/src/Jellyfish-LICENSE for attribution.

## Live previews

```sh
target/release/Meshtastic-SAME-EAS-Alerter --simulate --fast --timings --transcribe speech/transcribe --persistent --preview-seconds 5 --voice-seconds 180 < broadcast-48k.pcm
```

The receiver looks for a sustained 1050 Hz attention tone. Following a tone, it waits for an increase in energy and retains 300 ms of lead-in. This heuristic can miss quiet speech. Without a tone it starts at header confirmation after checking the first five seconds. The preview is provisional and local. To send one provisional sentence after two matching passes, use the separate [early forwarding option](../docs/receiver.md#transcript-forwarding). The complete capture goes through the normal decoder at the end. For repeated chunks instead use --live-seconds 25. Preview mode and chunk mode are mutually exclusive.

The WX1 worker is local over stdin and stdout. It announces readiness with `WX1` and a newline. Send each request as a four-byte little-endian unsigned byte length and that many mono s16le bytes. Replies are single UTF-8 lines, empty for silence. The rate and model stay fixed. Each request starts fresh decoder state. A failed connection triggers one restart and retry. The beta may run five additional decodes for a short ambiguous status phrase. If previews are slow, compare SAME_STATUS=0 on the same recording. This turns off the extra check for final transcripts too. It has no effect on packet selection.

Both upstream engines support WX1. The older weather and legacy experiments are single-use.

Use `speech/live_bench.py small q8 *.pcm --binary /path/to/wxwhisper` on Linux for persistent CPU timings. Pass medium and full for the other settings. The harness takes 48 kHz clips, records elapsed time, process high-water RSS and the input hash, and emits JSON lines. Window 0 means the entire clip. For gated windows use --onsets with a text file containing one PCM path and start offset in seconds per line. Only positive offsets are replayed. The receiver prints preview_offset_ms with --timings. The benchmark measures inference separately from audio arrival.

## Benchmark on macOS

The optional Python 3.12 comparison harness uses speech/benchmark-requirements.txt. Install into speech/.venv or set SAME_PYTHON to a matching interpreter. Keep the original five receiver MP3 files under the training workspace work/rc and the release manifest under outputs/WXWhisper/benchmark. The harness verifies the MP3 hashes, extracts six reference intervals and matches the original CLI resampling. Additional recordings can be included as one 48 kHz file per name in pcm/ with the same stem in results/ref/ as a .txt file.

```sh
mkdir -p pcm
speech/.venv/bin/python speech/benchmark.py prepare pcm results /path/to/weather-radio-speech
for run in python:1 rust:1 rust:2 python:2 python:3 rust:3
do
  speech/.venv/bin/python speech/benchmark.py "${run%:*}" pcm results "${run#*:}"
done
speech/.venv/bin/python speech/score.py results
speech/setup --check
```

Use an empty results directory. Each run includes a fresh process and model load. The scorer uses the same Whisper English normalization and mph rule, omits bracketed uncertainty markers, and counts all decoded words. RSS and footprint are separate macOS process measures. The optional ignored test reads the release gazetteer.

## Older experiments

After setup, SAME_ENGINE=weather and SAME_ENGINE=legacy select the previous Python experiments with their separate weight directories. Python training and baseline evaluation are independent of the native executable.

## Receiver regression replays

Replay archived 48 kHz mono s16le files from the project root. This checks packet routing for expired alerts, local previews, final transcripts and silent mesh output for routine forecasts. Provide one event per alert file. This test assumes a test channel of 1 and expects all replay packets to be ordinary text. Use the original full recordings including SAME tones. Only supply forecasts without headers. The JSON lines contain the input hashes and receiver logs.

```sh
python3 speech/replay.py --alert TOA oklahoma.raw --alert RWT milwaukee.raw --alert FFW tennessee.raw --forecast forecasts/*.pcm > trials.jsonl
```

Use --model small or --model medium to select a single model, or --engine python to compare MLX.
