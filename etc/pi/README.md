# SAME Alerter for 64-bit Raspberry Pi OS

Use one or two receivers. Mesh delivery requires a configured radio and meshtasticd. The included Linux ARM64 binaries and both trained WXWhisper models work offline. No compiler or Python environment is needed for reception or speech. Allow about 2 GB for the installed files plus space for the download, extraction and recordings. First installation may need network access for device tools. Configure meshtasticd separately and check your radio channel.

## Start with the dashboard

Run `sudo ./setup start` from the extracted full bundle. Open the printed address, check the certificate fingerprint and enter the code. Select the station and press **Start receiver**. Mesh delivery is initially off. Repeating the start command on a web installation reopens access without replacing the code or restarting a running receiver. For an existing installation with older software run `sudo ./setup update` first during a quiet period. See [Web dashboard](#web-dashboard) for details.

## One or two receivers on Raspberry Pi OS

On a fresh installation, pick a primary input. Run the corresponding command in the extracted ARM64 bundle. Open the printed HTTPS address and pair. Leave **Mesh output** on **Receive only** while checking both stations.

| Primary | Start command | Device example | Tuning |
|---|---|---|---|
| RTL-SDR | `sudo ./setup start rtl` | `0` or a unique USB serial | Fixed station or startup scan |
| SoapySDR | `sudo ./setup start soapy` | `driver=hackrf,serial=YOUR_SERIAL` | Fixed station |
| Scanner audio | `sudo ./setup start alsa` | `plughw:1,0` | Tune the scanner manually. MHz is a label |

Plain `sudo ./setup start` defaults to RTL-SDR. On an existing install it starts the saved configuration. Change inputs under **Settings → Receiver**. Run `sudo ./setup devices` to check installed programs. It skips device probes while the service is running. Use stable device identifiers where possible. USB indexes may change after a reboot.

Setup installs the primary RTL or ALSA tools if missing. For a second type install its tools separately with `sudo apt install rtl-sdr` or `sudo apt install alsa-utils`. For SoapySDR, install [rx_fm from rx_tools](https://github.com/rxseger/rx_tools), `soapysdr-tools` and your device module, for example `soapysdr-module-hackrf`. Put rx_fm in /usr/local/bin or /usr/bin. Check the driver and serial with [SoapySDRUtil --find](https://manpages.debian.org/trixie/soapysdr-tools/SoapySDRUtil.1.en.html) before starting. This backend is experimental. Verify USB permissions for the same-alerter service account and confirm that your driver produces usable narrowband FM audio at 48 kHz.

For example, set primary RTL device 0 to 162.550 MHz and second RTL device 1 to 162.425 MHz. Or choose SoapySDR or a scanner for either input. Each requires its own physical receiver. Do not select one device through two aliases. Both decode continuously. There is no time sharing or single-tuner dual-channel mode. The monitor follows the primary and switches to the second when the primary stops or goes quiet. Both still feed the same delivery queue. Matching alerts across inputs are suppressed per destination for five minutes, with separate handling of transcript packets. Active-alert history can suppress repeats longer.

Check **Receiving**, **Quiet** or **No audio** separately for each input. These indicate sample flow and amplitude. Listen to verify the correct station and check a scheduled SAME test on each before depending on the installation. Disconnect each device in turn with delivery disabled and verify the other continues. Missing samples trigger a per-input watchdog (30 seconds by default). Failed starts retry with backoff up to 30 seconds. Continuous noise can mask a lost station. Both inputs share power, the host and mesh radio. Keep an independent official alert source available.

For a CLI-only installation, set these values in /etc/default/same-alerter, replacing existing entries. Web installations use the saved dashboard profile.

```ini
DELIVERY=0
SDR_BACKEND=rtl
SDR_DEVICE=0
FREQUENCY_HZ=162550000
BACKUP_BACKEND=rtl
BACKUP_DEVICE=1
BACKUP_HZ=162425000
```

## Manual installation without the dashboard

From the extracted directory, substitute your station frequency in Hz and channel index. The example uses 162.550 MHz and channel 0. Installation leaves the service stopped.

```sh
sudo ./setup install 162550000 0
sudoedit /etc/default/same-alerter
```

The following command starts live radio delivery and enables it on boot.

```sh
sudo systemctl enable --now same-alerter
journalctl -fu same-alerter
```

For manual CLI configuration only, use `sudo systemctl restart same-alerter` after editing the service environment. Verify the service account can access the SDR. The service uses plugdev. Tests are suppressed and transcripts stay in the local journal.

## Options

| Setting | Effect |
|---|---|
| SAME_MODEL=small | Choose small, medium or off. Start with Small. |
| SAME_PRECISION=q8 | Compress the large matrices to eight bits in RAM. Use full to increase precision and memory use. Model files stay unchanged. |
| PREVIEW_SECONDS=auto | Start a local preview after the attention tone using 5 seconds for Small or 8 for Medium. Choose 3–25 seconds or 0 to disable. The full capture is decoded separately. |
| LIVE_SECONDS=0 | For repeated partials instead of a final pass set PREVIEW_SECONDS=0 and LIVE_SECONDS=25. |
| ALERT_APP=critical | Choose critical, all or off as described below. |
| VOICE_SECONDS=180 | Limit alert capture after header confirmation. Missing end markers can include unrelated audio. |
| RECORD_ALERTS=1 | Save accepted broadcasts as private WAVs under /var/lib/same-alerter/recordings. Off by default. |
| KEEP_RECORDINGS=50 | Number of matching recordings to keep. Oldest recordings are deleted after a successful save. |
| RAYON_NUM_THREADS=4 | Worker count for Candle on CPU. |
| DAEMON_ADDRESS=127.0.0.1:4403 | TCP endpoint of the local daemon. |

Recording also works when SAME_MODEL=off. At 48 kHz each minute uses 5.76 MB. The recorder includes up to 12 seconds of earlier audio for header bursts and up to four seconds after a decoded end marker. A long header may exceed the pre-roll. A capture limit or EOF can cut off the end. Filenames use Unix time in nanoseconds at header confirmation and the event code. Keep the system clock set. Recording uses a bounded queue so a stalled disk can drop clips. Check the journal.

Text may mishear places, times, hazards or cancellations. Mesh delivery uses the decoded header. The service keeps a single WXWhisper model in RAM between clips. Repeated short chunks trade context for latency. If the journal shows queue drops or transcription time approaches chunk duration, choose Small or turn speech off.

## Transcript forwarding

Under **Settings → Speech**, enable a speech model and **Forward alert transcripts as text**. Choose **Full** for numbered, sentence-aware text or **Concise** for at most two complete unverified excerpts. The full transcript remains local. The SAME header is independent. Forwarded speech uses ordinary text only.

CLI service settings are `FORWARD_TRANSCRIPTS=1` and `TRANSCRIPT_MODE=full` or `TRANSCRIPT_MODE=concise`. Enable **Send first stable sentence early** or set `EARLY_TRANSCRIPT=1` to allow one provisional text during the alert. This adds inference work and can send incorrect details. Leave `LIVE_SECONDS=0`. Forwarding defaults to off. Concise mode can omit important context or send no follow-up if no relevant sentence fits. A 200-byte payload budget leaves the most room. Check the results in receive-only mode first.

## Phone alerts

The first mesh packet of an eligible SAME header uses Meshtastic ALERT_APP (port 11), which may trigger an urgent phone notification. All other packets use TEXT_MESSAGE_APP. A channel-specific policy overrides the default.

- `critical` is the default. It covers TOR, SVR, FFW, TSW, EWW, EAN, EVI, CDW, EQW, HMW, NUW, RHW and SPW.
- `all` adds other supported active warnings, emergencies and watches, including TOA, SVA, FFA, HUW, WSW and CAE.
- `off` uses ordinary text exclusively.

Tests, administrative messages, statements, unknown codes, expired or future headers, speech and continuation packets cannot trigger the phone alert port. Tests are ignored unless a test channel is configured. Forecasts stay local. Set the UTC clock correctly. A SAME header has no year or authentication, so use --simulate for every replay. A recording of a valid warning can look current.

## Update and rollback

From the next trusted bundle, run `sudo ./setup update`. Settings and WAVs stay in place. Older configurations keep their LIVE_SECONDS setting. To switch to previews set PREVIEW_SECONDS=auto and LIVE_SECONDS=0. Set ALERT_APP=off and clear CHANNEL_POLICY to use only ordinary text. The WXWhisper beta update includes both status adapters and reuses the installed base weights after checksum verification. SAME_STATUS=0 disables the additional speech check. Use the full bundle when models change. The installer checks file hashes, reuses identical weights, retains the previous release and restarts only an already active service. Run `sudo ./setup rollback` to switch back. A restart interrupts a capture in progress. Unit customizations belong in systemd drop-ins. The bundled checksums detect corruption and do not authenticate a download.

## Benchmark without a radio

After installation, pass your own 48 kHz mono signed 16-bit little-endian raw recordings. Python 3 standard library is sufficient for this optional Linux measurement.

```sh
/opt/same-alerter/current/pi_bench.py /path/to/clips/*.pcm >results.jsonl
```

Add `--size small` for one model or `--precision full` for a full-precision comparison if RAM permits. The real-time factor is elapsed time divided by audio length. Values below 1 mean faster than playback. Peak RSS is measured per process in KiB. This measures whole clips. To test incremental output use a paced full SAME recording and the receiver with --simulate --transcribe /opt/same-alerter/current/wxwhisper --persistent --preview-seconds 5 and set SAME_MODELS=/opt/same-alerter/current/models and SAME_PRECISION=q8.

For a warm run with one model loaded, use the following from a directory with mono 48 kHz s16le recordings. A window of 0 requests the complete recording. Timings include input transfer and decoding after the model loads.

```sh
export SAME_MODELS=/opt/same-alerter/current/models
/opt/same-alerter/current/live_bench.py small q8 *.pcm --binary /opt/same-alerter/current/wxwhisper --windows 5 6 10 15 0
```

## Geographic routing and delivery

For example, send Santa Clara to channel 2 and Santa Cruz to channel 3. Let only channel 2 use urgent phone notifications for critical events.

```sh
ROUTES=006085=2,006087=3
CHANNEL_POLICY=2=critical,3=off
MESSAGE_TEMPLATE="{code} {area} until {until}"
```

The equivalent CLI options are `--route`, `--channel-policy` and `--template`. Omit the template to keep the standard format. It must contain {area} and either {event} or {code}. Optional placeholders are {issuer}, {station} and {until} (UTC purge time or unknown). Turn COMPACT off when using a template. PACKET_BYTES sets the UTF-8 payload budget from 40 to 200.

- LOCATIONS filters before routing. Routes support state, county and subdivision overlap. An alert goes once to each matching channel, with its full list of affected areas. An unmatched alert goes to ALERT_CHANNEL. Nationwide alerts use that channel and all configured destinations. Tests bypass geographic routes and require an explicit CLI test channel.
- Each destination inherits ALERT_APP unless overridden. The first packet can trigger a phone alert on each eligible channel. Subscribing to several channels can produce several notifications. Local speech and ntfy are dispatched once.
- Current critical headers get the next available packet slot, even when phone notifications are off. A write or connection attempt already in progress cannot be interrupted. Packet spacing still applies. Expired queued items are dropped. Historical input is usable for offline replay.
- Set TRACK_DELIVERY=1 or `--track-delivery` for TCP. The journal correlates packet IDs with local writes, radio queue reports, routing acknowledgments, rejection and timeout. A broadcast ACK can mean a rebroadcast was heard. There is no separate proof of RF transmission or receipt by any particular phone. Uncertain writes are never automatically retried.
- When local telemetry reports channel utilization at or above BUSY_PERCENT (40 by default), or the radio reports a full queue, tests and forwarded transcripts wait up to DEFER_SECONDS (15 by default). Set 0 to disable deferral. Real headers bypass this delay. Utilization expires after 90 seconds and full-queue reports after five seconds.
- Use one STATE_FILE per receiver. The service stores active first-packet writes across restarts. The key includes channel, originator, event, issuance, duration and sorted areas, ignoring the relaying station. Distinct warnings with identical fields can merge. Explicit tracked queue rejection clears the entry. An interrupted multipart message may be incomplete. The CLI uses memory unless given `--state-file`. Simulation uses a separate .sim file.

List unexpired writes by channel with seconds remaining. This reads stored header validity only. It cannot detect a spoken cancellation.

```sh
sudo /opt/same-alerter/current/Meshtastic-SAME-EAS-Alerter --active --state-file /var/lib/same-alerter/active
```

## Receiver health

For guided installation run `sudo ./setup wizard` on a fresh Pi. Select a frequency, channel, optional area list and speech model. A fixed station is preferred when you know its coverage. FREQUENCY_HZ=auto runs a single [rtl_power sweep](https://manpages.debian.org/bookworm/rtl-sdr/rtl_power.1.en.html) on startup. It ranks all seven channels by mean in-band power relative to adjacent bins and requires more than 3 dB contrast. It does not verify station identity, coverage or intelligibility. No station is selected on a failed scan. Set a fixed frequency if interference or weak reception makes the selection unreliable.

The managed service reopens only the stalled input after WATCHDOG_SECONDS (30 seconds by default). For a direct stdin pipeline, `--watchdog-seconds` exits on missing PCM so a supervisor can restart the pipeline. Silent PCM still counts as input. HEALTH_SECONDS or `--health-seconds` logs audio RMS in dBFS, clipping percentage, detected bursts and decoded headers per audio interval. The service defaults to 60 seconds. Use `journalctl -fu same-alerter` to check these figures. They measure demodulated audio, not antenna signal strength.

## Web dashboard

On 64-bit Pi OS, unpack the full bundle. On a managed installation, unpack the update and run `sudo ./setup update` first. In the extracted SAME-Pi directory, run this command.

```sh
sudo ./setup start
```

On a new installation this selects the first private IPv4 address, falling back to localhost when offline. It enables startup at boot. Repeat the command to start an installed service and show the existing web address and pairing code without restarting it. A previously configured CLI installation stays in CLI mode. Use `sudo ./setup web 192.168.1.42` with your Pi’s address to switch modes or change the listener. That administrative command restarts the service and rotates the certificate and code.

Open the printed HTTPS URL on your phone on the same network. The certificate is self-signed. Compare its SHA-256 fingerprint with the terminal before entering the pairing code. Keep the code private. Each browser pairs separately for up to 12 hours. Reserve the address on your router. Rerun the web command to change address, renew the one-year certificate or rotate the code. Do not forward this port to the internet.

On first setup, choose the station, areas, speech and recording preferences. Leave mesh output disabled to check reception. Enabling delivery requires confirmation. The default phone alert policy is critical only. The external audio demo locks the input and disables radio delivery.

Press Play for live audio. Edit speech opens the speech settings directly. A running draft updates every two seconds by default and can change as more audio arrives. Routine speech uses six-second windows. Increase the window for more context or disable drafts to reduce CPU use. Drafts stay out of history and mesh delivery. Speech never determines an alert.

Use Settings to jump to a category or search by label or variable name. Edits survive tab changes within the page. Select Save. The receiver keeps listening while waiting for any current alert, speech, queued packet writes and recording to finish. The latest saved settings replace any pending edit. Ordinary changes apply in place. Model and precision changes reload the speech worker. Changing a device or retuning reopens only that input when idle. Changing a scanner label leaves audio running. Wait for “Saved and active” before relying on a new channel or delivery policy. This scheduling applies to dashboard saves. Manual service restarts and software upgrades still interrupt work. Settings persist in /var/lib/same-alerter/settings.json across updates. The listener, credentials in /etc/same-alerter-web, executable paths and storage paths stay under local administration. The service environment supplies initial defaults. Check service output with `sudo journalctl -u same-alerter -f`.

### Operation without a browser

After initial setup, the receiver starts from the saved profile independently of the HTTPS process. A failed listener or missing certificate only disables web access. The supervisor retries the listener. Pair again after a web process restart. If the monitor falls behind, its bounded queue can discard display updates. Check the service log for receiver activity. A fresh installation waits for its first saved profile. An invalid file on a cold start requires local repair. Keep a backup of settings.json.

Audio streams to the browser only during playback. The live view normally requests waveform peaks and new events. A hidden tab pauses polling when playback is off. The page has no external script, font or CDN dependencies.

For a separate read-only monitor, use `--dashboard 8787` on the CLI and open http://127.0.0.1:8787 on that computer. This mode has no setup controls.
