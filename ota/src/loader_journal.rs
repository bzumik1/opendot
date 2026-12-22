use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bootctl::confirm::DeviceKey;
use bootctl::identity::{hex, unhex};
use bootctl::slot::Slot;

use crate::files::{self, is_name, is_request};
use crate::journal::JournalError;
use crate::loader::Sent;

pub const FILE: &str = "uboot.journal";
pub const HEADER: &str = "opendot-ota-uboot-journal 1";
pub const KEPT_PER_DEVICE: usize = 64;
const BLOCKING: [&str; 2] = ["trial_failed", "trial_unknown"];
const NONE: &str = "-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Install,
    AllowRetry,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Install => "uboot-install",
            Op::AllowRetry => "uboot-allow-retry",
        }
    }

    fn from_name(name: &str) -> Option<Op> {
        [Op::Install, Op::AllowRetry]
            .into_iter()
            .find(|op| op.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub device: String,
    pub key: DeviceKey,
    pub request: String,
    pub version: String,
    pub id: [u8; 32],
    pub sent: Option<Sent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub device: String,
    pub request: String,
    pub op: Op,
    pub version: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entries {
    pub jobs: Vec<Job>,
    pub done: Vec<Done>,
}

fn name(text: &str) -> Option<String> {
    is_name(text).then(|| text.to_owned())
}

fn request(text: &str) -> Option<String> {
    is_request(text).then(|| text.to_owned())
}

fn sent(fields: &[&str]) -> Option<Option<Sent>> {
    match fields {
        [NONE] => Some(None),
        [slot, from, id] => Some(Some(Sent {
            slot: Slot::from_letter(slot)?,
            from: unhex(from)?,
            id: unhex(id)?,
        })),
        _ => None,
    }
}

impl Entries {
    fn format(&self) -> String {
        let mut out = format!("{HEADER}\n");
        for j in &self.jobs {
            let sent = j.sent.as_ref().map_or_else(
                || NONE.to_owned(),
                |s| format!("{} {} {}", s.slot, hex(&s.from), hex(&s.id)),
            );
            out.push_str(&format!(
                "job {} {} {} {} {} {sent}\n",
                j.device,
                hex(&j.key),
                j.request,
                j.version,
                hex(&j.id)
            ));
        }
        for d in &self.done {
            out.push_str(&format!(
                "done {} {} {} {} {}\n",
                d.device,
                d.request,
                d.op.name(),
                d.version,
                d.error.as_deref().unwrap_or(NONE)
            ));
        }
        out
    }

    fn add(&mut self, line: &str) -> Option<()> {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[..] {
            ["job", device, key, asked, version, id, ref rest @ ..] => {
                if self.job(device).is_some() {
                    return None;
                }
                self.jobs.push(Job {
                    device: name(device)?,
                    key: unhex(key)?,
                    request: request(asked)?,
                    version: name(version)?,
                    id: unhex(id)?,
                    sent: sent(rest)?,
                });
            }
            ["done", device, asked, op, version, error] => self.done.push(Done {
                device: name(device)?,
                request: request(asked)?,
                op: Op::from_name(op)?,
                version: name(version)?,
                error: (error != NONE).then(|| error.to_owned()),
            }),
            _ => return None,
        }
        Some(())
    }

    fn parse(text: &str) -> Option<Entries> {
        let mut entries = Entries::default();
        for line in text.strip_suffix('\n')?.split('\n').skip(1) {
            entries.add(line)?;
        }
        (entries.format() == text).then_some(entries)
    }

    pub fn job(&self, device: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.device == device)
    }

    pub fn last(&self, device: &str) -> Option<&Done> {
        self.done
            .iter()
            .rfind(|d| d.device == device && d.op == Op::Install)
    }

    pub fn blocked(&self, version: &str) -> bool {
        self.done
            .iter()
            .rev()
            .filter(|d| d.version == version)
            .find_map(|d| match (d.op, d.error.as_deref()) {
                (Op::AllowRetry, _) => Some(false),
                (Op::Install, error) => {
                    error.is_some_and(|e| BLOCKING.contains(&e)).then_some(true)
                }
            })
            .unwrap_or(false)
    }

    pub fn finish(&mut self, done: Done) {
        self.jobs.retain(|j| j.request != done.request);
        let device = done.device.clone();
        self.done.push(done);
        let count = self.done.iter().filter(|d| d.device == device).count();
        if count > KEPT_PER_DEVICE
            && let Some(oldest) = self.done.iter().position(|d| d.device == device)
        {
            self.done.remove(oldest);
        }
    }
}

#[derive(Debug)]
pub struct LoaderJournal {
    path: PathBuf,
    entries: Entries,
}

impl LoaderJournal {
    pub fn open(state: &Path) -> Result<LoaderJournal, JournalError> {
        let path = state.join(FILE);
        let entries = match fs::read_to_string(&path) {
            Ok(text) => Entries::parse(&text).ok_or(JournalError::Corrupt)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Entries::default(),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(JournalError::Corrupt),
            Err(e) => return Err(e.into()),
        };
        Ok(LoaderJournal { path, entries })
    }

    pub fn entries(&self) -> &Entries {
        &self.entries
    }

    pub fn update(&mut self, change: impl FnOnce(&mut Entries)) -> Result<(), JournalError> {
        let mut next = self.entries.clone();
        change(&mut next);
        if next != self.entries {
            files::replace(&self.path, next.format().as_bytes())?;
            self.entries = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(n: usize, op: Op, error: Option<&str>) -> Done {
        Done {
            device: "one".to_owned(),
            request: format!("{n:032x}"),
            op,
            version: "2026.10-7".to_owned(),
            error: error.map(str::to_owned),
        }
    }

    fn job(sent: Option<Sent>) -> Job {
        Job {
            device: "one".to_owned(),
            key: [1; 32],
            request: format!("{:032x}", 99),
            version: "2026.10-7".to_owned(),
            id: [2; 32],
            sent,
        }
    }

    #[test]
    fn jobs_and_results_survive_the_file_and_damage_is_refused() {
        let sent = Sent {
            slot: Slot::B,
            from: [3; 16],
            id: [4; 32],
        };
        for sent in [None, Some(sent)] {
            let mut entries = Entries::default();
            entries.jobs.push(job(sent));
            entries.finish(done(1, Op::Install, Some("trial_failed")));
            entries.finish(done(2, Op::AllowRetry, None));
            let text = entries.format();
            assert_eq!(Entries::parse(&text), Some(entries));
            for damaged in [
                text.replace("journal 1", "journal 2"),
                text.replace(&hex(&[2; 32]), &hex(&[2; 31])),
                text.replace(" one ", " o/e "),
                text.replace("uboot-install", "install"),
                text.trim_end().to_owned(),
                format!("{text}\n"),
                String::new(),
            ] {
                assert_eq!(Entries::parse(&damaged), None, "{damaged}");
            }
        }
        let twice = Entries {
            jobs: vec![job(None), job(None)],
            done: Vec::new(),
        };
        assert_eq!(Entries::parse(&twice.format()), None);
    }

    #[test]
    fn a_failed_trial_blocks_its_build_until_a_retry_is_allowed() {
        let mut entries = Entries::default();
        let blocked = |e: &Entries| e.blocked("2026.10-7");
        assert!(!blocked(&entries));
        entries.finish(done(1, Op::Install, Some("device_silent")));
        assert!(!blocked(&entries));
        entries.finish(done(2, Op::Install, Some("trial_failed")));
        assert!(blocked(&entries));
        entries.finish(done(3, Op::Install, Some("device_silent")));
        assert!(blocked(&entries));
        assert!(!entries.blocked("2026.10-8"));
        entries.finish(done(4, Op::AllowRetry, None));
        assert!(!blocked(&entries));
        entries.finish(done(5, Op::Install, Some("sync_failed")));
        assert!(!blocked(&entries));
        entries.finish(done(6, Op::Install, Some("trial_unknown")));
        assert!(blocked(&entries));
    }

    #[test]
    fn the_file_appears_with_the_first_entry_and_old_results_are_dropped() {
        let dir = std::env::temp_dir().join(format!("uboot-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let mut journal = LoaderJournal::open(&dir).unwrap();
        journal.update(|_| {}).unwrap();
        assert!(!dir.join(FILE).exists());
        for n in 0..KEPT_PER_DEVICE + 3 {
            journal
                .update(|e| e.finish(done(n, Op::Install, None)))
                .unwrap();
        }
        let again = LoaderJournal::open(&dir).unwrap();
        assert_eq!(again.entries(), journal.entries());
        assert_eq!(again.entries().done.len(), KEPT_PER_DEVICE);
        assert_eq!(again.entries().done[0].request, format!("{:032x}", 3));
        fs::write(dir.join(FILE), b"\xff\n").unwrap();
        assert!(matches!(
            LoaderJournal::open(&dir),
            Err(JournalError::Corrupt)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
