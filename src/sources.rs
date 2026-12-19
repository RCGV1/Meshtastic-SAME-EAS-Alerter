//! One capture process, decoder, watchdog and recording buffer per physical input.
//! Only the audio monitor selects a preferred source. Both decoders always run.
use crate::{
    Args,
    alert::Alert,
    audio::{self, Jobs},
    record::{Recorder, Recording},
    reload,
};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    process::{Child, Command, Stdio},
    sync::{
        Arc, OnceLock, RwLock, RwLockReadGuard,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
        mpsc::SyncSender,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub const INPUT_KEYS: [&str; 6] = [
    "SDR_BACKEND",
    "SDR_DEVICE",
    "FREQUENCY_HZ",
    "BACKUP_BACKEND",
    "BACKUP_DEVICE",
    "BACKUP_HZ",
];
type Values = BTreeMap<String, String>;
#[derive(Clone, Debug, PartialEq)]
struct Spec {
    backend: String,
    device: String,
    hz: String,
}
impl Spec {
    fn read(v: &Values, i: usize) -> Self {
        let k = &INPUT_KEYS[i * 3..];
        Self {
            backend: v[k[0]].clone(),
            device: v[k[1]].clone(),
            hz: v[k[2]].clone(),
        }
    }
    fn validate(&self) -> Result<()> {
        if self.backend == "off" {
            return Ok(());
        }
        let id = &self.device;
        ensure!(
            !id.is_empty()
                && id.len() <= 120
                && !id.starts_with('-')
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.:,=".contains(&b)),
            "Use a local device identifier"
        );
        ensure!(
            matches!(
                self.hz.as_str(),
                "162400000"
                    | "162425000"
                    | "162450000"
                    | "162475000"
                    | "162500000"
                    | "162525000"
                    | "162550000"
            ) || (self.hz == "auto" && self.backend == "rtl"),
            "Select a fixed weather station for this input"
        );
        match self.backend.as_str() {
            "rtl" => ensure!(
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
                "Use the RTL index or serial"
            ),
            "soapy" => {
                let mut parts = id.split(',');
                let driver = parts.next().unwrap().strip_prefix("driver=").unwrap_or("");
                ensure!(
                    !driver.is_empty()
                        && driver
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                        && driver != "remote",
                    "Use a local Soapy driver such as driver=hackrf"
                );
                ensure!(parts.clone().count() <= 1, "Use one serial per input");
                for extra in parts {
                    ensure!(
                        extra
                            .strip_prefix("serial=")
                            .is_some_and(|s| !s.is_empty() && !s.contains('=')),
                        "Only a local driver and serial are supported"
                    );
                }
            }
            "alsa" => ensure!(
                id == "default"
                    || id
                        .strip_prefix("hw:")
                        .or_else(|| id.strip_prefix("plughw:"))
                        .is_some_and(|address| {
                            let mut fields = address.split(',');
                            let card = fields.next().unwrap_or_default();
                            !card.is_empty()
                                && card
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                                && fields.clone().count() <= 2
                                && fields.all(|v| v.parse::<u32>().is_ok())
                        }),
                "Use default or plughw:CARD,DEVICE"
            ),
            _ => anyhow::bail!("Unknown input type"),
        }
        Ok(())
    }
    fn command(&self) -> Result<Command> {
        let mut cmd = match self.backend.as_str() {
            "alsa" => {
                let mut c = Command::new("arecord");
                c.args([
                    "-q",
                    "-D",
                    &self.device,
                    "-t",
                    "raw",
                    "-f",
                    "S16_LE",
                    "-c",
                    "1",
                    "-r",
                    "48000",
                ]);
                c
            }
            "rtl" if self.hz == "auto" => {
                let mut c = Command::new(std::env::var("SAME_CAPTURE_HELPER")?);
                c.arg("--rtl-auto").env("SDR_DEVICE", &self.device);
                c
            }
            _ => {
                let mut c = Command::new(if self.backend == "soapy" {
                    "rx_fm"
                } else {
                    "rtl_fm"
                });
                c.args([
                    "-d",
                    &self.device,
                    "-f",
                    &self.hz,
                    "-M",
                    "fm",
                    "-s",
                    "48000",
                ]);
                c
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .env_remove("SAME_WEB_INTERNAL")
            .env_remove("SAME_INITIAL_PROFILE");
        Ok(cmd)
    }
}
pub fn validate(v: &Values) -> Result<()> {
    let a = Spec::read(v, 0);
    let b = Spec::read(v, 1);
    a.validate()?;
    b.validate()?;
    ensure!(a.backend != "off", "Choose a primary input");
    ensure!(
        a.backend != b.backend || a.device != b.device,
        "Choose two distinct capture devices"
    );
    Ok(())
}

static EPOCH: OnceLock<Instant> = OnceLock::new();
fn now() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}
static GATE: RwLock<()> = RwLock::new(());
static DRAIN: AtomicBool = AtomicBool::new(false);
static MONITOR: AtomicUsize = AtomicUsize::new(0);
static SLOTS: OnceLock<[Arc<Slot>; 2]> = OnceLock::new();
#[derive(Default)]
pub struct Slot {
    pub index: usize,
    seen: AtomicU64,
    sound: AtomicU64,
    busy: AtomicBool,
    stop: AtomicBool,
    starts: AtomicU64,
    enabled: AtomicBool,
    label: RwLock<String>,
}
impl Slot {
    pub fn block(&self) -> RwLockReadGuard<'static, ()> {
        GATE.read().unwrap()
    }
    pub fn draining(&self) -> bool {
        DRAIN.load(Relaxed)
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Relaxed)
    }
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Relaxed)
    }
    pub fn observe(&self, data: &[u8]) -> bool {
        self.seen.store(now(), Relaxed);
        if data
            .as_chunks::<2>()
            .0
            .iter()
            .any(|b| i16::from_le_bytes(*b).unsigned_abs() > 32)
        {
            self.sound.store(now(), Relaxed);
        }
        MONITOR.load(Relaxed) == self.index
    }
    fn recent(&self) -> bool {
        let t = self.seen.load(Relaxed);
        t > 0 && now().saturating_sub(t) < 2000
    }
    fn audible(&self) -> bool {
        let t = self.sound.load(Relaxed);
        self.recent() && t > 0 && now().saturating_sub(t) < 5000
    }
}
pub fn status() -> Option<serde_json::Value> {
    let slots = SLOTS.get()?;
    let inputs=slots.iter().filter(|s|s.enabled.load(Relaxed)).map(|s|{
        let status=if !s.recent(){"No audio"}else if !s.audible(){"Quiet"}else{"Receiving"};
        serde_json::json!({"index":s.index,"status":status,"label":s.label.read().unwrap().as_str(),
            "monitor":MONITOR.load(Relaxed)==s.index,"starts":s.starts.load(Relaxed)})
    }).collect();
    Some(serde_json::Value::Array(inputs))
}
impl Spec {
    fn label(&self) -> String {
        let station = self.hz.parse::<u32>().map_or_else(
            |_| "Auto".to_owned(),
            |n| format!("{:.3} MHz", n as f64 / 1e6),
        );
        format!(
            "{} · {station}",
            match self.backend.as_str() {
                "rtl" => "RTL-SDR",
                "soapy" => "SoapySDR",
                "alsa" => "Scanner",
                _ => "Off",
            }
        )
    }
}

