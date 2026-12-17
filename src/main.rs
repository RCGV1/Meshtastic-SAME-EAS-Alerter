mod alert;
mod audio;
mod mesh;

use alert::Alert;
use anyhow::{Result, ensure};
use clap::Parser;
use std::{
    io::{self, IsTerminal},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn location(s: &str) -> Result<String, String> {
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        Ok(s.into())
    } else {
        Err("expected six digits".into())
    }
}

#[derive(Parser, Debug)]
#[command(version, about = "Decode signed little-endian mono PCM from stdin")]
struct Args {
    /// Decode outbound protobufs locally. Never open a radio or notify ntfy.
    #[arg(long, conflicts_with_all=["host","port","ntfy"])]
    simulate: bool,
    /// Meshtastic TCP host:port
    #[arg(long, conflicts_with = "port")]
    host: Option<String>,
    /// Serial device (default: single USB port)
    #[arg(long)]
    port: Option<String>,
    #[arg(long,short,default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=7))]
    alert_channel: u32,
    /// Ignore tests unless set
    #[arg(long,short,value_parser=clap::value_parser!(u32).range(0..=7))]
    test_channel: Option<u32>,
    #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u32).range(1..=7))]
    hops: u32,
    #[arg(long,short,default_value_t=48000,value_parser=clap::value_parser!(u32).range(8000..=96000))]
    rate: u32,
    #[arg(long,short,value_delimiter=',',value_parser=location)]
    locations: Vec<String>,
    /// Offline executable reading PCM stdin, printing plain text
    #[arg(long)]
    transcribe: Option<String>,
    /// Forward unverified alert speech on the selected channel (local only by default)
    #[arg(long, requires = "transcribe", conflicts_with = "coast_guard")]
    forward_transcripts: bool,
    /// Print non-alert audio transcripts locally in windows of this many seconds
    #[arg(long,requires="transcribe",value_parser=clap::value_parser!(u32).range(5..=180))]
    forecast_seconds: Option<u32>,
    /// Canadian Coast Guard continuous marine broadcast, local transcription only
    #[arg(long,requires="forecast_seconds",conflicts_with_all=["host","port","ntfy","locations","alert_channel","test_channel"])]
    coast_guard: bool,
    /// Read messages aloud via say or espeak-ng
    #[arg(long)]
    speak: bool,
    /// Also POST accepted alerts to this ntfy topic URL using curl
    #[arg(long)]
    ntfy: Option<String>,
}

fn deliver(args: &Args, rx: mpsc::Receiver<Alert>) -> Result<()> {
    let mut last: Option<Instant> = None;
    let mut failed = false;
    for alert in rx {
        eprintln!("{}", alert.body);
        for part in mesh::chunks(&alert.body) {
            if let Some(t) = last {
                thread::sleep(Duration::from_secs(20).saturating_sub(t.elapsed()))
            }
            if let Err(e) = mesh::send(args, alert.channel, part) {
                eprintln!("Radio write failed: {e:#}");
                failed = true;
                break;
            }
            if !args.simulate {
                last = Some(Instant::now())
            }
        }
        if let Some(url) = &args.ntfy {
            let result = Command::new("curl")
                .args([
                    "-q",
                    "--proto",
                    "=https,http",
                    "-fsS",
                    "--max-time",
                    "8",
                    "-H",
                    &format!("Title: {}", alert.title),
                    "--data-raw",
                    &alert.body,
                    "--",
                    url,
                ])
                .output();
            if !matches!(result,Ok(ref r) if r.status.success()) {
                eprintln!("ntfy delivery failed");
                failed = true
            }
        }
        if args.speak {
            speak(&alert.body)
        }
    }
    ensure!(!failed, "one or more deliveries failed");
    Ok(())
}

fn speak(text: &str) {
    let program = if cfg!(target_os = "macos") {
        "say"
    } else {
        "espeak-ng"
    };
    if !matches!(Command::new(program).arg(text).status(),Ok(s) if s.success()) {
        eprintln!("{program} failed")
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(!io::stdin().is_terminal(), "pipe raw PCM audio to stdin");
    thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(64);
        let delivery = scope.spawn(|| deliver(&args, rx));
        let (jobs, queue) = mpsc::sync_channel(3);
        let speech_tx = tx.clone();
        let speech = scope.spawn(|| audio::transcribe(&args, queue, speech_tx));
        let result = audio::listen(&args, io::stdin().lock(), &tx, jobs);
        speech.join().unwrap()?;
        drop(tx);
        delivery.join().unwrap()?;
        result
    })
}
