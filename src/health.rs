//! Monitor input independently of the radio and transcription workers.
use crate::Args;
use std::{
    sync::mpsc::{self, RecvTimeoutError, SyncSender},
    time::Duration,
};

#[derive(Default)]
pub struct Health {
    watchdog: Option<SyncSender<()>>,
    period: u64,
    count: u64,
    sum: f64,
    clipped: u64,
    pub bursts: u64,
    pub headers: u64,
}
impl Health {
    pub fn new(args: &Args) -> Self {
        let watchdog = args.watchdog_seconds.map(|seconds| {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::spawn(move || {
                loop {
                    match rx.recv_timeout(Duration::from_secs(seconds)) {
                        Ok(()) => (),
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            eprintln!(
                                "Audio stalled for {seconds}s, exiting for supervisor restart"
                            );
                            std::process::exit(75);
                        }
                    }
                }
            });
            tx
        });
        Self {
            watchdog,
            period: args.health_seconds.unwrap_or(0) * u64::from(args.rate),
            ..Default::default()
        }
    }
    pub fn observe(&mut self, data: &[u8]) {
        if let Some(tx) = &self.watchdog {
            let _ = tx.try_send(());
        }
        if self.period == 0 {
            return;
        }
        for sample in data.as_chunks::<2>().0 {
            let x = i16::from_le_bytes(*sample);
            self.sum += f64::from(x).powi(2);
            self.clipped += u64::from(x.unsigned_abs() >= 32767);
            self.count += 1;
        }
        if self.count >= self.period {
            let rms = (self.sum / self.count as f64).sqrt() / 32768.;
            eprintln!(
                "audio_dbfs={:.1} clipped_percent={:.3} bursts={} headers={}",
                20. * rms.max(1e-6).log10(),
                100. * self.clipped as f64 / self.count as f64,
                self.bursts,
                self.headers
            );
            self.sum = 0.;
            self.count = 0;
            self.clipped = 0;
            self.bursts = 0;
            self.headers = 0;
        }
    }
}
