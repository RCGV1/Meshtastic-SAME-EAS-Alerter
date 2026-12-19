use crate::{Args, alert::Alert, feedback::Feedback};
use anyhow::{Context, Result, bail, ensure};
use meshtastic::protobufs::{
    Data, FromRadio, MeshPacket, ToRadio, from_radio, mesh_packet, to_radio::PayloadVariant,
};
use prost::Message;
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn frame(payload: PayloadVariant) -> Vec<u8> {
    let bytes = ToRadio {
        payload_variant: Some(payload),
    }
    .encode_to_vec();
    let mut out = vec![0x94, 0xc3];
    out.extend((bytes.len() as u16).to_be_bytes());
    out.extend(bytes);
    out
}

fn tcp(host: &str, timeout: Duration, feedback: &mut Feedback) -> Result<TcpStream> {
    let mut last = None;
    for addr in host.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(mut s) => {
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                s.set_nodelay(true)?;
                configure(&mut s, timeout, feedback)?;
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    bail!("cannot connect to radio: {last:?}")
}
fn serial(args: &Args, timeout: Duration) -> Result<Box<dyn serialport::SerialPort>> {
    let port = match &args.port {
        Some(p) => p.clone(),
        None => {
            let mut ports = serialport::available_ports()?
                .into_iter()
                .filter(|p| {
                    matches!(p.port_type, serialport::SerialPortType::UsbPort(_))
                        || p.port_name.contains("ttyUSB")
                        || p.port_name.contains("ttyACM")
                })
                .map(|p| p.port_name);
            let p = ports
                .next()
                .context("no USB serial radio found, specify --port or --host")?;
            ensure!(
                ports.next().is_none(),
                "multiple serial ports, specify --port"
            );
            p
        }
    };
    Ok(serialport::new(port, 115200).timeout(timeout).open()?)
}

fn configure(stream: &mut dyn Stream, timeout: Duration, feedback: &mut Feedback) -> Result<()> {
    // A text broadcaster does not need the potentially large node database.
    let id = 69420;
    stream.write_all(&frame(PayloadVariant::WantConfigId(id)))?;
    stream.flush()?;
    let deadline = Instant::now() + timeout;
    let mut sync = 0u16;
    while Instant::now() < deadline {
        let mut b = [0];
        stream.read_exact(&mut b)?;
        sync = (sync << 8) | u16::from(b[0]);
        if sync != 0x94c3 {
            continue;
        }
        sync = 0;
        let mut len = [0; 2];
        stream.read_exact(&mut len)?;
        let size = u16::from_be_bytes(len) as usize;
        if size > 512 {
            continue;
        }
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes)?;
        if let Ok(msg) = FromRadio::decode(&bytes[..]) {
            if msg.payload_variant == Some(from_radio::PayloadVariant::ConfigCompleteId(id)) {
                return Ok(());
            }
            feedback.handle(msg);
        }
    }
    bail!("radio configuration timed out")
}

pub fn chunks(mut text: &str, max: usize) -> Vec<&str> {
    let mut result = vec![];
    while text.len() > max {
        let limit = text.floor_char_boundary(max);
        let end = text[..limit]
            .rfind(' ')
            .filter(|&i| i > max / 2)
            .map_or(limit, |i| i + 1);
        result.push(&text[..end]);
        text = &text[end..];
    }
    if !text.is_empty() {
        result.push(text)
    }
    result
}

pub struct Radio {
    args: std::sync::Arc<Args>,
    tcp: Option<TcpStream>,
    heartbeat: Instant,
    retry: Instant,
    feedback: Feedback,
}

