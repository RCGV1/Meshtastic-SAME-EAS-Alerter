//! The private HTTPS controller stays available while a receiver restarts.
//! Only allowlisted service values cross from the form into the child environment.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read, Write},
    net::{SocketAddrV4, TcpListener, TcpStream},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(
    name = "same-alerter web",
    about = "Run the paired local HTTPS dashboard and manage a receiver"
)]
struct Options {
    #[arg(long)]
    dir: PathBuf,
    #[arg(long)]
    launcher: PathBuf,
    #[arg(long)]
    credentials: Option<PathBuf>,
    #[arg(long)]
    listen: String,
    /// An operator-supplied PCM source always disables network delivery.
    #[arg(long)]
    feed: Option<PathBuf>,
    #[arg(long)]
    station: Option<String>,
}
type Values = BTreeMap<String, String>;
fn schema() -> Value {
    serde_json::from_str(include_str!("settings.json")).unwrap()
}
fn fields(s: &Value) -> impl Iterator<Item = &Value> {
    s.as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group[1].as_array().unwrap())
}
fn defaults() -> Values {
    fields(&schema())
        .map(|f| {
            let k = f[0].as_str().unwrap();
            let v = std::env::var(k)
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| f[2].as_str().unwrap().into());
            (k.into(), v)
        })
        .collect()
}
fn validate(v: &Values) -> Result<crate::Args> {
    let s = schema();
    ensure!(
        v.len() == fields(&s).count(),
        "Unexpected or missing settings"
    );
    for f in fields(&s) {
        let k = f[0].as_str().unwrap();
        let val = v.get(k).context("Missing setting")?;
        ensure!(
            val.len() <= 256 && !val.chars().any(char::is_control),
            "Invalid {k}"
        );
        if let Some(spec) = f[3].as_array() {
            if spec[0].is_number() {
                let n = val
                    .parse::<u64>()
                    .with_context(|| format!("Expected a number for {k}"))?;
                ensure!(
                    n >= spec[0].as_u64().unwrap() && n <= spec[1].as_u64().unwrap(),
                    "{k} outside permitted range"
                );
            } else {
                ensure!(spec.iter().any(|x| x.as_str() == Some(val)), "Invalid {k}");
            }
        }
    }
    crate::sources::validate(v)?;
    let (host, port) = v["DAEMON_ADDRESS"]
        .rsplit_once(':')
        .context("Expected meshtasticd host:port")?;
    ensure!(
        !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c))
            && port.parse::<u16>().is_ok_and(|p| p != 0),
        "Invalid daemon address"
    );
    ensure!(!host.starts_with('-'), "Invalid daemon host");
    let mut argv = vec!["same".to_owned()];
    for (name, flag) in [
        ("LOCATIONS", "locations"),
        ("ROUTES", "route"),
        ("CHANNEL_POLICY", "channel-policy"),
        ("MESSAGE_TEMPLATE", "template"),
        ("TEST_CHANNEL", "test-channel"),
    ] {
        if !v[name].is_empty() {
            argv.push(format!("--{flag}={}", v[name]));
        }
    }
    ensure!(
        !v["PREFIX"].starts_with('-'),
        "Station label cannot begin with a dash"
    );
    if v["COMPACT"] == "1" {
        argv.push("--compact".into());
    }
    let args = crate::Args::try_parse_from(argv).map_err(|e| {
        anyhow::anyhow!(
            "{}",
            e.to_string().lines().next().unwrap_or("Invalid fields")
        )
    })?;
    for (i, (ch, _)) in args.channel_policy.iter().enumerate() {
        ensure!(
            !args.channel_policy[..i].iter().any(|(c, _)| ch == c),
            "Duplicate channel policy"
        );
    }
    for (k, lo, hi) in [
        ("PREVIEW_SECONDS", 3, 25),
        ("LIVE_SECONDS", 5, 29),
        ("FORECAST_SECONDS", 5, 180),
    ] {
        let x = &v[k];
        ensure!(
            x == "0"
                || (k == "PREVIEW_SECONDS" && x == "auto")
                || x.parse::<u32>().is_ok_and(|n| (lo..=hi).contains(&n)),
            "Invalid {k}"
        );
    }
    ensure!(
        v["LIVE_SECONDS"] == "0"
            || (v["PREVIEW_SECONDS"] == "0" && v["FORWARD_TRANSCRIPTS"] == "0"),
        "Turn off preview and forwarding for repeated chunks"
    );
    Ok(args)
}

