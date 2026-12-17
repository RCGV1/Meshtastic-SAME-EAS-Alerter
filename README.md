# Meshtastic SAME EAS Alerter

Forward U.S. NOAA Weather Radio SAME alerts to a Meshtastic channel over USB serial or TCP. The Rust application decodes audio and encodes Meshtastic protobufs directly. The core receiver runs offline without the Meshtastic Python CLI.

**Experimental supplemental receiver.** Keep an official warning source available. A successful radio write does not confirm delivery to other nodes. Speech recognition can omit cancellations or change places, times and hazards.

## Try it without hardware

Install current stable Rust and Python 3. From this directory run

```sh
python3 sim/player.py --marine --noise 180
```

Expect one Required Weekly Test on simulated channel 2 for Chesapeake Bay (ANZ530). The player generates three SAME bursts and end markers, substitutes mono PCM for rtl_fm and sends it through the real decoder. The simulator validates and displays outbound protobufs locally. It never opens a radio or posts to ntfy. Keep test recordings off the air.

- Add `--speak` for local readout with macOS say or Linux espeak-ng. Only decoded text goes to the speaker.
- Use `--realtime` to pace playback, or `--voice speech.raw` to insert a 48 kHz mono signed 16-bit little-endian recording.
- Use `--wav recording.wav` to replay a whole mono 16-bit PCM WAV at its own sample rate. A file without a decodable header prints a diagnostic.
- Pass `--binary /path/to/Meshtastic-SAME-EAS-Alerter` to skip the Cargo build.

## Receive live U.S. alerts

Install rtl-sdr, attach the SDR and a configured radio, and build with `cargo build --release --locked`. Substitute your local NOAA frequency in Hz and radio port. **Without --simulate accepted alerts go to the live radio.**

```sh
rtl_fm -f 162550000 -s 48000 -r 48000 | target/release/Meshtastic-SAME-EAS-Alerter --port /dev/ttyACM0 --alert-channel 0 --locations 006085,006087
```

Use `--host 192.168.1.20:4403` instead of a serial path for TCP. With neither option, the application tries a single detected USB serial device. On a Pi, grant your user serial device access. Specify the port if detection fails. Input is little-endian signed 16-bit mono PCM. Set `--rate` to match the stream (8–96 kHz, default 48 kHz).

| Option | Behavior |
|---|---|
| `--alert-channel 0` | Broadcast on channel index 0–7 |
| `--test-channel 2` | Send tests separately. Omit to suppress tests |
| `--hops 3` | Set mesh hop limit from 1 to 7 |
| `--locations 073000,006085` | Accept matching areas. Omit for all. National events bypass this filter |
| `--ntfy https://server/topic` | Also post accepted messages using curl. The title is the decoded event. Use a trusted private topic |
| `--simulate` | Local packet inspection only. Conflicts with host, port and ntfy |

Each radio connection requests configuration and waits for a matching completion ID. Failed connections get up to three attempts. Messages split at UTF-8 boundaries up to 200 bytes with a 20-second interval between live packets. Writes with uncertain results are not retried. Delivery and speech workers run separately from audio ingestion. Watch stderr for failures and queue limits.

### Areas

See [U.S. counties](data/us.csv) and [marine zones](data/marine.csv). A leading zero covers all subdivisions. A trailing 000 covers the whole state or marine area. Unknown codes remain numeric. Marine names come from the [NWS April 2026 coastal and Great Lakes zone file](https://www.weather.gov/gis/MarineZones) with [NWS pseudo-state codes](https://www.weather.gov/marine/nws_dissemination). Refresh with `uv run --with pyshp scripts/locations.py` after reviewing the source date and mapping.

## Speech and routine forecasts

See [speech setup](speech/README.md). The optional adapter receives signed little-endian 16-bit mono PCM on stdin, the rate in SAME_RATE and writes plain text to stdout. Use a trusted offline executable. No speech weights ship in the source tree.

```sh
python3 sim/player.py --voice speech.raw --transcribe speech/transcribe
```

On the receiver, `--transcribe speech/transcribe` captures accepted alert audio until end-of-message, EOF or 120 seconds. The header goes out independently. Transcripts are labeled unverified and displayed locally. Explicit `--forward-transcripts` also sends them to the alert's selected channel and configured ntfy topic. This is experimental. Test in simulation first.

Use `--forecast-seconds 30` with transcription for local monitoring of audio between alerts. These timed windows can include station IDs, noise or parts of announcements. They never trigger mesh alerts. Choose windows longer than inference time. Three clips can wait in memory before new clips are dropped with a warning.

### Canadian Coast Guard

Canadian support is limited to listening to [Coast Guard continuous marine broadcasts](https://www.canada.ca/en/canadian-coast-guard/corporate/publications/radio-aids-marine-navigation/environment-climate-change-marine-ice-warning-forecast-programs.html). Feed demodulated audio for your local station. This mode bypasses SAME decoding and disables mesh and ntfy output. The experimental model targets English speech.

```sh
target/release/Meshtastic-SAME-EAS-Alerter --coast-guard --forecast-seconds 30 --transcribe speech/transcribe < marine.raw
```

## Raspberry Pi OS simulation

Install QEMU with qemu-system-aarch64, mtools, device-tree-compiler (fdtput), Python 3 and Rust via rustup. Download and verify the [Raspberry Pi OS Lite 64-bit image](https://www.raspberrypi.com/software/operating-systems/), then decompress the .xz file. Allow disk space for a temporary copy.

```sh
rustup target add aarch64-unknown-linux-musl
python3 sim/pi.py /path/to/raspios-trixie-arm64-lite.img
```

Tested with the 2026-12-16 Lite image. The script builds a static ARM64 binary, copies the disk, configures the guest UART, boots the Pi 3B kernel and read-only root filesystem into a minimal shell and checks the simulated marine packet. It bypasses systemd and first-run setup. It uses no guest network or USB passthrough. Other image layouts may require changes to the boot filenames or serial console.

## Development

Run `just check` or see [.github/workflows/check.yml](.github/workflows/check.yml) for individual commands. Tests require Python 3 and curl. A loopback test emulates the radio config exchange, decodes a broadcast and checks the ntfy POST. Use `cargo audit` for RustSec dependency advisories.

The receiver lives in src/audio.rs, routing in src/alert.rs, radio framing in src/mesh.rs and CLI and delivery in src/main.rs.

![Example alert](images/Flood.jpg)

This project is independent of Meshtastic LLC. Meshtastic® is its registered trademark. See [LICENSE](LICENSE). For project support contact RCGV_ on Discord or Benjaminfaer@gmail.com.
