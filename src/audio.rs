use crate::{
    Args,
    alert::{Alert, Locations},
    speak,
};
use anyhow::{Context, Result, ensure};
use sameold::{Message, SameReceiverBuilder};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, SyncSender},
    thread,
};

// The single speech worker can skip speculative work under load.
static DRAFT_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
use std::sync::atomic::Ordering;
// One state per accepted broadcast. Only the speech thread accesses previous.
// The receiver never waits for recognition, even on simultaneous inputs.
#[derive(Default)]
struct Early {
    previous: std::sync::Mutex<Option<String>>,
    sent: std::sync::OnceLock<String>,
    finished: std::sync::atomic::AtomicBool,
}
type Progress = std::sync::Arc<Early>;

pub struct Clip {
    progress: Option<Progress>,
    _work: crate::reload::Work,
    alert: Option<Alert>,
    samples: Vec<u8>,
    preview: bool,
}

fn recognize(args: &Args, samples: &[u8]) -> Result<String> {
    let mut child = Command::new(args.transcribe.as_ref().unwrap())
        .env("SAME_RATE", args.rate.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let out = thread::scope(|s| -> Result<_> {
        let writer = s.spawn(move || input.write_all(samples));
        let out = child.wait_with_output()?;
        writer.join().unwrap()?;
        Ok(out)
    })?;
    ensure!(out.status.success(), "speech adapter exited {}", out.status);
    Ok(String::from_utf8(out.stdout)?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" "))
}

fn persistent(
    args: &Args,
    worker: &mut Option<crate::worker::Worker>,
    pcm: &[u8],
) -> Result<String> {
    for attempt in 0..=1 {
        if worker.is_none() {
            *worker = Some(crate::worker::Worker::start(args)?);
        }
        match worker.as_mut().unwrap().recognize(pcm) {
            Ok(line) => return Ok(line),
            Err(e) => {
                *worker = None;
                if attempt == 1 {
                    return Err(e);
                }
                eprintln!("Speech worker failed, restarting: {e:#}");
            }
        }
    }
    unreachable!()
}

