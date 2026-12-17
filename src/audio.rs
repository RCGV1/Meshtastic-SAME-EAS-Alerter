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

pub struct Clip {
    alert: Option<Alert>,
    samples: Vec<u8>,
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

pub fn transcribe(args: &Args, queue: Receiver<Clip>, tx: SyncSender<Alert>) -> Result<()> {
    let mut failed = false;
    for clip in queue {
        let start = std::time::Instant::now();
        let text = match recognize(args, &clip.samples) {
            Ok(t) if t.is_empty() => continue,
            Ok(t) => t,
            Err(e) => {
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
        if let Some(mut a) = clip.alert {
            a.body = format!("{} [unverified transcript] {text}", a.title);
            if args.forward_transcripts {
                a.queued = std::time::Instant::now();
                tx.send(a)?;
            } else {
                println!("{}", a.body);
                if args.speak {
                    speak(&a.body);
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
    jobs: SyncSender<Clip>,
) -> Result<()> {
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
        tx.try_send(alert.clone())
            .context("alert delivery queue unavailable")
    };
    let mut detected = false;
    let mut active = false;
    let mut accepted = None;
    let mut samples = Vec::new();
    let mut elapsed = 0usize;
    let mut started = 0;
    let mut last_burst = None;
    let voice_limit = args.rate as usize * 2 * args.voice_seconds as usize;
    let mut dropped = false;
    let mut submit = |alert: Option<Alert>, samples: &mut Vec<u8>| {
        if !samples.is_empty()
            && jobs
                .try_send(Clip {
                    alert,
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
        let total = n + carry;
        let data = &buffer[..total & !1];
        if !args.coast_guard {
            let pcm = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b) as f32);
            for event in rx.iter_events(pcm) {
                let sample = event.input_sample_counter();
                if event.burst().is_some() {
                    last_burst = Some(sample);
                }
                if args.fast
                    && let Some(h) = fast.early(&event, args.rate)
                    && let Some(a) = locations.route(args, &h)
                {
                    detected = true;
                    enqueue(&a, sample, "matching-pair")?;
                }
                let Some(message) = event.into_message_ok() else {
                    continue;
                };
                match message {
                    Message::StartOfMessage(h) => {
                        samples.clear();
                        detected = true;
                        active = true;
                        started = sample;
                        elapsed = 0;
                        accepted = locations.route(args, &h);
                        if let Some(a) = &accepted
                            && !fast.sent_recently(h.message(), sample, args.rate)
                        {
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
                        fast = Default::default();
                        if accepted.is_some() {
                            submit(accepted.take(), &mut samples)
                        }
                        active = false;
                        samples.clear();
                        elapsed = 0;
                    }
                }
            }
        }
        elapsed += data.len();
        if active {
            if args.transcribe.is_some() && accepted.is_some() {
                samples.extend(data)
            }
            if elapsed >= voice_limit {
                if !samples.is_empty() {
                    samples.truncate(voice_limit);
                    eprintln!(
                        "Reached alert capture limit of {} seconds",
                        args.voice_seconds
                    );
                }
                if accepted.is_some() {
                    submit(accepted.take(), &mut samples)
                }
                active = false;
                elapsed = 0;
            }
        } else if let Some(seconds) = args.forecast_seconds {
            samples.extend(data);
            if samples.len() >= args.rate as usize * 2 * seconds as usize {
                submit(None, &mut samples)
            }
        }
        carry = total % 2;
        if carry != 0 {
            buffer[0] = buffer[total - 1]
        }
    }
    ensure!(carry == 0, "truncated PCM sample");
    if active || samples.len() >= args.rate as usize * 2 {
        submit(accepted, &mut samples)
    }
    if args.simulate && !args.coast_guard && !detected {
        eprintln!("No SAME header detected");
    }
    ensure!(!dropped, "audio clips were dropped");
    Ok(())
}
