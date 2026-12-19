//! Optional read-only loopback monitor. Never wait on a client in a receiver thread.
use crate::Args;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
// Producers never acquire a dashboard lock or wait for consumers.
type Update = Box<dyn FnOnce(&mut State) + Send>;
static UPDATES: OnceLock<std::sync::mpsc::SyncSender<Update>> = OnceLock::new();
struct State {
    epoch: Option<Instant>,
    rate: u32,
    count: u64,
    generation: u64,
    sequence: u64,
    peaks: VecDeque<u8>,
    peak: u16,
    partial: usize,
    pcm: VecDeque<u8>,
    events: VecDeque<Value>,
    link: String,
    speech: String,
    draft: Option<Value>,
}
impl State {
    fn elapsed(&self) -> f64 {
        self.epoch.map_or(0., |t| t.elapsed().as_secs_f64())
    }
}
fn update(f: impl FnOnce(&mut State) + Send + 'static) {
    if let Some(tx) = UPDATES.get() {
        let _ = tx.try_send(Box::new(f));
    }
}
pub fn event(kind: &str, data: impl FnOnce() -> Value) {
    if STATE.get().is_none() {
        return;
    }
    let payload = data();
    let kind = kind.to_owned();
    update(move |s| {
        s.sequence += 1;
        if s.events.len() >= 160 {
            s.events.pop_front();
        }
        s.events
            .push_back(json!({"t":s.elapsed(),"kind":kind,"data":payload}));
    });
}
pub fn link(text: &str) {
    let value = text.to_owned();
    update(move |s| s.link = value);
}
pub fn speech(text: &str) {
    let value = text.to_owned();
    update(move |s| s.speech = value);
}
pub fn draft(text: &str) {
    let text = text.to_owned();
    update(move |s| {
        s.draft = (!text.is_empty()).then(|| json!({"t":s.elapsed(),"text":text}));
    })
}
pub fn audio(data: &[u8]) {
    if UPDATES.get().is_none() {
        return;
    }
    let data = data.to_owned();
    update(move |s| {
        for bytes in data.as_chunks::<2>().0 {
            s.peak = s
                .peak
                .max(i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs());
            s.partial += 1;
            if s.partial >= s.rate as usize / 50 {
                if s.peaks.len() >= 800 {
                    s.peaks.pop_front();
                }
                s.peaks.push_back((s.peak / 128).min(255) as u8);
                s.peak = 0;
                s.partial = 0;
            }
        }
        s.epoch.get_or_insert_with(Instant::now);
        s.count += data.len() as u64;
        s.pcm.extend(data);
        let n = s.pcm.len().saturating_sub(s.rate as usize * 2);
        s.pcm.drain(..n);
    });
}

