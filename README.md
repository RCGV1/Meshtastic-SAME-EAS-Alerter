# Meshtastic SAME EAS Alerter

<p>
  <a href="https://www.weather.gov/"><img src="https://upload.wikimedia.org/wikipedia/commons/f/ff/US-NationalWeatherService-Logo.svg" width="100" alt="National Weather Service"></a>
  &nbsp;&nbsp;
  <a href="https://www.fema.gov/emergency-managers/practitioners/integrated-public-alert-warning-system/public/emergency-alert-system"><img src="https://upload.wikimedia.org/wikipedia/commons/1/15/EAS_new.svg" width="120" alt="Emergency Alert System"></a>
  &nbsp;&nbsp;
  <a href="https://meshtastic.org/"><img src="https://github.com/meshtastic/design/blob/master/Meshtastic%20Powered%20Logo/M-POWERED.png?raw=true" width="100" alt="Meshtastic Powered"></a>
</p>

Listen to NOAA Weather Radio, decode **Specific Area Message Encoding (SAME)** headers, and forward alerts for your area over Meshtastic. The Rust receiver can run offline. It can send the first packet as soon as it confirms the header, while the spoken bulletin is still playing.

**[v0.9.0-beta.2 · Hardware beta](https://github.com/RCGV1/Meshtastic-SAME-EAS-Alerter/releases/tag/v0.9.0-beta.2)** · [Pi setup](etc/pi/README.md) · [Receiver reference](docs/receiver.md) · [Speech](speech/README.md) · [Changelog](CHANGELOG.md)

**Getting started** · Leave the dashboard on **Receive only** while you set up. Use `--simulate` for recordings. Keep your usual official alerts enabled alongside this beta.

## On the receiving phone

<p>
  <img src="images/ios-alerts.png" width="42%" alt="Meshtastic on iOS in dark mode showing a tornado watch, a severe thunderstorm warning, a flash flood warning and a flood warning">
  &nbsp;
  <img src="images/ios-tests.png" width="42%" alt="Meshtastic on iOS in light mode showing two weekly tests, including a bulletin split across two messages">
</p>

**Left** · Four warnings and watches from archived broadcasts. **Right** · Two weekly tests, including a long bulletin that continues in a second packet.

Captured in the iPhone Simulator using a debug build of the [Meshtastic Apple client](https://github.com/meshtastic/Meshtastic-Apple). The alerter decoded the recordings and generated the protobuf packets. A simulated radio supplied the sender and reception metadata to the app’s normal receive handler. These examples show channel messages. No over-the-air transmission or phone notification was tested.

<details>
<summary>Original coastal flood warning example</summary>

![Coastal Flood Warning received over Meshtastic](images/Flood.jpg)

</details>

## Start on a Raspberry Pi

Use **64-bit Raspberry Pi OS**, an antenna and an RTL-SDR, compatible SoapySDR receiver or scanner audio input. The full bundle includes the receiver, WXWhisper and both English speech models. Allow space for the 2 GB download, extraction, installation and recordings.

1. Download [install-arm64.tar](https://github.com/RCGV1/Meshtastic-SAME-EAS-Alerter/releases/download/v0.9.0-beta.2/install-arm64.tar) and [SHA256SUMS](https://github.com/RCGV1/Meshtastic-SAME-EAS-Alerter/releases/download/v0.9.0-beta.2/SHA256SUMS) into an empty directory.
2. Check the download and start the dashboard. Stop if verification fails.

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS &&
     tar -xf install-arm64.tar &&
     cd SAME-Pi &&
     sudo ./setup start
   ```

3. Open the printed HTTPS address on a phone or computer on the same trusted network. Compare the certificate fingerprint with the terminal before entering the pairing code. Keep the code private.
4. Choose your input, station and six-digit [SAME area codes](data/us.csv). Leave **Mesh output** on **Receive only**. Press **Start receiver**, listen to the station and check reception during a scheduled test.
5. To send live alerts, configure meshtasticd separately. Confirm the channel, area filters and phone policy before enabling delivery. Keep the dashboard and daemon off the public internet.

Already using the managed Pi service? Download the [smaller update](https://github.com/RCGV1/Meshtastic-SAME-EAS-Alerter/releases/download/v0.9.0-beta.2/update-arm64.tar.gz) and follow the [update and rollback guide](etc/pi/README.md#update-and-rollback). The update reuses installed weights. Schedule upgrades between alerts because service restarts interrupt reception. For an older standalone installation, use the full bundle and review the settings before switching over.

## Choose an input

| Fresh installation | Command | Device selection |
| --- | --- | --- |
| RTL-SDR | `sudo ./setup start rtl` | USB index or unique serial. Choose a station or run the startup scan. |
| SoapySDR, experimental | `sudo ./setup start soapy` | Install [rx_fm](https://github.com/rxseger/rx_tools) and the appropriate driver first. Choose a fixed station. |
| Scanner audio | `sudo ./setup start alsa` | Choose the ALSA input, such as `plughw:1,0`. Tune the scanner manually. |

Under **Settings → Receiver**, add a second physical receiver to listen on two frequencies continuously. Both inputs decode independently. Matching alerts share a delivery queue with duplicate suppression. The audio monitor follows the primary and switches to the backup if the primary goes quiet or stops.

![Receiver settings showing RTL-SDR at 162.550 MHz and a second SoapySDR input at 162.425 MHz](images/receiver-settings.png)

A stalled input can reopen independently. Dashboard edits wait for active alert work to finish. Retuning affects only the changed input. After setup, the receiver uses the saved profile even if the web process fails.

## What reaches a phone?

Meshtastic `ALERT_APP` packets can trigger urgent phone notifications. A successful local write does not confirm delivery to each node.

| Policy | First packet of a supported, active alert |
| --- | --- |
| **Critical only** (default) | Urgent notification for [selected event codes](docs/receiver.md#phone-alerts), including tornado, severe thunderstorm and flash flood warnings |
| **All real alerts** | Also permits supported watches and other warnings on the urgent port |
| **Off** | Ordinary text only |

Tests are ignored unless a test channel is configured. Test packets, statements, follow-up fragments and transcripts always use ordinary text. Keep the receiver clock accurate. SAME headers contain no year or authentication, so recorded warnings may appear current.

The dashboard can show local captions, save alert WAVs and display packet activity. [WXWhisper](https://github.com/RCGV1/WXWhisper) speech recognition is optional. It can mishear locations, times and cancellations. Speech never decides whether to issue an alert. Routine forecasts and [Canadian Coast Guard marine monitoring](docs/receiver.md#canadian-coast-guard) stay local.

### Forward speech as text

In **Settings → Speech**, turn on **Forward alert transcripts as text** and choose **Transcript length**. Forwarding starts off. Enable **Send first stable sentence early** for one provisional text while speech is still on air. It requires two matching decodes and can still be wrong. **Full** numbers all parts and prefers sentence boundaries. **Concise** sends at most two unverified excerpts. The complete transcript stays available locally in either mode. See [transcript forwarding](docs/receiver.md#transcript-forwarding) for limits and command-line options.

## Try it without hardware

With stable Rust, Cargo and Python 3 installed, run from the repository root.

```sh
python3 sim/player.py --marine --noise 180 --fast --timings
```

Expect a simulated Required Weekly Test on channel 2. To replay your own mono 16-bit PCM WAV, run `python3 sim/player.py --wav bulletin.wav`. The player always selects simulation mode.

For direct USB serial, TCP, options for meshtasticd, geographic routes and packet formatting, see the [receiver reference](docs/receiver.md). The standalone CLI can open a radio automatically. Always pass `--simulate` when testing outside the player.

## Validation and support

The beta passed 96 automated tests and 436 additional routing cases. Two of ten archived broadcasts yielded no recognizable start header. Pi OS tests used an ARM64 guest with stand-in capture drivers. Physical SDRs, sustained Pi performance and end-to-end delivery over radio still need field validation.

Run `just check` for the core checks. Run `speech/setup --check` for the pinned speech worker. After `cargo build --release --locked`, run `python3 tests/alert_matrix.py` to verify phone policies with generated audio.

[Report an issue](https://github.com/RCGV1/Meshtastic-SAME-EAS-Alerter/issues) with the version, OS, input type and sanitized logs. Omit pairing codes, keys, private addresses and personal recordings.

[GPLv3](LICENSE) · Independent project. Meshtastic® is a registered trademark of Meshtastic LLC. NOAA and the National Weather Service do not endorse this software.
