//! Store only active, successfully written header identities. One file per receiver.
use crate::{Args, alert::Alert};
use chrono::Utc;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::PathBuf,
};

pub struct History {
    path: Option<PathBuf>,
    entries: BTreeMap<String, i64>,
}
impl History {
    pub fn load(args: &Args) -> Self {
        let mut path = args.state_file.clone();
        if args.simulate
            && let Some(p) = &mut path
        {
            p.as_mut_os_string().push(".sim");
        }
        let mut entries = BTreeMap::new();
        if let Some(file) = &path {
            match fs::read_to_string(file) {
                Ok(data) => {
                    for line in data.lines() {
                        if let Some((end, key)) = line.split_once(' ')
                            && let Ok(end) = end.parse::<i64>()
                            && end > Utc::now().timestamp()
                        {
                            entries.insert(key.to_owned(), end);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => eprintln!("Cannot read alert history: {e}"),
            }
        }
        Self { path, entries }
    }
    pub fn display(&self) {
        let now = Utc::now().timestamp();
        for (key, end) in &self.entries {
            if let [channel, origin, event, _, _, areas] =
                key.split(':').collect::<Vec<_>>().as_slice()
                && *end > now
            {
                println!(
                    "channel={channel} {origin} {event} areas={areas} remaining_seconds={}",
                    end - now
                );
            }
        }
    }
    pub fn contains(&self, alert: &Alert) -> bool {
        self.entries
            .get(&alert.identity())
            .is_some_and(|end| *end > Utc::now().timestamp())
    }
    pub fn remember(&mut self, alert: &Alert) {
        if let Some(end) = alert.expires {
            self.entries.insert(alert.identity(), end.timestamp());
            self.save();
        }
    }
    pub fn forget(&mut self, key: &str) {
        if self.entries.remove(key).is_some() {
            self.save();
        }
    }
    pub fn prune(&mut self) {
        let now = Utc::now().timestamp();
        let n = self.entries.len();
        self.entries.retain(|_, end| *end > now);
        if n != self.entries.len() {
            self.save();
        }
    }
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut tmp = path.clone();
        tmp.as_mut_os_string()
            .push(format!(".{}.tmp", std::process::id()));
        let result = (|| -> io::Result<()> {
            let mut f = fs::File::create_new(&tmp)?;
            for (key, end) in &self.entries {
                writeln!(f, "{end} {key}")?;
            }
            f.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if let Err(e) = result {
            eprintln!("Cannot persist alert history: {e}");
        }
    }
}