#[derive(Clone)]
pub struct Jobs {
    pub alerts: SyncSender<Clip>,
    pub routine: Option<SyncSender<Clip>>,
}
impl Jobs {
    fn try_send(&self, clip: Clip) -> Result<(), ()> {
        let tx = if clip.alert.is_none() {
            self.routine.as_ref().unwrap_or(&self.alerts)
        } else {
            &self.alerts
        };
        tx.try_send(clip).map_err(|_| ())
    }
}
fn speech_config(base: &Args, routine: bool) -> Args {
    let mut a = base.clone();
    if routine && a.persistent {
        a.transcribe = std::env::var("SAME_ROUTINE_ADAPTER").ok();
        a.profile.insert("SAME_STATUS".into(), "0".into());
        a.profile.insert("SAME_LIVE".into(), "1".into());
    }
    a
}
pub fn transcribe(
    args: &Args,
    queue: Receiver<Clip>,
    tx: SyncSender<Alert>,
    routine: bool,
) -> Result<()> {
    let mut failed = false;
    let mut worker = None;
    let mut config = speech_config(args, routine);
    if routine {
        DRAFT_BUSY.store(true, Ordering::Release);
    }
    if config.persistent {
        match crate::worker::Worker::start(&config) {
            Ok(w) => {
                crate::dashboard::speech("Ready");
                worker = Some(w)
            }
            Err(e) => {
                crate::dashboard::speech("Preload failed");
                eprintln!("Speech preload failed, retrying on first clip: {e:#}");
            }
        }
    }
    if routine {
        DRAFT_BUSY.store(false, Ordering::Release);
    }
    let mut profile = args.profile.clone();
    loop {
        let request = queue.recv_timeout(std::time::Duration::from_millis(500));
        let active = crate::reload::current();
        let args = active.as_deref().unwrap_or(args);
        if crate::reload::MODEL_KEYS
            .iter()
            .any(|k| profile.get(*k) != args.profile.get(*k))
        {
            profile = args.profile.clone();
            worker = None;
            config = speech_config(args, routine);
            if args.persistent {
                crate::dashboard::speech("Loading");
                match crate::worker::Worker::start(&config) {
                    Ok(w) => {
                        worker = Some(w);
                        crate::dashboard::speech("Ready");
                    }
                    Err(e) => {
                        crate::dashboard::speech("Preload failed");
                        eprintln!("Speech reload failed: {e}");
                    }
                }
            } else {
                crate::dashboard::speech("Off");
            }
        }
        let clip = match request {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let probe = clip.progress.as_ref().filter(|_| clip.preview);
        if probe.is_some_and(|state| state.finished.load(Ordering::Acquire) || worker.is_none()) {
            continue;
        }
        let start = std::time::Instant::now();
        crate::dashboard::speech("Decoding");
        let result = if probe.is_some() {
            // Speculative work is never retried. The final can restart the worker.
            worker.as_mut().unwrap().recognize(&clip.samples)
        } else if args.persistent {
            persistent(&config, &mut worker, &clip.samples)
        } else {
            recognize(args, &clip.samples)
        };
        crate::dashboard::speech(if result.is_ok() { "Ready" } else { "Failed" });
        if let Some(state) = probe {
            let mut a = clip.alert.unwrap();
            let prefix = format!("{} [provisional] ", a.code);
            let mut previous = state.previous.lock().unwrap();
            let line = match result {
                Ok(text) => text,
                Err(e) => {
                    eprintln!("Skipping early decode: {e:#}");
                    worker = None;
                    *previous = None;
                    continue;
                }
            };
            let candidate =
                crate::transcript::candidate(&line, args.packet_bytes as usize - prefix.len());
            if let Some(sentence) = candidate
                && previous
                    .as_ref()
                    .is_some_and(|prev| prev.eq_ignore_ascii_case(sentence))
                && !state.finished.load(Ordering::Acquire)
                && args.forward_transcripts
                && args.early_transcript
            {
                a.set_transcript(vec![format!("{prefix}{sentence}")]);
                a.provisional = true;
                a.queued = std::time::Instant::now();
                if tx.try_send(a).is_ok() {
                    let _ = state.sent.set(sentence.to_owned());
                }
            }
            *previous = candidate.map(str::to_owned);
            continue;
        }
        if args.timings && routine {
            eprintln!(
                "routine={} samples={} latency_ms={:.1}",
                if clip.preview { "draft" } else { "final" },
                clip.samples.len() / 2,
                start.elapsed().as_secs_f64() * 1000.
            );
        }
        if clip.preview && clip.alert.is_none() {
            DRAFT_BUSY.store(false, Ordering::Release);
            match result {
                Ok(line) => crate::dashboard::draft(&line),
                Err(e) => eprintln!("Skipped draft: {e:#}"),
            }
            continue;
        }
        crate::dashboard::draft("");
        let text = match result {
            Ok(t) if t.is_empty() => continue,
            Ok(t) => t,
            Err(e) => {
                crate::dashboard::speech("Failed");
                failed = true;
                eprintln!("Transcription failed: {e:#}");
                continue;
            }
        };
        if args.timings {
            eprintln!(
                "voice_seconds={:.3} transcription_ms={:.1}",
                clip.samples.len() as f64 / (2.0 * args.rate as f64),
                start.elapsed().as_secs_f64() * 1000.
            );
        }
        if clip.preview {
            // A truncated first decode can contain an invented continuation.
            // Keep it local and show only the first sentence.
            if let Some(line) = crate::preview::sentence(&text) {
                crate::dashboard::event(
                    "preview",
                    || serde_json::json!({"text":line,"key":clip.alert.as_ref().map(|a|&a.key)}),
                );
                println!("Preview · {line}");
            }
            continue;
        }
        crate::dashboard::event(
            "transcript",
            || serde_json::json!({"text":text,"key":clip.alert.as_ref().map(|a|&a.key)}),
        );
        if let Some(mut a) = clip.alert {
            if args.forward_transcripts {
                let parts = if args.transcript_mode == crate::transcript::Mode::Concise
                    && let Some(early) = clip.progress.as_ref().and_then(|s| s.sent.get())
                {
                    crate::transcript::remaining(&a.code, &text, args.packet_bytes.into(), early)
                } else {
                    crate::transcript::packets(
                        &a.code,
                        &text,
                        args.transcript_mode,
                        args.packet_bytes.into(),
                    )
                };
                if parts.is_empty() {
                    eprintln!(
                        "No complete excerpt fits the transcript policy, keeping speech local"
                    );
                    continue;
                }
                a.set_transcript(parts);
                a.queued = std::time::Instant::now();
                tx.send(a)?;
            } else {
                let local = format!("{} [unverified transcript] {text}", a.title);
                println!("{local}");
                if args.speak {
                    speak(&local);
                }
            }
        } else {
            let source = if args.coast_guard {
                "CCG marine"
            } else {
                "Weather radio"
            };
            let line = format!("[{source}, unverified] {text}");
            println!("{line}");
            if args.speak {
                speak(&line)
            }
        }
    }
    ensure!(!failed, "speech adapter failed");
    Ok(())
}

pub fn listen(
    args: &Args,
    mut input: impl Read,
    tx: &SyncSender<Alert>,
    jobs: Jobs,
    mut recorder: Option<crate::record::Recorder>,
    slot: Option<&crate::sources::Slot>,
) -> Result<()> {
    let make_health = |args: &Args| {
        let mut a = args.clone();
        if slot.is_some() {
            a.watchdog_seconds = None;
        }
        crate::health::Health::new(&a)
    };
    let mut health = make_health(args);
    let locations = Locations::load()?;
    let mut rx = SameReceiverBuilder::new(args.rate)
        .with_agc_gain_limits(1.0 / i16::MAX as f32, 1.0 / 200.)
        .with_agc_bandwidth(0.05)
        .with_squelch_power(0.10, 0.05)
        .with_preamble_max_errors(2)
        .build();
    let mut buffer = [0; 4096];
    let mut carry = 0;
    let mut fast = crate::fast::Matcher::default();
    let enqueue = |alert: &Alert, sample: u64, source: &str| -> Result<()> {
        if args.timings {
            eprintln!(
                "header={source} input_ms={:.2}",
                sample as f64 * 1000. / args.rate as f64
            )
        }
        let mut routed = alert.clone();
        routed.input = slot.map(|s| s.index);
        tx.try_send(routed)
            .context("alert delivery queue unavailable")
    };
    let mut detected = false;
    let mut active = false;
    let mut onset = None;
    let mut progress: Option<Progress> = None;
    let mut probe_seconds = 6;
    let mut preview_done = false;
    let mut accepted = None;
    let mut samples = Vec::new();
    let mut elapsed = 0usize;
    let mut started = 0;
    let mut last_burst = None;
    let mut live_args = crate::reload::current();
    let mut pending = None;
    let mut carrier = false;
    let mut on_air = false;
    let default_draft = std::env::var("DRAFT_SECONDS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let mut dropped = false;
    let mut submit = |alert: Option<Alert>, samples: &mut Vec<u8>, progress: Option<Progress>| {
        if let Some(state) = &progress {
            state.finished.store(true, Ordering::Release);
        }
        if !samples.is_empty()
            && jobs
                .try_send(Clip {
                    _work: crate::reload::Work::new(),
                    alert,
                    progress,
                    preview: false,
                    samples: std::mem::take(samples),
                })
                .is_err()
        {
            dropped = true;
            eprintln!("Speech queue full, dropped audio");
        }
    };
    loop {
        let n = input.read(&mut buffer[carry..])?;
        if n == 0 {
            break;
        }
        let _block = slot.map(|s| s.block());
        if let Some(s) = slot {
            if s.stopping() {
                break;
            }
            let updated = crate::reload::current();
            if let (Some(old), Some(new)) = (&live_args, &updated)
                && old.health_seconds != new.health_seconds
            {
                health = make_health(new);
            }
            live_args = updated;
        }
        let args = live_args.as_deref().unwrap_or(args);
        let voice_limit = args.rate as usize * 2 * args.voice_seconds as usize;
        let step = args
            .profile
            .get("DRAFT_SECONDS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(default_draft);
        let draft_step = if args.dashboard.is_some() && args.persistent && (2..=4).contains(&step) {
            step * args.rate as usize * 2
        } else {
            0
        };
        let total = n + carry;
        let data = &buffer[..total & !1];
        let monitor = slot.is_none_or(|s| s.observe(data));
        if monitor {
            crate::dashboard::audio(data);
        }
        health.observe(data);
        // Pipe reads may end anywhere. Use the decoder's sample clock for both
        // ends of each speech clip, independently of the size of this read.
        let mut speech_start = 0;
        if !args.coast_guard {
            let first = rx.input_sample_counter();
            let pcm = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b) as f32);
            for event in rx.iter_events(pcm) {
                let sample = event.input_sample_counter();
                if let sameold::SameEventType::Link(state) = event.what() {
                    carrier = matches!(
                        state,
                        sameold::LinkState::Searching | sameold::LinkState::Reading
                    );
                }
                if let Some(raw) = event.burst() {
                    crate::dashboard::event(
                        "burst",
                        || serde_json::json!({"sample":sample,"text":String::from_utf8_lossy(raw).trim_end_matches(char::is_control)}),
                    );
                    health.bursts += 1;
                    last_burst = Some(sample);
                }
                if args.fast
                    && let Some(h) = fast.early(&event, args.rate)
                    && let Some(a) = locations.route(args, &h)
                {
                    detected = true;
                    crate::dashboard::header(
                        &a,
                        h.message(),
                        sample,
                        "matching pair",
                        slot.map(|s| s.index),
                    );
                    enqueue(&a, sample, "matching-pair")?;
                }
                let Some(message) = event.into_message_ok() else {
                    continue;
                };
                let boundary = ((sample.saturating_sub(first) as usize) * 2).min(data.len());
                match message {
                    Message::StartOfMessage(h) => {
                        on_air = true;
                        health.headers += 1;
                        if active && accepted.is_some() && args.transcribe.is_some() {
                            samples.extend_from_slice(&data[speech_start..boundary]);
                            submit(accepted.take(), &mut samples, progress.take());
                        }
                        samples.clear();
                        detected = true;
                        active = true;
                        speech_start = boundary;
                        started = sample;
                        elapsed = 0;
                        accepted = locations.route(args, &h);
                        if let Some(a) = accepted.as_mut() {
                            a.input = slot.map(|s| s.index);
                        }
                        progress =
                            (args.early_transcript && accepted.is_some()).then(Progress::default);
                        probe_seconds = 6;
                        preview_done = args.preview_seconds.is_none();
                        onset = (!preview_done || progress.is_some())
                            .then(crate::preview::Onset::default);
                        if let Some(rec) = &mut recorder {
                            rec.finish();
                            if args.record_dir.is_some() && accepted.is_some() {
                                rec.begin(h.event_str());
                            }
                        }
                        if let Some(a) = &accepted
                            && !fast.sent_recently(h.message(), sample, args.rate)
                        {
                            crate::dashboard::header(
                                a,
                                h.message(),
                                sample,
                                "transport",
                                slot.map(|s| s.index),
                            );
                            enqueue(a, sample, "transport")?
                        }
                    }
                    Message::EndOfMessage => {
                        // sameold 0.6 emits a synthetic EOM on idle just after 135 s.
                        // Only bypass that timeout for explicitly extended captures.
                        let age = sample.saturating_sub(started);
                        let timeout = u64::from(args.rate) * 135;
                        if active
                            && args.voice_seconds > 135
                            && age > timeout
                            && age <= timeout + u64::from(args.rate) / 10
                            && last_burst
                                .is_none_or(|b| sample.saturating_sub(b) > u64::from(args.rate))
                        {
                            continue;
                        }
                        on_air = false;
                        if active {
                            crate::dashboard::event("end", || serde_json::json!(sample));
                        }
                        fast = Default::default();
                        if active && let Some(rec) = &mut recorder {
                            rec.end();
                        }
                        // Always release the alert's reload ticket, even with speech off.
                        if let Some(alert) = accepted.take()
                            && args.transcribe.is_some()
                        {
                            samples.extend_from_slice(&data[speech_start..boundary]);
                            submit(Some(alert), &mut samples, progress.take())
                        }
                        active = false;
                        samples.clear();
                        elapsed = 0;
                    }
                }
            }
        }
        if let Some(rec) = &mut recorder {
            rec.push(data);
        }
        if active {
            let speech = &data[speech_start..];
            elapsed += speech.len();
            if args.transcribe.is_some() && accepted.is_some() {
                samples.extend_from_slice(speech);
                let offset = onset
                    .as_mut()
                    .and_then(|gate| gate.update(&samples, args.rate as usize));
                if let (Some(offset), Some(state)) = (offset, &progress)
                    && probe_seconds <= 30
                    && state.sent.get().is_none()
                    && let Some(window) =
                        samples.get(offset..offset + probe_seconds * args.rate as usize * 2)
                {
                    probe_seconds += 2;
                    // Only this listener holds a reference when no probe is in flight.
                    if Progress::strong_count(state) == 1 {
                        let _ = jobs.try_send(Clip {
                            _work: crate::reload::Work::new(),
                            alert: accepted.clone(),
                            progress: Some(state.clone()),
                            samples: window.to_vec(),
                            preview: true,
                        });
                    }
                }
                if !preview_done
                    && let (Some(offset), Some(seconds)) = (offset, args.preview_seconds)
                    && let Some(window) =
                        samples.get(offset..offset + seconds as usize * args.rate as usize * 2)
                {
                    if args.timings {
                        eprintln!(
                            "preview_offset_ms={:.0}",
                            offset as f64 * 500. / args.rate as f64
                        );
                    }
                    if jobs
                        .try_send(Clip {
                            _work: crate::reload::Work::new(),
                            alert: accepted.clone(),
                            progress: None,
                            samples: window.to_vec(),
                            preview: true,
                        })
                        .is_err()
                    {
                        eprintln!("Speech queue busy, skipped preview");
                    }
                    preview_done = true;
                }
                if let Some(window) = args.live_seconds
                    && elapsed < voice_limit
                    && samples.len() >= window as usize * args.rate as usize * 2
                {
                    let split = pause(&samples, args.rate as usize);
                    let tail = samples.split_off(split);
                    submit(accepted.clone(), &mut samples, None);
                    samples = tail;
                }
            }
            if elapsed >= voice_limit {
                if let Some(rec) = &mut recorder {
                    rec.finish();
                }
                if !samples.is_empty() {
                    samples.truncate(samples.len().saturating_sub(elapsed - voice_limit));
                    eprintln!(
                        "Reached alert capture limit of {} seconds",
                        args.voice_seconds
                    );
                }
                if accepted.is_some() {
                    submit(accepted.take(), &mut samples, progress.take())
                }
                active = false;
                elapsed = 0;
            }
        } else if !monitor {
            samples.clear();
        } else if let Some(seconds) = args.forecast_seconds
            && !((pending.is_some() || slot.is_some_and(|s| s.draining())) && samples.is_empty())
        {
            let before = samples.len();
            samples.extend(data);
            let end = args.rate as usize * 2 * seconds as usize;
            if samples.len() >= end {
                let tail = if pending.is_none() && !slot.is_some_and(|s| s.draining()) {
                    samples.split_off(end)
                } else {
                    Vec::new()
                };
                submit(None, &mut samples, None);
                samples = tail;
            } else if draft_step > 0
                && before / draft_step != samples.len() / draft_step
                && end - samples.len() > args.rate as usize
                // A draft is disposable. Leave queue space for a final or
                // alert while inference, recording or delivery is outstanding.
                && crate::reload::idle()
                && !DRAFT_BUSY.swap(true, Ordering::AcqRel)
            {
                // Bound extra work even for multi-minute final windows. Never route drafts.
                let frame = samples.len() / draft_step * draft_step;
                let offset = frame.saturating_sub(args.rate as usize * 16);
                if jobs
                    .try_send(Clip {
                        _work: crate::reload::Work::new(),
                        alert: None,
                        progress: None,
                        preview: true,
                        samples: samples[offset..frame].to_vec(),
                    })
                    .is_err()
                {
                    DRAFT_BUSY.store(false, Ordering::Release);
                }
            }
        }
        // Apply at the end of a block, after processing any new SAME bursts.
        // Finish an open routine window before changing its decoder or retuning.
        // Extended captures ignore the decoder's synthetic 135 s end marker.
        // A lost real EOM must not keep a pending edit blocked forever.
        // Active work tickets still protect recording, inference and delivery.
        if on_air
            && !active
            && rx.input_sample_counter().saturating_sub(started)
                >= u64::from(args.voice_seconds.max(135)) * u64::from(args.rate)
        {
            on_air = false;
            eprintln!("Missing end marker, released settings hold after capture timeout");
        }
        if let Some(s) = slot {
            let assembling = last_burst.is_some_and(|n| {
                rx.input_sample_counter().saturating_sub(n) < u64::from(args.rate) * 3
            });
            s.set_busy(carrier || assembling || on_air || active || !samples.is_empty());
        }
        if slot.is_none()
            && let Some(v) = crate::reload::pending()
        {
            pending = (v.profile != args.profile).then_some(v);
        }
        if let Some(next) = pending.as_ref() {
            let retune = next.profile["FREQUENCY_HZ"] != args.profile["FREQUENCY_HZ"];
            let speech_change = crate::reload::MODEL_KEYS
                .iter()
                .any(|k| next.profile[*k] != args.profile[*k])
                || next.forecast_seconds != args.forecast_seconds;
            let assembling = last_burst.is_some_and(|n| {
                rx.input_sample_counter().saturating_sub(n) < u64::from(args.rate) * 3
            });
            if !carrier
                && !assembling
                && !on_air
                && !active
                && crate::reload::idle()
                && (!(retune || speech_change) || samples.is_empty())
            {
                if retune {
                    eprintln!("Station change ready after draining alert and speech");
                    break;
                }
                if next.health_seconds != args.health_seconds
                    || next.watchdog_seconds != args.watchdog_seconds
                {
                    health = crate::health::Health::new(next);
                }
                crate::reload::apply(next.clone());
                live_args = pending.take();
            }
        }
        carry = total % 2;
        if carry != 0 {
            buffer[0] = buffer[total - 1]
        }
    }
    if let Some(rec) = recorder {
        rec.close()?;
    }
    ensure!(carry == 0, "truncated PCM sample");
    if active || samples.len() >= args.rate as usize * 2 {
        submit(accepted, &mut samples, progress.take())
    }
    if args.simulate && !args.coast_guard && !detected {
        eprintln!("No SAME header detected");
    }
    ensure!(!dropped, "audio clips were dropped");
    Ok(())
}

// Center of the quietest 100 ms in the last two seconds, on a sample boundary.
fn pause(samples: &[u8], rate: usize) -> usize {
    let width = (rate / 10) * 2;
    let start = samples.len().saturating_sub(20 * width);
    let index = samples[start..]
        .chunks_exact(width)
        .enumerate()
        .min_by_key(|(_, b)| {
            b.as_chunks::<2>()
                .0
                .iter()
                .map(|v| i64::from(i16::from_le_bytes(*v)).pow(2))
                .sum::<i64>()
        })
        .map_or(0, |(i, _)| i);
    start + index * width + (width / 4) * 2
}