pub fn id(v: &Values) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    v.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

// Use the same parser and constraints on both sides of the saved profile.
pub fn runtime(v: Values, dir: &Path, external: bool) -> Result<crate::Args> {
    let mut a = validate(&v)?;
    a.dashboard = Some(0);
    a.timings = true;
    a.simulate = external || v["DELIVERY"] == "0";
    a.meshtasticd = (!a.simulate).then(|| v["DAEMON_ADDRESS"].clone());
    a.track_delivery = !a.simulate && v["TRACK_DELIVERY"] == "1";
    a.fast = v["FAST"] == "1";
    a.prefix = (!v["PREFIX"].is_empty()).then(|| v["PREFIX"].clone());
    a.alert_app = clap::ValueEnum::from_str(&v["ALERT_APP"], false).map_err(anyhow::Error::msg)?;
    a.alert_channel = v["ALERT_CHANNEL"].parse()?;
    a.hops = v["HOPS"].parse()?;
    a.timeout_ms = v["TIMEOUT_MS"].parse()?;
    a.attempts = v["ATTEMPTS"].parse()?;
    a.packet_gap_ms = v["PACKET_GAP_MS"].parse()?;
    a.packet_bytes = v["PACKET_BYTES"].parse()?;
    a.busy_percent = v["BUSY_PERCENT"].parse()?;
    a.defer_seconds = v["DEFER_SECONDS"].parse()?;
    a.health_seconds = Some(v["HEALTH_SECONDS"].parse()?);
    a.watchdog_seconds = Some(v["WATCHDOG_SECONDS"].parse()?);
    a.state_file = (v["DEDUP"] == "1").then(|| dir.join("active"));
    if v["RECORD_ALERTS"] == "1" {
        a.record_dir = Some(dir.join("recordings"));
        a.keep_recordings = Some(v["KEEP_RECORDINGS"].parse()?);
    }
    a.voice_seconds = v["VOICE_SECONDS"].parse()?;
    if v["SAME_MODEL"] != "off" {
        a.transcribe = Some("wxwhisper".into());
        a.persistent = true;
        a.forward_transcripts = v["FORWARD_TRANSCRIPTS"] == "1";
        a.early_transcript = a.forward_transcripts && v["EARLY_TRANSCRIPT"] == "1";
        a.transcript_mode = if v["TRANSCRIPT_MODE"] == "concise" {
            crate::transcript::Mode::Concise
        } else {
            crate::transcript::Mode::Full
        };
        let seconds = |k: &str| v[k].parse::<u32>().ok().filter(|n| *n > 0);
        a.preview_seconds = if v["PREVIEW_SECONDS"] == "auto" {
            Some(if v["SAME_MODEL"] == "small" { 5 } else { 8 })
        } else {
            seconds("PREVIEW_SECONDS")
        };
        a.live_seconds = seconds("LIVE_SECONDS");
        a.forecast_seconds = seconds("FORECAST_SECONDS");
    }
    a.profile = v;
    Ok(a)
}
fn random(n: usize) -> Result<String> {
    let mut b = vec![0; n];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(b.iter().map(|v| format!("{v:02x}")).collect())
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", random(6)?));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    Ok(())
}
struct Settings {
    values: Values,
    revision: String,
    configured: bool,
}
struct Sessions {
    tokens: HashMap<String, Instant>,
    attempts: Vec<Instant>,
}
struct Web {
    opts: Options,
    settings: Mutex<Settings>,
    listen: SocketAddrV4,
    auth: Mutex<Sessions>,
    code: String,
    internal: String,
}
struct Supervisor {
    opts: Options,
    internal: String,
}
impl Supervisor {
    fn spawn(&self, v: &Values) -> Result<Child> {
        let mut cmd = Command::new(&self.opts.launcher);
        let exe = std::env::current_exe()?;
        let dir = exe.parent().context("No binary directory")?;
        cmd.env_remove("WEB_LISTEN")
            .envs(v)
            .env("SAME_INITIAL_PROFILE", serde_json::to_string(v)?)
            .env("DASHBOARD_PORT", "0")
            .env("SAME_WEB_INTERNAL", &self.internal)
            .env("SAME_DATA_DIR", &self.opts.dir)
            .env(
                "PATH",
                format!("{}:{}", dir.display(), std::env::var("PATH")?),
            )
            .env(
                "STATE_FILE",
                if v["DEDUP"] == "1" {
                    self.opts.dir.join("active")
                } else {
                    PathBuf::new()
                },
            )
            .env_remove("SAME_EXTERNAL_FEED")
            .stdin(Stdio::null())
            .env("SAME_PORT_FILE", self.opts.dir.join("receiver.port"))
            .process_group(0);
        if let Some(file) = &self.opts.feed {
            cmd.env("SAME_EXTERNAL_FEED", file).env("DELIVERY", "0");
        }
        Ok(cmd.spawn()?)
    }
    // The HTTPS process owns no receiver pipes, lifecycle or locks. A failed
    // page, missing certificate or occupied LAN port only restarts that process.
    fn frontend(&self) -> Result<Child> {
        Ok(Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env("SAME_UI_TOKEN", &self.internal)
            .stdin(Stdio::piped())
            .spawn()?)
    }
    fn supervise(&self) -> ! {
        let path = self.opts.dir.join("settings.json");
        let port = self.opts.dir.join("receiver.port");
        let mut ui: Option<Child> = None;
        let mut rx: Option<Child> = None;
        let mut active = None;
        let mut last = None;
        let mut retry_ui = Instant::now();
        let mut retry_rx = Instant::now();
        loop {
            if ui
                .as_mut()
                .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
            {
                ui = None;
                retry_ui = Instant::now() + Duration::from_secs(4);
            }
            if ui.is_none() && Instant::now() >= retry_ui {
                match self.frontend() {
                    Ok(c) => ui = Some(c),
                    Err(e) => {
                        eprintln!("Web unavailable: {e}");
                        retry_ui = Instant::now() + Duration::from_secs(5)
                    }
                }
            }
            // Accept only complete, validated profiles. Retain the running one
            // on missing, unreadable or malformed settings.

            if let Ok(raw) = fs::read(&path)
                && last.as_ref() != Some(&raw)
            {
                match profile(&self.opts, &raw) {
                    Ok(v) if active.as_ref() != Some(&v) => {
                        active = Some(v);

                        retry_rx = Instant::now()
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("Ignoring invalid settings: {e}"),
                }
                last = Some(raw);
            }
            if let Some(c) = rx.as_mut()
                && let Ok(Some(status)) = c.try_wait()
            {
                let _ = fs::remove_file(&port);
                let _ = Command::new("/bin/kill")
                    .args(["-TERM", "--", &format!("-{}", c.id())])
                    .status();

                rx = None;
                if !status.success() {
                    retry_rx = Instant::now() + Duration::from_secs(4)
                }
            }
            if rx.is_none()
                && Instant::now() >= retry_rx
                && let Some(v) = &active
            {
                let _ = fs::remove_file(&port);
                match self.spawn(v) {
                    Ok(c) => rx = Some(c),
                    Err(e) => {
                        eprintln!("Receiver unavailable: {e}");
                        retry_rx = Instant::now() + Duration::from_secs(4)
                    }
                }
            }
            thread::sleep(Duration::from_millis(400));
        }
    }
}
fn profile(opts: &Options, raw: &[u8]) -> Result<Values> {
    let mut values: Values = serde_json::from_slice(raw)?;
    for (k, v) in defaults() {
        values.entry(k).or_insert(v);
    }
    if opts.feed.is_some() {
        values.insert("DELIVERY".into(), "0".into());
    }
    validate(&values)?;
    Ok(values)
}
fn tls(dir: &Path) -> Result<Arc<ServerConfig>> {
    let cert =
        CertificateDer::pem_file_iter(dir.join("cert.pem"))?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(dir.join("key.pem"))?;
    Ok(Arc::new(
        ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(cert, key)?,
    ))
}
fn reply(
    out: &mut impl Write,
    status: &str,
    mime: &str,
    content: &[u8],
    cookie: &str,
) -> Result<()> {
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\n",
        content.len()
    )?;
    if !cookie.is_empty() {
        write!(
            out,
            "Set-Cookie: __Host-same={cookie}; Path=/; Secure; HttpOnly; SameSite=Strict\r\n"
        )?;
    }
    out.write_all(b"\r\n")?;
    out.write_all(content)?;
    out.flush()?;
    Ok(())
}
fn answer(out: &mut impl Write, code: &str, value: Value) -> Result<()> {
    reply(
        out,
        code,
        "application/json",
        value.to_string().as_bytes(),
        "",
    )
}
impl Web {
    fn handle(&self, mut client: StreamOwned<ServerConnection, TcpStream>) -> Result<()> {
        let mut data = [0u8; 24576];
        let mut n = 0;
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let cut = loop {
            ensure!(n < 8192);
            let read = client.read(&mut data[n..8192])?;
            ensure!(read > 0);
            n += read;
            if let Some(i) = data[..n].windows(4).position(|v| v == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let (prefix, body) = data.split_at_mut(cut);
        let mut req = httparse::Request::new(&mut headers);
        ensure!(req.parse(prefix)?.is_complete());
        let header = |k: &str| {
            req.headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(k))
                .and_then(|h| std::str::from_utf8(h.value).ok())
                .unwrap_or("")
        };
        let path = req.path.unwrap_or("");
        let method = req.method.unwrap_or("");
        let host = header("Host");
        ensure!(
            host == self.listen.to_string()
                || host == format!("127.0.0.1:{}", self.listen.port())
                || host == format!("localhost:{}", self.listen.port())
        );
        let token = header("Cookie")
            .split(';')
            .find_map(|c| c.trim().strip_prefix("__Host-same="))
            .unwrap_or("");
        let mut payload = Value::Null;
        if method == "POST" {
            if header("Content-Type") != "application/json"
                || !header("Transfer-Encoding").is_empty()
            {
                return answer(
                    &mut client,
                    "403 Forbidden",
                    json!("Invalid request format"),
                );
            }
            let len = header("Content-Length").parse::<usize>()?;
            ensure!(len <= body.len());
            let mut have = n - cut;
            while have < len {
                let r = client.read(&mut body[have..len])?;
                ensure!(r > 0);
                have += r
            }
            // Read the bounded body before replying so the TCP close does not
            // reset a client that is still writing a full settings form.
            if header("Origin") != format!("https://{host}") {
                return answer(
                    &mut client,
                    "403 Forbidden",
                    json!("Invalid request origin"),
                );
            }
            payload = serde_json::from_slice(&body[..len])?;
        } else {
            ensure!(method == "GET");
        }
        let authorized = {
            let mut auth = self.auth.lock().unwrap();
            auth.tokens
                .retain(|_, stamp| stamp.elapsed() < Duration::from_secs(12 * 3600));
            if method == "POST" && path == "/pair" {
                auth.attempts
                    .retain(|t| t.elapsed() < Duration::from_secs(60));
                if auth.attempts.len() >= 8 {
                    drop(auth);
                    return answer(
                        &mut client,
                        "429 Too Many Requests",
                        json!("Try again in a minute"),
                    );
                }
                if payload["code"].as_str() != Some(&self.code) {
                    auth.attempts.push(Instant::now());
                    drop(auth);
                    return answer(
                        &mut client,
                        "403 Forbidden",
                        json!("Incorrect pairing code"),
                    );
                }
                if auth.tokens.len() >= 32 {
                    drop(auth);
                    return answer(
                        &mut client,
                        "429 Too Many Requests",
                        json!("Session limit reached"),
                    );
                }
                let session = random(32)?;
                auth.tokens.insert(session.clone(), Instant::now());
                drop(auth);
                return reply(&mut client, "200 OK", "application/json", b"true", &session);
            }
            if method == "POST" && path == "/logout" {
                auth.tokens.remove(token);
                drop(auth);
                return answer(&mut client, "200 OK", json!(true));
            }
            auth.tokens.contains_key(token)
        };
        if path == "/" && method == "GET" {
            return Ok(crate::dashboard::html(
                &mut client,
                authorized,
                crate::dashboard::accepts_gzip(header("Accept-Encoding")),
            )?);
        }
        if !authorized {
            return answer(&mut client, "401 Unauthorized", json!("Pair this browser"));
        }
        if path == "/settings" {
            if method == "POST" {
                let result = self.apply(&payload);
                return match result {
                    Ok(()) => answer(&mut client, "200 OK", json!(true)),
                    Err(e) => answer(&mut client, "400 Bad Request", json!(e.to_string())),
                };
            }
            let value = {
                let cfg = self.settings.lock().unwrap();
                json!({"values":cfg.values,"schema":schema(),"target":id(&cfg.values),"revision":cfg.revision,"configured":cfg.configured,"station":self.opts.station,"locked":self.opts.feed.is_some()})
            };
            return answer(&mut client, "200 OK", value);
        }
        if method != "GET"
            || !(matches!(path, "/api" | "/files")
                || path.starts_with("/api?since=")
                || path.starts_with("/pcm?after=")
                || path.starts_with("/files/"))
        {
            return answer(&mut client, "404 Not Found", json!("Not found"));
        }
        let Some(port) = fs::read_to_string(self.opts.dir.join("receiver.port"))
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
        else {
            return answer(
                &mut client,
                "503 Service Unavailable",
                json!("Waiting for receiver"),
            );
        };
        let mut upstream = TcpStream::connect_timeout(
            &SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_secs(2),
        )?;
        upstream.set_read_timeout(Some(Duration::from_secs(4)))?;
        write!(
            upstream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Receiver: {}\r\nConnection: close\r\n\r\n",
            self.internal
        )?;
        io::copy(&mut upstream, &mut client)?;
        client.flush()?;
        Ok(())
    }
    fn apply(&self, input: &Value) -> Result<()> {
        let mut cfg = self.settings.lock().unwrap();
        ensure!(
            input["revision"] == cfg.revision,
            "Settings changed. Reload before saving."
        );
        let v: Values = serde_json::from_value(input["values"].clone())?;
        validate(&v)?;
        ensure!(
            self.opts.feed.is_none() || v["DELIVERY"] == "0",
            "External feeds cannot transmit"
        );
        ensure!(
            v["DELIVERY"] == "0" || input["confirm"] == true,
            "Confirm live delivery first"
        );
        ensure!(
            self.opts.feed.is_none() || cfg.values["FREQUENCY_HZ"] == v["FREQUENCY_HZ"],
            "Fixed external source"
        );
        if self.opts.feed.is_some() {
            for key in crate::sources::INPUT_KEYS {
                ensure!(cfg.values[key] == v[key], "Fixed external source");
            }
        }
        let revision = random(12)?;
        save(
            &self.opts.dir.join("settings.json"),
            &serde_json::to_vec_pretty(&v)?,
        )?;
        *cfg = Settings {
            values: v,
            revision,
            configured: true,
        };
        Ok(())
    }
}
pub fn run() -> Result<()> {
    let opts = Options::parse_from(std::env::args_os().skip(1));
    fs::create_dir_all(&opts.dir)?;
    fs::set_permissions(&opts.dir, fs::Permissions::from_mode(0o700))?;
    let Ok(internal) = std::env::var("SAME_UI_TOKEN") else {
        Supervisor {
            opts,
            internal: random(32)?,
        }
        .supervise()
    };
    let listen: SocketAddrV4 = opts.listen.parse()?;
    let ip = listen.ip();
    ensure!(
        (ip.is_private() || ip.is_loopback()) && listen.port() >= 1024,
        "Choose a private IPv4 address and port 1024–65535"
    );
    let credentials = opts.credentials.as_deref().unwrap_or(&opts.dir);
    let config = tls(credentials)?;
    let code = fs::read_to_string(credentials.join("pair"))?
        .trim()
        .to_owned();
    ensure!(
        code.len() >= 12 && code.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid pairing code file"
    );
    let path = opts.dir.join("settings.json");
    let configured = path.exists();
    let mut values = if configured {
        profile(&opts, &fs::read(path)?)?
    } else {
        defaults()
    };
    if opts.feed.is_some() {
        values.insert("DELIVERY".into(), "0".into());
    }
    let mut listeners = vec![TcpListener::bind(listen)?];
    if !ip.is_loopback() {
        listeners.push(TcpListener::bind(("127.0.0.1", listen.port()))?)
    }
    eprintln!("Web setup https://{}/", opts.listen);
    let app = Arc::new(Web {
        opts,
        settings: Mutex::new(Settings {
            values,
            revision: random(12)?,
            configured,
        }),
        listen,
        auth: Mutex::new(Sessions {
            tokens: HashMap::new(),
            attempts: vec![],
        }),
        code,
        internal,
    });
    for listener in listeners {
        for _ in 0..5 {
            let listener = listener.try_clone()?;
            let app = app.clone();
            let config = config.clone();
            thread::spawn(move || {
                for socket in listener.incoming().flatten() {
                    let timeout = Some(Duration::from_secs(5));
                    let _ = socket.set_read_timeout(timeout);
                    let _ = socket.set_write_timeout(timeout);
                    if let Ok(conn) = ServerConnection::new(config.clone()) {
                        let _ = app.handle(StreamOwned::new(conn, socket));
                    }
                }
            });
        }
    }
    // The parent holds the write end. Exit on shutdown without orphaning a listener.
    let _ = io::stdin().read(&mut [0u8; 1]);
    Ok(())
}
