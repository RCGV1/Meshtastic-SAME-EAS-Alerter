#!/usr/bin/env bash
# Inputs are a Linux ARM64 Cargo release directory, and a new output folder.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${1:?provide the ARM64 release directory}
wx=target/WXWhisper
models=$wx/models
[[ $(git -C "$wx" rev-parse HEAD) == "$(cat speech/WXWHISPER_REV)" ]] || { echo "Run speech/setup both cpu first" >&2; exit 1; }
out=${2:?provide an unused output directory}
mkdir "$out"
cp "$bin"/{Meshtastic-SAME-EAS-Alerter,wxwhisper} etc/systemd/same-* etc/pi/{setup,README.md} speech/pi_bench.py speech/live_bench.py LICENSE "$out/"
mkdir -p "$out"/{licenses,models/small,models/medium}
cp "$wx"/rust/src/{Whisper.txt,Jellyfish-LICENSE} "$out/licenses/"
cp "$wx"/licenses/NOTICE.md speech/WXWHISPER_REV "$out/licenses/"
cp "$models/places.json.gz" "$out/models/"
for size in small medium; do
    cp "$models/$size"/{config.json,weights.npz,weather.safetensors,status.safetensors} "$out/models/$size/"
done
cd "$out"
chmod +x pi_bench.py live_bench.py setup same-receiver wxwhisper Meshtastic-SAME-EAS-Alerter
hash_files() {
    if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}
hash_files models/places.json.gz models/{small,medium}/* >models.sha256
hash_files Meshtastic-SAME-EAS-Alerter wxwhisper setup same-* pi_bench.py live_bench.py models.sha256 licenses/* >SHA256SUMS
