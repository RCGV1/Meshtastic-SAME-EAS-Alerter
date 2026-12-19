//! Bounded alert capture. Disk I/O runs independently of speech and packet delivery.
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    sync::mpsc::{Receiver, SyncSender},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Recording {
    _work: crate::reload::Work,
    start: u128,
    code: String,
    pcm: Vec<u8>,
}

pub struct Recorder {
    queue: SyncSender<Recording>,
    history: VecDeque<u8>,
    pre: usize,
    post: usize,
    remaining: usize,
    current: Option<Recording>,
    dropped: bool,
}

impl Recorder {
    pub fn new(queue: SyncSender<Recording>, rate: u32) -> Self {
        Self {
            queue,
            history: VecDeque::new(),
            pre: rate as usize * 2 * 12,
            post: rate as usize * 2 * 4,
            remaining: 0,
            current: None,
            dropped: false,
        }
    }
    pub fn begin(&mut self, code: &str) {
        self.finish();
        self.current = Some(Recording {
            _work: crate::reload::Work::new(),
            start: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            code: code
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(3)
                .collect(),
            pcm: self.history.iter().copied().collect(),
        });
    }
    pub fn end(&mut self) {
        if self.current.is_some() {
            self.remaining = self.post;
        }
    }
    pub fn push(&mut self, data: &[u8]) {
        self.history.extend(data);
        self.history
            .drain(..self.history.len().saturating_sub(self.pre));
        if let Some(rec) = &mut self.current {
            if self.remaining == 0 {
                rec.pcm.extend_from_slice(data);
            } else {
                let n = self.remaining.min(data.len());
                rec.pcm.extend_from_slice(&data[..n]);
                self.remaining -= n;
                if self.remaining == 0 {
                    self.finish();
                }
            }
        }
    }
    pub fn finish(&mut self) {
        self.remaining = 0;
        if let Some(r) = self.current.take()
            && self.queue.try_send(r).is_err()
        {
            eprintln!("Recording queue unavailable, dropped WAV");
            self.dropped = true;
        }
    }
    pub fn close(mut self) -> Result<()> {
        self.finish();
        ensure!(!self.dropped, "alert recordings dropped");
        Ok(())
    }
}

fn save(dir: &Path, r: Recording, rate: u32, keep: Option<usize>) -> Result<()> {
    fs::create_dir_all(dir)?;
    let name = format!("same-{:020}-{}.wav", r.start, r.code);
    let path = dir.join(&name);
    let tmp = path.with_extension("wav.part");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let write = || -> Result<()> {
        let len = u32::try_from(r.pcm.len())?;
        file.write_all(b"RIFF")?;
        file.write_all(&(36 + len).to_le_bytes())?;
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
        file.write_all(&rate.to_le_bytes())?;
        file.write_all(&(rate * 2).to_le_bytes())?;
        file.write_all(b"\x02\0\x10\0data")?;
        file.write_all(&len.to_le_bytes())?;
        file.write_all(&r.pcm)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(tmp);
        return Err(e);
    }
    eprintln!("Recorded {}", path.display());
    if let Some(limit) = keep {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let n = entry.file_name();
            let s = n.to_string_lossy();
            if let Some((ts, code)) = s
                .strip_prefix("same-")
                .and_then(|v| v.strip_suffix(".wav"))
                .and_then(|v| v.split_once('-'))
                && ts.len() == 20
                && ts.bytes().all(|v| v.is_ascii_digit())
                && code.len() == 3
                && code.bytes().all(|v| v.is_ascii_alphanumeric())
                && entry.file_type()?.is_file()
            {
                files.push(entry.path());
            }
        }
        files.sort();
        for f in files.iter().take(files.len().saturating_sub(limit)) {
            fs::remove_file(f)?;
        }
    }
    Ok(())
}

pub fn writer(args: &crate::Args, queue: Receiver<Recording>) -> Result<()> {
    let mut failed = false;
    for r in queue {
        let active = crate::reload::current();
        let args = active.as_deref().unwrap_or(args);
        let Some(dir) = args.record_dir.as_deref() else {
            continue;
        };
        if let Err(e) = save(dir, r, args.rate, args.keep_recordings.map(|v| v as usize))
            .with_context(|| dir.display().to_string())
        {
            failed = true;
            eprintln!("Recording failed: {e:#}");
        }
    }
    ensure!(!failed, "recording failed");
    Ok(())
}