struct Source {
    spec: Spec,
    slot: Arc<Slot>,
    child: Option<Child>,
    retiring: Option<Child>,
    reader: Option<JoinHandle<()>>,
    since: Instant,
    retry: Instant,
    delay: u64,
}
impl Source {
    fn new(spec: Spec, slot: Arc<Slot>) -> Self {
        *slot.label.write().unwrap() = spec.label();
        slot.enabled.store(spec.backend != "off", Relaxed);
        Self {
            spec,
            slot,
            child: None,
            retiring: None,
            reader: None,
            since: Instant::now(),
            retry: Instant::now(),
            delay: 1,
        }
    }
    fn stop(&mut self) {
        self.slot.stop.store(true, Relaxed);
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            // Never wait on a driver under the shared settings lock.
            self.retiring = Some(child);
        }
        self.slot.seen.store(0, Relaxed);
        self.slot.sound.store(0, Relaxed);
    }
    fn change(&mut self, spec: Spec) {
        if self.spec != spec {
            *self.slot.label.write().unwrap() = spec.label();
            if self.spec.backend == "alsa"
                && spec.backend == "alsa"
                && self.spec.device == spec.device
            {
                self.spec = spec;
                return;
            }
            self.stop();
            self.slot.enabled.store(spec.backend != "off", Relaxed);
            self.spec = spec;
            self.retry = Instant::now();
            self.delay = 1;
        }
    }
    fn tick(
        &mut self,
        args: &Args,
        tx: &SyncSender<Alert>,
        jobs: &Jobs,
        files: &SyncSender<Recording>,
    ) {
        if let Some(child) = &mut self.retiring {
            match child.try_wait() {
                Ok(Some(_)) => self.retiring = None,
                _ => return,
            }
        }
        let slot = &self.slot;
        if let Some(reader) = &self.reader {
            if !reader.is_finished() {
                let last = slot.seen.load(Relaxed);
                let silence = if last == 0 {
                    self.since.elapsed()
                } else {
                    Duration::from_millis(now().saturating_sub(last))
                };
                if self.child.is_some()
                    && silence >= Duration::from_secs(args.watchdog_seconds.unwrap_or(30))
                {
                    eprintln!(
                        "Input {} stalled, reopening only this device",
                        slot.index + 1
                    );
                    self.stop();
                }
                return;
            }
            let _ = self.reader.take().unwrap().join();
            self.slot.set_busy(false);
            if self.since.elapsed() > Duration::from_secs(30) {
                self.delay = 1
            }
            if self.child.is_some() {
                self.stop();
                self.retry = Instant::now() + Duration::from_secs(self.delay);
                self.delay = (self.delay * 2).min(30);
            }
        }
        if self.spec.backend == "off" || Instant::now() < self.retry {
            return;
        }
        let mut child = match self.spec.command().and_then(|mut c| Ok(c.spawn()?)) {
            Ok(c) => c,
            Err(e) => {
                eprintln!(
                    "Input {} ({}) failed: {e}. Retry in {} s",
                    self.slot.index + 1,
                    self.spec.backend,
                    self.delay
                );
                self.retry = Instant::now() + Duration::from_secs(self.delay);
                self.delay = (self.delay * 2).min(30);
                return;
            }
        };
        let stdout = child.stdout.take().unwrap();
        let slot = self.slot.clone();
        slot.stop.store(false, Relaxed);
        slot.starts.fetch_add(1, Relaxed);
        self.since = Instant::now();
        self.child = Some(child);
        let tx = tx.clone();
        let jobs = jobs.clone();
        let args = args.clone();
        let rec = (args.record_dir.is_some() || !args.profile.is_empty())
            .then(|| Recorder::new(files.clone(), args.rate));
        eprintln!(
            "Input {} opening {} {} Hz",
            slot.index + 1,
            self.spec.backend,
            self.spec.hz
        );
        self.reader = Some(thread::spawn(move || {
            if let Err(e) = audio::listen(&args, stdout, &tx, jobs, rec, Some(&slot)) {
                eprintln!("Input {} stopped: {e:#}", slot.index + 1);
            }
        }));
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.stop();
    }
}
pub fn run(
    args: &Args,
    tx: SyncSender<Alert>,
    jobs: Jobs,
    files: SyncSender<Recording>,
) -> Result<()> {
    ensure!(args.rate == 48000, "Capture devices require 48 kHz");
    let mut v = args.profile.clone();
    if v.is_empty() {
        for (k, d) in INPUT_KEYS
            .iter()
            .zip(["rtl", "0", "auto", "off", "1", "162400000"])
        {
            v.insert(k.to_string(), std::env::var(k).unwrap_or_else(|_| d.into()));
        }
    }
    validate(&v)?;
    let slots = SLOTS.get_or_init(|| {
        std::array::from_fn(|index| {
            Arc::new(Slot {
                index,
                ..Default::default()
            })
        })
    });
    let mut inputs: [Source; 2] =
        std::array::from_fn(|i| Source::new(Spec::read(&v, i), slots[i].clone()));
    let mut pending = None;
    let mut current = reload::current();
    loop {
        if let Some(next) = reload::pending() {
            pending = (v != next.profile).then_some(next);
            DRAIN.store(pending.is_some(), Relaxed);
        }
        if pending.is_some()
            && let Ok(_lock) = GATE.try_write()
            && reload::idle()
            && !slots.iter().any(|s| s.busy.load(Relaxed))
        {
            let next = pending.take().unwrap();
            v = next.profile.clone();
            for (i, source) in inputs.iter_mut().enumerate() {
                source.change(Spec::read(&v, i));
            }
            reload::apply(next.clone());
            current = Some(next);
            DRAIN.store(false, Relaxed);
        }
        for source in &mut inputs {
            source.tick(current.as_deref().unwrap_or(args), &tx, &jobs, &files);
        }
        let backup = (!slots[0].recent() && slots[1].recent())
            || (!slots[0].audible() && slots[1].audible());
        MONITOR.store(usize::from(backup), Relaxed);
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_ambiguous_devices_and_auto_scan_on_other_backends() {
        for (backend, id, hz) in [
            ("soapy", "driver=hackrf,serial=a,serial=b", "162400000"),
            ("soapy", "driver=hackrf", "auto"),
            ("alsa", "hw:", "162400000"),
            ("alsa", "plughw:0,", "162400000"),
            ("rtl", "-d", "162400000"),
        ] {
            let spec = Spec {
                backend: backend.into(),
                device: id.into(),
                hz: hz.into(),
            };
            assert!(spec.validate().is_err(), "{spec:?}");
        }
    }

    #[test]
    fn reject_same_device_on_two_frequencies() {
        let mut values = Values::new();
        for (key, value) in
            INPUT_KEYS
                .iter()
                .zip(["rtl", "10001", "162400000", "rtl", "10001", "162550000"])
        {
            values.insert(key.to_string(), value.into());
        }
        assert!(validate(&values).is_err());
        values.insert("BACKUP_DEVICE".into(), "10002".into());
        validate(&values).unwrap();
    }
}
