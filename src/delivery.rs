use crate::{Args, alert::Alert, mesh, speak};
use anyhow::{Result, ensure};
use std::{
    process::Command,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

pub fn deliver(args: &Args, rx: Receiver<Alert>) -> Result<()> {
    thread::scope(|scope| {
        let (tx, notifications) = mpsc::sync_channel(64);
        let side = scope.spawn(|| notify(args, notifications));
        let mut radio = mesh::Radio::new(args);
        let mut failed = false;
        let mut last: Option<Instant> = None;
        loop {
            let alert = match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(alert) => alert,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    radio.maintain();
                    continue;
                }
            };
            eprintln!("{}", alert.body);
            if (args.ntfy.is_some() || args.speak) && tx.try_send(alert.clone()).is_err() {
                eprintln!("Notification queue full");
                failed = true;
            }
            for (index, part) in mesh::chunks(&alert.body, args.packet_bytes.into())
                .into_iter()
                .enumerate()
            {
                if let Some(t) = last {
                    thread::sleep(
                        Duration::from_millis(args.packet_gap_ms).saturating_sub(t.elapsed()),
                    )
                }
                if let Err(e) = radio.send(alert.channel, part) {
                    eprintln!("Radio write failed: {e:#}");
                    failed = true;
                    break;
                }
                if !args.simulate {
                    last = Some(Instant::now())
                }
                if args.timings {
                    eprintln!(
                        "packet={} queued_to_write_ms={:.3} bytes={}",
                        index + 1,
                        alert.queued.elapsed().as_secs_f64() * 1000.,
                        part.len()
                    );
                }
            }
        }
        drop(tx);
        side.join().unwrap()?;
        ensure!(!failed, "one or more deliveries failed");
        Ok(())
    })
}

fn notify(args: &Args, rx: Receiver<Alert>) -> Result<()> {
    let mut failed = false;
    for alert in rx {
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
