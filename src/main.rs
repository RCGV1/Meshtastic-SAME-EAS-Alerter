mod alert;
mod audio;
mod config;
mod dashboard;
mod delivery;
mod fast;
mod feedback;
mod health;
mod history;
mod mesh;
mod preview;
mod record;
mod reload;
mod sources;
mod transcript;
#[cfg(unix)]
mod web;
mod worker;

use anyhow::{Result, ensure};
use clap::Parser;
use config::Args;
use std::{
    io::{self, IsTerminal},
    process::Command,
    sync::mpsc,
    thread,
};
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
    #[cfg(unix)]
    if std::env::args_os().nth(1).is_some_and(|x| x == "web") {
        return web::run();
    }
    let args = reload::initialize(Args::parse())?;
    ensure!(
        !args.track_delivery || args.tcp().is_some(),
        "--track-delivery requires --host or --meshtasticd"
    );
    for (i, (channel, _)) in args.channel_policy.iter().enumerate() {
        ensure!(
            !args.channel_policy[..i].iter().any(|(c, _)| c == channel),
            "multiple policies for channel {channel}"
        );
    }
    if args.active {
        history::History::load(&args).display();
        return Ok(());
    }
    ensure!(!io::stdin().is_terminal(), "pipe raw PCM audio to stdin");
    if let Err(e) = dashboard::start(&args) {
        eprintln!("Dashboard unavailable, continuing reception: {e}");
    }
    thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(64);
        let delivery = scope.spawn(|| delivery::deliver(&args, rx));
        let (jobs, queue) = mpsc::sync_channel(3);
        let speech_tx = tx.clone();
        let speech = scope.spawn(|| audio::transcribe(&args, queue, speech_tx, false));
        let (captions, caption_rx) = mpsc::sync_channel(3);
        let caption_tx = tx.clone();
        let separate = std::env::var("SAME_ROUTINE_ADAPTER").is_ok_and(|s| !s.is_empty());
        let caption_args = args.clone();
        let routine = scope.spawn(move || {
            if separate {
                audio::transcribe(&caption_args, caption_rx, caption_tx, true)
            } else {
                Ok(())
            }
        });
        let speech_jobs = audio::Jobs {
            alerts: jobs,
            routine: separate.then_some(captions),
        };
        let (files, queue) = mpsc::sync_channel(3);
        let disk = scope.spawn(|| record::writer(&args, queue));
        let result = if std::env::var_os("SAME_INGEST").is_some() {
            sources::run(&args, tx.clone(), speech_jobs, files)
        } else {
            let recorder = (args.record_dir.is_some() || !args.profile.is_empty())
                .then(|| record::Recorder::new(files, args.rate));
            audio::listen(&args, io::stdin().lock(), &tx, speech_jobs, recorder, None)
        };
        routine.join().unwrap()?;
        let saved = disk.join().unwrap();
        speech.join().unwrap()?;
        drop(tx);
        delivery.join().unwrap()?;
        saved?;
        result
    })
}
