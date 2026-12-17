mod alert;
mod audio;
mod config;
mod delivery;
mod fast;
mod mesh;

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
    let args = Args::parse();
    ensure!(!io::stdin().is_terminal(), "pipe raw PCM audio to stdin");
    thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(64);
        let delivery = scope.spawn(|| delivery::deliver(&args, rx));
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