fn drain(socket: &TcpStream, feedback: &mut Feedback) -> std::io::Result<()> {
    // Consume unsolicited telemetry and detect EOF before attempting a write.
    socket.set_nonblocking(true)?;
    let result = (|| {
        let mut reader = socket;
        for _ in 0..64 {
            let mut buf = [0; 4096];
            match reader.read(&mut buf) {
                Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => feedback.feed(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })();
    socket.set_nonblocking(false)?;
    result
}

impl Radio {
    pub fn configure(&mut self, next: &Args) {
        if self.args.tcp() != next.tcp() || self.args.track_delivery != next.track_delivery {
            self.finish();
            self.tcp = None;
            self.retry = Instant::now();
            crate::dashboard::link(if next.simulate {
                "Simulation"
            } else {
                "Connecting"
            });
        }
        self.args = std::sync::Arc::new(next.clone());
    }
    pub fn new(args: &Args) -> Self {
        let mut radio = Self {
            args: std::sync::Arc::new(args.clone()),
            tcp: None,
            heartbeat: Instant::now(),
            retry: Instant::now(),
            feedback: Feedback::default(),
        };
        radio.maintain();
        radio
    }
    fn connect(&mut self) -> Result<()> {
        if let Some(host) = self.args.tcp()
            && self.tcp.is_none()
        {
            self.feedback.reset();
            self.tcp = Some(tcp(
                host,
                Duration::from_millis(self.args.timeout_ms),
                &mut self.feedback,
            )?);
            self.heartbeat = Instant::now();
            crate::dashboard::link("Connected");
            eprintln!("Radio ready on {host}");
        }
        Ok(())
    }
    fn check(&mut self) {
        if let Some(s) = &mut self.tcp {
            let status = drain(s, &mut self.feedback).and_then(|_| {
                if self.heartbeat.elapsed() >= Duration::from_secs(30) {
                    s.write_all(&frame(PayloadVariant::Heartbeat(Default::default())))?;
                    self.heartbeat = Instant::now();
                }
                Ok(())
            });
            if let Err(e) = status {
                eprintln!("TCP session closed: {e}");
                crate::dashboard::link("Disconnected");
                self.tcp = None;
            }
        }
    }
    pub fn rejected(&mut self) -> Vec<String> {
        std::mem::take(&mut self.feedback.rejected)
    }
    pub fn busy(&mut self) -> bool {
        self.check();
        self.feedback.busy(self.args.busy_percent)
    }
    pub fn finish(&mut self) {
        self.check();
        let deadline = Instant::now() + Duration::from_millis(500);
        while self.tcp.is_some() && self.feedback.waiting() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            self.check();
        }
        self.feedback.expire(true);
    }
    pub fn maintain(&mut self) {
        self.feedback.expire(false);
        self.check();
        if self.args.tcp().is_some()
            && Instant::now() >= self.retry
            && let Err(e) = self.connect()
        {
            crate::dashboard::link("Unavailable");
            eprintln!("Radio unavailable: {e}");
            self.retry = Instant::now() + Duration::from_secs(5);
        }
    }

    fn ready(&mut self) -> Result<Box<dyn Write + '_>> {
        if self.args.tcp().is_some() {
            self.check();
            self.connect()?;
            return Ok(Box::new(self.tcp.as_mut().context("no TCP connection")?));
        }
        let timeout = Duration::from_millis(self.args.timeout_ms);
        let mut s = serial(&self.args, timeout)?;
        configure(&mut s, timeout, &mut self.feedback)?;
        Ok(Box::new(s))
    }

    pub fn send(&mut self, alert: &Alert, index: usize, text: &str) -> Result<()> {
        let args = self.args.clone();
        let id = if args.track_delivery {
            getrandom::u32().map_err(|e| anyhow::anyhow!("{e}"))?.max(1)
        } else {
            0
        };
        let frame_now = || {
            let port = alert.port(index, chrono::Utc::now());
            let bytes = frame(PayloadVariant::Packet(MeshPacket {
                to: u32::MAX,
                id,
                want_ack: id != 0,
                priority: if alert.rank == 3 && index == 0 {
                    mesh_packet::Priority::Alert as i32
                } else {
                    0
                },
                channel: alert.channel,
                hop_limit: args.hops,
                payload_variant: Some(mesh_packet::PayloadVariant::Decoded(Data {
                    portnum: port as i32,
                    payload: text.as_bytes().to_vec(),
                    ..Default::default()
                })),
                ..Default::default()
            }));
            if args.timings {
                eprintln!("mesh_port={}", port.as_str_name());
            }
            (bytes, port)
        };
        let report = |bytes: &[u8], port: meshtastic::protobufs::PortNum| {
            crate::dashboard::event(
                "packet",
                || serde_json::json!({"channel":alert.channel,"id":id,"index":index+1,"hops":args.hops,"text":text,"bytes":text.len(),"port":port.as_str_name(),"frame":bytes.iter().map(|v|format!("{v:02X}")).collect::<Vec<_>>().join(" "),"simulated":args.simulate}),
            );
        };
        if args.simulate {
            let (bytes, port) = frame_now();
            ensure!(
                bytes[..2] == [0x94, 0xc3]
                    && u16::from_be_bytes([bytes[2], bytes[3]]) as usize == bytes.len() - 4
            );
            let Some(PayloadVariant::Packet(p)) = ToRadio::decode(&bytes[4..])?.payload_variant
            else {
                bail!("missing packet")
            };
            let Some(mesh_packet::PayloadVariant::Decoded(d)) = p.payload_variant else {
                bail!("missing data")
            };
            ensure!(p.to == u32::MAX && d.portnum == port as i32);
            report(&bytes, port);
            println!(
                "[SIM channel={} hops={}] {}",
                p.channel,
                p.hop_limit,
                String::from_utf8(d.payload)?
            );
            return Ok(());
        }

        for attempt in 1..=args.attempts {
            let result = match self.ready() {
                Ok(mut s) => {
                    ensure!(
                        alert.expires.is_none_or(|end| chrono::Utc::now() < end),
                        "alert expired during connect"
                    );
                    let (bytes, port) = frame_now();
                    s.write_all(&bytes)
                        .and_then(|_| s.flush())
                        .map(|_| report(&bytes, port))
                }
                Err(e) if attempt < args.attempts => {
                    eprintln!("Radio connection failed: {e}, retrying");
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                Err(e) => return Err(e),
            };
            // Never replay a write whose delivery status is uncertain.
            if result.is_err() {
                crate::dashboard::link("Disconnected");
                self.tcp = None
            }
            result?;
            self.feedback.sent(
                id,
                (index == 0 && alert.transcript.is_none()).then(|| alert.identity()),
            );
            return Ok(());
        }
        unreachable!()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn heartbeat_on_idle_tcp() {
        use clap::Parser;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let args = Args::parse_from(["app"]);
        let mut radio = Radio::new(&args);
        radio.tcp = Some(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        radio.heartbeat = Instant::now() - Duration::from_secs(31);
        radio.maintain();
        let expected = frame(PayloadVariant::Heartbeat(Default::default()));
        let mut got = vec![0; expected.len()];
        peer.read_exact(&mut got).unwrap();
        assert_eq!(expected, got);
    }
    #[test]
    fn unicode() {
        let text = "🌊é 長".repeat(120);
        let parts = chunks(&text, 200);
        assert!(parts.iter().all(|s| s.len() <= 200 && !s.is_empty()));
        assert_eq!(text, parts.concat());
    }
}
