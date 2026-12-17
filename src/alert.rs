use crate::Args;
use anyhow::Result;
use sameold::{MessageHeader, SignificanceLevel};
use std::collections::HashMap;
use strum::EnumMessage;

#[derive(Clone, Debug)]
pub struct Alert {
    pub channel: u32,
    pub queued: std::time::Instant,
    pub title: String,
    pub body: String,
}

pub struct Locations(HashMap<String, String>);

impl Locations {
    pub fn load() -> Result<Self> {
        let mut map = HashMap::new();
        let sources = [
            include_bytes!("../data/us.csv").as_slice(),
            include_bytes!("../data/marine.csv").as_slice(),
        ];
        for source in sources {
            for record in csv::ReaderBuilder::new()
                .has_headers(false)
                .from_reader(source)
                .records()
            {
                let row = record?;
                map.insert(row[0].into(), format!("{} {}", &row[1], row[2].trim()));
            }
        }
        Ok(Self(map))
    }

    fn describe(&self, code: &str) -> String {
        const PART: [&str; 10] = [
            "",
            "Northwest ",
            "North ",
            "Northeast ",
            "West ",
            "Central ",
            "East ",
            "Southwest ",
            "South ",
            "Southeast ",
        ];
        let base = format!("0{}", &code[1..]);
        match self.0.get(&base) {
            Some(name) => format!("{}{name}", PART[(code.as_bytes()[0] - b'0') as usize]),
            None => code.into(),
        }
    }

    pub fn route(&self, args: &Args, hdr: &MessageHeader) -> Option<Alert> {
        let event = hdr.event();
        let channel = if event.significance() == SignificanceLevel::Test {
            args.test_channel?
        } else {
            args.alert_channel
        };
        let area = if hdr.is_national() {
            "Nationwide".into()
        } else {
            let codes: Vec<_> = hdr.location_str_iter().collect();
            if !args.locations.is_empty()
                && !codes
                    .iter()
                    .any(|c| args.locations.iter().any(|f| overlaps(f, c)))
            {
                return None;
            }
            codes
                .into_iter()
                .map(|c| self.describe(c))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let title = match &args.prefix {
            Some(prefix) => format!("{prefix} {event}"),
            None => event.to_string(),
        };
        let issuer = hdr.originator().get_detailed_message().unwrap_or("Unknown");
        let body = if args.compact {
            format!("{title} ({}) — {area}", hdr.event_str())
        } else {
            format!(
                "{title} ({}) — {area}. {issuer} {}",
                hdr.event_str(),
                hdr.callsign().trim()
            )
        };
        Some(Alert {
            queued: std::time::Instant::now(),
            channel,
            title,
            body,
        })
    }
}

fn overlaps(a: &str, b: &str) -> bool {
    a[1..3] == b[1..3]
        && (a.ends_with("000")
            || b.ends_with("000")
            || (a[3..] == b[3..] && (a.starts_with('0') || b.starts_with('0') || a == b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[test]
    fn databases() {
        let us = Locations::load().unwrap();
        assert_eq!(us.describe("101001"), "Northwest Autauga AL");
        assert!(us.describe("073530").contains("ANZ530"));
        assert_eq!(us.describe("099999"), "099999");
        assert!(overlaps("073000", "073530"));
        assert!(overlaps("006085", "206085"));
        assert!(!overlaps("106085", "206085"));
    }
    #[test]
    fn routing() {
        let db = Locations::load().unwrap();
        let mut args = Args::parse_from(["app", "--locations", "006085", "-a", "3"]);
        let header = |event, code| {
            MessageHeader::new(format!("ZCZC-WXR-{event}-{code}+0030-0011200-KTEST   -")).unwrap()
        };
        assert!(db.route(&args, &header("RWT", "006085")).is_none());
        args.test_channel = Some(1);
        assert_eq!(
            db.route(&args, &header("RWT", "006085")).unwrap().channel,
            1
        );
        assert!(db.route(&args, &header("TOR", "006087")).is_none());
        assert_eq!(
            db.route(&args, &header("TOR", "006085")).unwrap().channel,
            3
        );
        assert!(db.route(&args, &header("EAN", "000000")).is_some());
    }
}
