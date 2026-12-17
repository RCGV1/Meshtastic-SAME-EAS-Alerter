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

### Running with meshtasticd

With a configured local daemon and SDR, use the following pipeline. This is a live broadcast command. Choose the frequency and channel for your station.

```sh
rtl_fm -f 162550000 -s 48000 -r 48000 | target/release/Meshtastic-SAME-EAS-Alerter --meshtasticd --alert-channel 0 --fast --timings
```

The default daemon endpoint is 127.0.0.1:4403. Use `--meshtasticd 127.0.0.1:4404` for another port. Choose only one of meshtasticd, host, port or simulation. The daemon owns the radio. Keep its plaintext TCP API on loopback or a trusted network.

Both TCP options connect at startup, skip the node database (configuration ID 69420), reuse the connection, drain unsolicited data and send a heartbeat every 30 seconds while idle. An idle disconnect triggers reconnection. Connection failures retry after five seconds while idle. A pending write uses up to three connection attempts by default. Uncertain writes are never automatically replayed. Serial opens on demand per packet. See the [Meshtastic protocol guide](https://github.com/meshtastic/meshtastic-sdk/blob/main/docs/protocol.md).

For unattended operation, [etc/systemd](etc/systemd) contains a sample service, launcher and environment file for Debian or Raspberry Pi OS. Review before installing. Create a dedicated same-alerter user with SDR access, check the plugdev group exists, and install rtl_fm and meshtasticd. Place the release binary and executable same-receiver in /usr/local/bin. Copy same-alerter.env to /etc/default/same-alerter and set FREQUENCY_HZ and ALERT_CHANNEL. Install same-alerter.service in /etc/systemd/system, reload systemd and start the service when ready to broadcast. Monitor with `journalctl -fu same-alerter`. The example suppresses weekly tests.

### Latency and formatting

| Option | Effect |
|---|---|
| `--fast` | Forward after two consecutive matching parsed SAME headers within 10 seconds. The normal decoder handles disagreements. The final matching header is suppressed to avoid duplicate delivery. Speech capture still follows the normal decoder. |
| `--timings` | Print audio position from stream start and elapsed queue-to-write time per packet. The write measurement includes any pacing and connection delays. |
| `--packet-gap-ms 2000` | Minimum spacing between live writes, 0–60000 ms. Former default was 20000. Increase for slow links or busy meshes. |
| `--packet-bytes 200` | Split text at UTF-8 boundaries, 40–200 bytes per packet. |
| `--attempts 3` | 1–8 foreground connection attempts. |
| `--timeout-ms 10000` | Connect and I/O timeout, 100–60000 ms per operation. |
| `--prefix WX --compact` | Add a label and omit issuer and callsign to save airtime. |

Fast mode is opt-in. A pair of identically corrupted headers could pass before a third burst arrives. Location and test filters always apply. Notification delivery and speech recognition use separate workers. Monitor stderr for queue limits and failed sends.

Try `python3 sim/player.py --fast --timings --realtime` without hardware. For a reproducible benchmark run `python3 sim/latency.py target/release/Meshtastic-SAME-EAS-Alerter --fast` and repeat without --fast. Each run uses a new process, 10 ms audio blocks, one second of initial silence and a TCP loopback device with 100 ms configuration delay. The timer measures from the first header tone to the complete text packet at the TCP endpoint. It excludes the initial silence and radio airtime.

### Areas

See [U.S. counties](data/us.csv) and [marine zones](data/marine.csv). A leading zero covers all subdivisions. A trailing 000 covers the whole state or marine area. Unknown codes remain numeric. Marine names come from the [NWS April 2026 coastal and Great Lakes zone file](https://www.weather.gov/gis/MarineZones) with [NWS pseudo-state codes](https://www.weather.gov/marine/nws_dissemination). Refresh with `uv run --with pyshp scripts/locations.py` after reviewing the source date and mapping.

## Speech and routine forecasts

See [speech setup](speech/README.md). The optional adapter receives signed little-endian 16-bit mono PCM on stdin, the rate in SAME_RATE and writes plain text to stdout. Use a trusted offline executable. No speech weights ship in the source tree.

```sh
python3 sim/player.py --voice speech.raw --transcribe speech/transcribe
```

On the receiver, `--transcribe speech/transcribe` captures accepted alert audio until end-of-message, EOF or 120 seconds. For long recordings use `--voice-seconds 180` (range 10–300). Above 135 seconds the receiver can continue through the decoder’s idle timeout, so a missing end marker can include unrelated audio. With `--timings`, stderr shows the captured duration and recognition time. The header goes out independently. Transcripts are labeled unverified and displayed locally. Explicit `--forward-transcripts` also sends them to the alert's selected channel and configured ntfy topic. This is experimental. Test in simulation first.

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

The receiver lives in src/audio.rs, routing in src/alert.rs, radio framing in src/mesh.rs fast matching in src/fast.rs, settings in src/config.rs and delivery workers in src/delivery.rs. src/main.rs coordinates the pipeline.

![Example alert](images/Flood.jpg)

This project is independent of Meshtastic LLC. Meshtastic® is its registered trademark. See [LICENSE](LICENSE). For project support contact RCGV_ on Discord or Benjaminfaer@gmail.com.
