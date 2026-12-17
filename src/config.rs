use clap::Parser;
fn location(s: &str) -> Result<String, String> {
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        Ok(s.into())
    } else {
        Err("expected six digits".into())
    }
}

#[derive(Parser, Debug)]
#[command(version, about = "Decode signed little-endian mono PCM from stdin")]
pub struct Args {
    /// Decode outbound protobufs locally. Never open a radio or notify ntfy.
    #[arg(long, conflicts_with_all=["host","port","ntfy"])]
    pub simulate: bool,
    /// Meshtastic TCP host:port
    #[arg(long, conflicts_with = "port")]
    pub host: Option<String>,
    /// Keep a meshtasticd TCP connection ready (optional custom endpoint)
    #[arg(long, num_args=0..=1, default_missing_value="127.0.0.1:4403", conflicts_with_all=["host","port","simulate","coast_guard"])]
    pub meshtasticd: Option<String>,
    /// Send on two matching valid SAME headers, with normal decoding as fallback
    #[arg(long, conflicts_with = "coast_guard")]
    pub fast: bool,
    /// Log accepted header and packet timings to stderr
    #[arg(long)]
    pub timings: bool,
    /// Minimum spacing between live writes in milliseconds
    #[arg(long, default_value_t=2000, value_parser=clap::value_parser!(u64).range(0..=60000))]
    pub packet_gap_ms: u64,
    /// Maximum text bytes per packet, preserving UTF-8 boundaries
    #[arg(long, default_value_t=200, value_parser=clap::value_parser!(u16).range(40..=200))]
    pub packet_bytes: u16,
    /// Timeout per connect or I/O operation in milliseconds
    #[arg(long, default_value_t=10000, value_parser=clap::value_parser!(u64).range(100..=60000))]
    pub timeout_ms: u64,
    /// Connection attempts before abandoning a pending write
    #[arg(long, default_value_t=3, value_parser=clap::value_parser!(u8).range(1..=8))]
    pub attempts: u8,
    /// Omit the issuer and station from the message
    #[arg(long)]
    pub compact: bool,
    /// Station label prepended to alert titles
    #[arg(long)]
    pub prefix: Option<String>,
    /// Serial device (default: single USB port)
    #[arg(long)]
    pub port: Option<String>,
    #[arg(long,short,default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=7))]
    pub alert_channel: u32,
    /// Ignore tests unless set
    #[arg(long,short,value_parser=clap::value_parser!(u32).range(0..=7))]
    pub test_channel: Option<u32>,
    #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u32).range(1..=7))]
    pub hops: u32,
    #[arg(long,short,default_value_t=48000,value_parser=clap::value_parser!(u32).range(8000..=96000))]
    pub rate: u32,
    #[arg(long,short,value_delimiter=',',value_parser=location)]
    pub locations: Vec<String>,
    /// Offline executable reading PCM stdin, printing plain text
    #[arg(long)]
    pub transcribe: Option<String>,
    /// Maximum alert audio capture in seconds (extend for long archived recordings)
    #[arg(long, default_value_t=120, value_parser=clap::value_parser!(u32).range(10..=300))]
    pub voice_seconds: u32,
    /// Forward unverified alert speech on the selected channel (local only by default)
    #[arg(long, requires = "transcribe", conflicts_with = "coast_guard")]
    pub forward_transcripts: bool,
    /// Print non-alert audio transcripts locally in windows of this many seconds
    #[arg(long,requires="transcribe",value_parser=clap::value_parser!(u32).range(5..=180))]
    pub forecast_seconds: Option<u32>,
    /// Canadian Coast Guard continuous marine broadcast, local transcription only
    #[arg(long,requires="forecast_seconds",conflicts_with_all=["host","port","ntfy","locations","alert_channel","test_channel"])]
    pub coast_guard: bool,
    /// Read messages aloud via say or espeak-ng
    #[arg(long)]
    pub speak: bool,
    /// Also POST accepted alerts to this ntfy topic URL using curl
    #[arg(long)]
    pub ntfy: Option<String>,
}

impl Args {
    pub fn tcp(&self) -> Option<&str> {
        self.meshtasticd.as_deref().or(self.host.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_daemon_defaults() {
        let args = Args::parse_from(["app", "--meshtasticd"]);
        assert_eq!(args.tcp(), Some("127.0.0.1:4403"));
        assert_eq!(args.packet_gap_ms, 2000);
        assert!(!args.fast);
    }

    #[test]
    fn one_transport_only() {
        for flag in ["--simulate", "--port=tty", "--host=other:4403"] {
            assert!(Args::try_parse_from(["app", "--meshtasticd", flag]).is_err())
        }
    }

    #[test]
    fn invalid_limits_rejected() {
        for flag in [
            "--packet-bytes=39",
            "--packet-bytes=201",
            "--attempts=0",
            "--timeout-ms=0",
            "--packet-gap-ms=60001",
        ] {
            assert!(Args::try_parse_from(["app", flag]).is_err())
        }
    }
}