struct Server {
    config: Value,
    port: u16,
    dir: Option<PathBuf>,
}
fn config(args: &Args) -> Value {
    json!({"rate":args.rate,"model":if args.transcribe.is_some(){args.profile.get("SAME_MODEL").cloned().or_else(||std::env::var("SAME_MODEL").ok()).unwrap_or_else(||"small".into())}else{"off".into()},
        "channel":args.alert_channel,"test":args.test_channel,"hops":args.hops,"gap":args.packet_gap_ms,"budget":args.packet_bytes,
        "policy":format!("{:?}",args.alert_app),"routes":args.route,"locations":args.locations,
        "overrides":args.channel_policy.iter().map(|(n,v)|format!("{n} = {v:?}")).collect::<Vec<_>>(),
        "recording":args.record_dir.is_some(),"fast":args.fast,"track":args.track_delivery,"watchdog":args.watchdog_seconds,
        "frequency":std::env::var("FREQUENCY_HZ").ok(),"forecast":args.forecast_seconds,"preview":args.preview_seconds})
}
pub fn start(args: &Args) -> io::Result<()> {
    let Some(port) = args.dashboard else {
        return Ok(());
    };
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let port = listener.local_addr()?.port();
    let cfg = config(args);
    let server = std::sync::Arc::new(Server {
        config: cfg,
        port,
        dir: args.record_dir.clone().or_else(|| {
            if !args.profile.is_empty() {
                std::env::var_os("SAME_DATA_DIR").map(|p| PathBuf::from(p).join("recordings"))
            } else {
                None
            }
        }),
    });
    let _ = STATE.set(Mutex::new(State {
        epoch: None,
        rate: args.rate,
        count: 0,
        generation: getrandom::u64().unwrap_or_else(|_| std::process::id() as u64),
        sequence: 0,
        peaks: VecDeque::with_capacity(800),
        peak: 0,
        partial: 0,
        pcm: VecDeque::with_capacity(args.rate as usize * 2 + 4096),
        events: VecDeque::new(),
        link: if args.simulate {
            "Simulation"
        } else if args.coast_guard {
            "Local"
        } else if args.tcp().is_some() {
            "Connecting"
        } else {
            "Serial"
        }
        .into(),
        draft: None,
        speech: if args.transcribe.is_none() {
            "Off"
        } else {
            "Idle"
        }
        .into(),
    }));
    let (tx, rx) = std::sync::mpsc::sync_channel::<Update>(64);
    std::thread::Builder::new().spawn(move || {
        for f in rx {
            if let Ok(mut st) = STATE.get().unwrap().lock() {
                f(&mut st)
            }
        }
    })?;
    let _ = UPDATES.set(tx);
    eprintln!("Dashboard http://127.0.0.1:{port}/");
    // Fixed worker count also bounds the number of slow recording downloads.
    for _ in 0..3 {
        let listener = listener.try_clone()?;
        let server = server.clone();
        std::thread::Builder::new().spawn(move || {
            for s in listener.incoming().flatten() {
                let _ = server.request(s);
            }
        })?;
    }
    if let Some(file) = std::env::var_os("SAME_PORT_FILE") {
        fs::write(file, port.to_string())?;
    }
    Ok(())
}
fn recording(s: &str) -> bool {
    s.len() == 33
        && s.starts_with("same-")
        && s.ends_with(".wav")
        && s.as_bytes()[5..25].iter().all(u8::is_ascii_digit)
        && s.as_bytes()[25] == b'-'
        && s.as_bytes()[26..29].iter().all(u8::is_ascii_alphanumeric)
}
fn recordings(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|n| recording(n))
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    names.truncate(100);
    names
}
pub fn html(out: &mut impl Write, authorized: bool, gzip: bool) -> io::Result<()> {
    let (hash, body): (&str, &[u8]) = match (authorized, gzip) {
        (true, true) => (
            include_str!(concat!(env!("OUT_DIR"), "/dashboard.hash")),
            include_bytes!(concat!(env!("OUT_DIR"), "/dashboard.gz")),
        ),
        (true, false) => (
            include_str!(concat!(env!("OUT_DIR"), "/dashboard.hash")),
            include_bytes!("dashboard.html"),
        ),
        (false, true) => (
            include_str!(concat!(env!("OUT_DIR"), "/pair.hash")),
            include_bytes!(concat!(env!("OUT_DIR"), "/pair.gz")),
        ),
        (false, false) => (
            include_str!(concat!(env!("OUT_DIR"), "/pair.hash")),
            include_bytes!("pair.html"),
        ),
    };
    let encoding = if gzip {
        "Content-Encoding: gzip\r\n"
    } else {
        ""
    };
    write!(
        out,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n{encoding}Vary: Accept-Encoding, Cookie\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; connect-src 'self'; script-src 'sha256-{hash}'; style-src 'unsafe-inline'; media-src 'self' blob:; frame-ancestors 'none'; form-action 'self'; base-uri 'none'\r\n\r\n",
        body.len()
    )?;
    out.write_all(body)?;
    out.flush()
}
pub fn accepts_gzip(value: &str) -> bool {
    value
        .split(',')
        .any(|item| item.trim().eq_ignore_ascii_case("gzip"))
}
fn send(s: &mut TcpStream, status: &str, typ: &str, b: &[u8]) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {typ}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; media-src 'self' blob:; frame-ancestors 'none'\r\n\r\n",
        b.len()
    )?;
    s.write_all(b)
}
impl Server {
    fn snapshot(&self, s: &mut TcpStream, cursor: Option<&str>) -> io::Result<()> {
        let st = STATE
            .get()
            .unwrap()
            .lock()
            .map_err(|_| io::Error::other("monitor stopped"))?;
        let active = crate::reload::current();
        let mut generation = st.generation;
        #[cfg(unix)]
        let profile = active.as_ref().map(|a| crate::web::id(&a.profile));
        #[cfg(not(unix))]
        let profile: Option<String> = None;
        if let Some(id) = &profile {
            generation ^= u64::from_str_radix(id, 16).unwrap_or(0);
        }
        let previous = cursor
            .and_then(|x| x.split_once('-'))
            .and_then(|(id, n)| {
                (id.parse::<u64>().ok()? == generation).then_some(n.parse::<u64>().ok()?)
            })
            .filter(|n| *n <= st.sequence && st.sequence - *n <= st.events.len() as u64);
        let new_count = previous.map_or(st.events.len(), |n| (st.sequence - n) as usize);
        let events: Vec<_> = st
            .events
            .iter()
            .skip(st.events.len() - new_count)
            .cloned()
            .collect();
        let mut data = json!({"t":st.elapsed(),"bytes":st.count,"link":st.link,"speech":st.speech,"draft":st.draft,
            "cursor":format!("{}-{}",generation,st.sequence),"reset":previous.is_none(),
            "now":chrono::Utc::now().timestamp()});
        if cursor.is_some() {
            let from = st
                .peaks
                .len()
                .saturating_sub(if previous.is_some() { 50 } else { 800 });
            data["peaks"] = json!(st.peaks.iter().skip(from).copied().collect::<Vec<_>>());
        }
        drop(st);
        data["events"] = Value::Array(events);
        if let Some(inputs) = crate::sources::status() {
            data["inputs"] = inputs;
        }
        if previous.is_none() {
            data["config"] = active
                .as_deref()
                .map(config)
                .unwrap_or_else(|| self.config.clone());
            data["profile"] = json!(profile);
        }
        if cursor.is_none() {
            data["temperature"] = json!(
                fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
                    .ok()
                    .and_then(|x| x.trim().parse::<i32>().ok())
                    .map(|v| v as f64 / 1000.)
            );
            data["load"] = json!(
                fs::read_to_string("/proc/loadavg")
                    .ok()
                    .and_then(|x| x.split_whitespace().next().map(str::to_owned))
            );
            data["rss"] = json!(fs::read_to_string("/proc/self/status").ok().and_then(|x| {
                x.lines()
                    .find(|l| l.starts_with("VmRSS:"))
                    .map(|l| l[6..].trim().to_string())
            }));
        }
        send(s, "200 OK", "application/json", data.to_string().as_bytes())
    }
    fn request(&self, mut s: TcpStream) -> io::Result<()> {
        let timeout = Some(Duration::from_secs(3));
        s.set_read_timeout(timeout)?;
        s.set_write_timeout(timeout)?;
        let mut buf = [0; 8192];
        let mut n = 0;
        while n < buf.len() && !buf[..n].windows(4).any(|x| x == b"\r\n\r\n") {
            let r = s.read(&mut buf[n..])?;
            if r == 0 {
                return Ok(());
            }
            n += r;
        }
        let req = std::str::from_utf8(&buf[..n]).unwrap_or("");
        let mut lines = req.lines();
        let path = lines
            .next()
            .and_then(|v| v.strip_prefix("GET "))
            .and_then(|v| v.split_once(' '))
            .map_or("", |v| v.0);
        let mut host = false;
        let mut gzip = false;
        let secret = std::env::var("SAME_WEB_INTERNAL").ok();
        let mut permitted = secret.is_none();
        for line in lines.take_while(|v| !v.is_empty()) {
            if let Some((k, v)) = line.split_once(':') {
                let v = v.trim();
                if k.eq_ignore_ascii_case("x-receiver") && secret.as_deref() == Some(v) {
                    permitted = true;
                }
                if k.eq_ignore_ascii_case("accept-encoding") {
                    gzip = accepts_gzip(v)
                }
                if k.eq_ignore_ascii_case("host") {
                    host = v == format!("127.0.0.1:{}", self.port)
                        || v == format!("localhost:{}", self.port);
                }
                if k.eq_ignore_ascii_case("sec-fetch-site") && !matches!(v, "same-origin" | "none")
                {
                    return send(
                        &mut s,
                        "403 Forbidden",
                        "text/plain",
                        b"Local requests only",
                    );
                }
            }
        }
        if !host || !permitted {
            return send(
                &mut s,
                "403 Forbidden",
                "text/plain",
                b"Local requests only",
            );
        }
        match path {
            "/" => html(&mut s, true, gzip),
            "/api" => self.snapshot(&mut s, None),
            _ if path.starts_with("/api?since=") => self.snapshot(&mut s, Some(&path[11..])),
            "/files" => send(
                &mut s,
                "200 OK",
                "application/json",
                json!(self.dir.as_deref().map(recordings).unwrap_or_default())
                    .to_string()
                    .as_bytes(),
            ),
            _ if path.starts_with("/pcm?after=") => {
                let from = path[11..].parse::<u64>().unwrap_or(0);
                let data = {
                    let st = STATE.get().unwrap().lock().unwrap();
                    let len = st
                        .count
                        .saturating_sub(from)
                        .min(st.pcm.len() as u64)
                        .min(st.rate as u64 * 2) as usize
                        & !1;
                    let mut bytes = st.count.to_le_bytes().to_vec();
                    bytes.extend(st.pcm.iter().skip(st.pcm.len() - len));
                    bytes
                };
                send(&mut s, "200 OK", "application/octet-stream", &data)
            }
            _ => {
                if let Some(name) = path.strip_prefix("/files/")
                    && recording(name)
                    && let Some(dir) = &self.dir
                {
                    let file = dir.join(name);
                    if fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                        let mut f = fs::File::open(file)?;
                        write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nCross-Origin-Resource-Policy: same-origin\r\n\r\n",
                            f.metadata()?.len()
                        )?;
                        io::copy(&mut f, &mut s)?;
                        return Ok(());
                    }
                }
                send(&mut s, "404 Not Found", "text/plain", b"Not found")
            }
        }
    }
}
pub fn header(a: &crate::alert::Alert, raw: &str, sample: u64, method: &str, input: Option<usize>) {
    event(
        "header",
        || json!({"key":a.key,"title":a.title,"raw":raw,"body":a.body,"sample":sample,"method":method,"input":input,"expires":a.expires.map(|e|e.timestamp())}),
    );
}
