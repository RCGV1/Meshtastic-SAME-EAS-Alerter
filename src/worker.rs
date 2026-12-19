//! WX1 is a local stdin/stdout protocol. Only the speech thread waits on inference.
use crate::Args;
use anyhow::{Context, Result, ensure};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdout, Command, Stdio},
    time::Instant,
};

pub struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Worker {
    pub fn start(args: &Args) -> Result<Self> {
        let start = Instant::now();
        let mut child = Command::new(args.transcribe.as_ref().context("missing transcriber")?)
            .arg("--worker")
            .envs(args.profile.get("SAME_LIVE").map(|v| ("SAME_LIVE", v)))
            .envs(
                args.profile
                    .iter()
                    .filter(|(k, _)| crate::reload::MODEL_KEYS.contains(&k.as_str())),
            )
            .env("SAME_RATE", args.rate.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut worker = Self { child, output };
        ensure!(
            worker.deadline(60, Self::line)? == "WX1",
            "expected WX1 from persistent transcriber"
        );
        if args.timings {
            eprintln!(
                "speech_load_ms={:.1}",
                start.elapsed().as_secs_f64() * 1000.
            );
        }
        Ok(worker)
    }

    fn line(&mut self) -> Result<String> {
        let mut line = String::new();
        self.output.by_ref().take(1 << 20).read_line(&mut line)?;
        ensure!(
            line.ends_with('\n'),
            "worker closed pipe or exceeded response limit"
        );
        Ok(line.trim_end().to_owned())
    }

    pub fn recognize(&mut self, pcm: &[u8]) -> Result<String> {
        self.deadline((pcm.len() as u64 / 96000 * 3).max(20), |worker| {
            worker.exchange(pcm)
        })
    }
    fn deadline(
        &mut self,
        seconds: u64,
        op: impl FnOnce(&mut Self) -> Result<String>,
    ) -> Result<String> {
        // Cover blocked stdin writes as well as a missing WX1 response. The
        // child stays owned and unreaped here until the timer has joined.
        #[cfg(unix)]
        {
            let id = self.child.id();

            std::thread::scope(|scope| {
                let (done, wait) = std::sync::mpsc::channel::<()>();
                scope.spawn(move || {
                    if matches!(
                        wait.recv_timeout(std::time::Duration::from_secs(seconds)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        eprintln!("Speech worker stalled after {seconds}s, restarting");
                        let _ = Command::new("/bin/kill")
                            .arg("-KILL")
                            .arg(id.to_string())
                            .status();
                    }
                });
                let result = op(self);
                drop(done);
                result
            })
        }
        #[cfg(not(unix))]
        op(self)
    }

    fn exchange(&mut self, pcm: &[u8]) -> Result<String> {
        let input = self.child.stdin.as_mut().unwrap();
        input.write_all(&u32::try_from(pcm.len())?.to_le_bytes())?;
        input.write_all(pcm)?;
        input.flush()?;
        self.line()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
