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

const TIMEOUT: Duration = Duration::from_secs(10);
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

fn connect(args: &Args) -> Result<Box<dyn Stream>> {
    if let Some(host) = &args.host {
        let mut last = None;
        for addr in host.to_socket_addrs()? {
            match TcpStream::connect_timeout(&addr, TIMEOUT) {
                Ok(s) => {
                    s.set_read_timeout(Some(TIMEOUT))?;
                    s.set_write_timeout(Some(TIMEOUT))?;
                    return Ok(Box::new(s));
                }
                Err(e) => last = Some(e),
            }
        }
        bail!("cannot connect to radio: {last:?}")
    }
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
    Ok(Box::new(
        serialport::new(port, 115200).timeout(TIMEOUT).open()?,
    ))
}

fn configure(stream: &mut dyn Stream) -> Result<()> {
    let id = 0x53414d45;
    stream.write_all(&frame(PayloadVariant::WantConfigId(id)))?;
    stream.flush()?;
    let deadline = Instant::now() + TIMEOUT;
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

pub fn chunks(mut text: &str) -> Vec<&str> {
    let mut result = vec![];
    while text.len() > 200 {
        let limit = text.floor_char_boundary(200);
        let end = text[..limit]
            .rfind(' ')
            .filter(|&i| i > 100)
            .map_or(limit, |i| i + 1);
        result.push(&text[..end]);
        text = &text[end..];
    }
    if !text.is_empty() {
        result.push(text)
    }
    result
}

pub fn send(args: &Args, channel: u32, text: &str) -> Result<()> {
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
        let Some(PayloadVariant::Packet(p)) = ToRadio::decode(&bytes[4..])?.payload_variant else {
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
    for attempt in 1..=3 {
        match connect(args).and_then(|mut s| {
            configure(&mut *s)?;
            Ok(s)
        }) {
            Ok(mut s) => {
                s.write_all(&bytes)?;
                s.flush()?;
                return Ok(());
            }
            Err(e) if attempt < 3 => {
                eprintln!("Radio connection failed: {e}, retrying");
                std::thread::sleep(Duration::from_secs(2))
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode() {
        let text = "🌊é 長".repeat(120);
        let parts = chunks(&text);
        assert!(parts.iter().all(|s| s.len() <= 200 && !s.is_empty()));
        assert_eq!(text, parts.concat());
    }
}
