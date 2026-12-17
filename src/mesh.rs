use crate::Args;
use anyhow::{Context, Result, bail, ensure};
use meshtastic::protobufs::{
    Data, FromRadio, MeshPacket, PortNum, ToRadio, from_radio, mesh_packet,
    to_radio::PayloadVariant,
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

fn tcp(host: &str, timeout: Duration) -> Result<TcpStream> {
    let mut last = None;
    for addr in host.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(mut s) => {
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                s.set_nodelay(true)?;
                configure(&mut s, timeout)?;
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

fn configure(stream: &mut dyn Stream, timeout: Duration) -> Result<()> {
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
        if let Ok(msg) = FromRadio::decode(&bytes[..])
            && msg.payload_variant == Some(from_radio::PayloadVariant::ConfigCompleteId(id))
        {
            return Ok(());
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

pub struct Radio<'a> {
    args: &'a Args,
    tcp: Option<TcpStream>,
    heartbeat: Instant,
    retry: Instant,
}

fn drain(socket: &TcpStream) -> std::io::Result<()> {
    // Consume unsolicited telemetry and detect EOF before attempting a write.
    socket.set_nonblocking(true)?;
    let result = (|| {
        let mut reader = socket;
        for _ in 0..64 {
            match reader.read(&mut [0; 4096]) {
                Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })();
    socket.set_nonblocking(false)?;
    result
}

impl<'a> Radio<'a> {
    pub fn new(args: &'a Args) -> Self {
        let mut radio = Self {
            args,
            tcp: None,
            heartbeat: Instant::now(),
            retry: Instant::now(),
        };
        radio.maintain();
        radio
    }
    fn connect(&mut self) -> Result<()> {
        if let Some(host) = self.args.tcp()
            && self.tcp.is_none()
        {
            self.tcp = Some(tcp(host, Duration::from_millis(self.args.timeout_ms))?);
            self.heartbeat = Instant::now();
            eprintln!("Radio ready on {host}");
        }
        Ok(())
    }
    fn check(&mut self) {
        if let Some(s) = &mut self.tcp {
            let status = drain(s).and_then(|_| {
                if self.heartbeat.elapsed() >= Duration::from_secs(30) {
                    s.write_all(&frame(PayloadVariant::Heartbeat(Default::default())))?;
                    self.heartbeat = Instant::now();
                }
                Ok(())
            });
            if let Err(e) = status {
                eprintln!("TCP session closed: {e}");
                self.tcp = None;
            }
        }
    }
    pub fn maintain(&mut self) {
        self.check();
        if self.args.tcp().is_some()
            && Instant::now() >= self.retry
            && let Err(e) = self.connect()
        {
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
        let mut s = serial(self.args, timeout)?;
        configure(&mut s, timeout)?;
        Ok(Box::new(s))
    }

    pub fn send(&mut self, channel: u32, text: &str) -> Result<()> {
        let args = self.args;
        let bytes = frame(PayloadVariant::Packet(MeshPacket {
            to: u32::MAX,
            channel,
            hop_limit: args.hops,
            payload_variant: Some(mesh_packet::PayloadVariant::Decoded(Data {
                portnum: PortNum::TextMessageApp as i32,
                payload: text.as_bytes().to_vec(),
                ..Default::default()
            })),
            ..Default::default()
        }));
        if args.simulate {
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
            ensure!(p.to == u32::MAX && d.portnum == PortNum::TextMessageApp as i32);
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
                Ok(mut s) => s.write_all(&bytes).and_then(|_| s.flush()),
                Err(e) if attempt < args.attempts => {
                    eprintln!("Radio connection failed: {e}, retrying");
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                Err(e) => return Err(e),
            };
            // Never replay a write whose delivery status is uncertain.
            if result.is_err() {
                self.tcp = None
            }
            return Ok(result?);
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
