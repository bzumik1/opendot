use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::files::{self, is_name, is_request};

pub const HEADER: &str = "opendot-ota-journal 2";
pub const KEPT_PER_DEVICE: usize = 64;
const NONE: &str = "-";
const SENT: &str = "sent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Install,
    Rollback,
    Abandon,
    AllowRetry,
}

impl Op {
    pub const ALL: [Op; 4] = [Op::Install, Op::Rollback, Op::Abandon, Op::AllowRetry];

    pub fn name(self) -> &'static str {
        match self {
            Op::Install => "install",
            Op::Rollback => "rollback",
            Op::Abandon => "abandon",
            Op::AllowRetry => "allow-retry",
        }
    }

    pub fn from_name(name: &str) -> Option<Op> {
        Op::ALL.into_iter().find(|o| o.name() == name)
    }

    pub fn is_update(self) -> bool {
        matches!(self, Op::Install | Op::Rollback)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub device: String,
    pub request: String,
    pub op: Op,
    pub version: String,
    pub attempts_before: usize,
    pub from: Option<String>,
    pub sent: bool,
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
    pub previous: BTreeMap<String, String>,
    pub jobs: Vec<Job>,
    pub done: Vec<Done>,
}

#[derive(Debug)]
pub enum JournalError {
    Io(io::Error),
    Corrupt,
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Io(e) => write!(f, "journal: {e}"),
            JournalError::Corrupt => write!(f, "journal: damaged"),
        }
    }
}

impl std::error::Error for JournalError {}

impl From<io::Error> for JournalError {
    fn from(e: io::Error) -> Self {
        JournalError::Io(e)
    }
}

fn name(text: &str) -> Option<String> {
    is_name(text).then(|| text.to_owned())
}

impl Entries {
    fn format(&self) -> String {
        let mut out = format!("{HEADER}\n");
        for (device, version) in &self.previous {
            out.push_str(&format!("previous {device} {version}\n"));
        }
        for j in &self.jobs {
            out.push_str(&format!(
                "job {} {} {} {} {} {} {}\n",
                j.device,
                j.request,
                j.op.name(),
                j.version,
                j.attempts_before,
                j.from.as_deref().unwrap_or(NONE),
                if j.sent { SENT } else { NONE }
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
            ["previous", device, version] => {
                self.previous.insert(name(device)?, name(version)?);
            }
            ["job", device, request, op, version, before, from, sent] => {
                let op = Op::from_name(op).filter(|o| o.is_update())?;
                if self.jobs.iter().any(|j| j.device == device) {
                    return None;
                }
                self.jobs.push(Job {
                    device: name(device)?,
                    request: name(request).filter(|r| is_request(r))?,
                    op,
                    version: name(version)?,
                    attempts_before: before.parse().ok()?,
                    from: match from {
                        NONE => None,
                        v => Some(name(v)?),
                    },
                    sent: match sent {
                        NONE => false,
                        SENT => true,
                        _ => return None,
                    },
                });
            }
            ["done", device, request, op, version, error] => {
                self.done.push(Done {
                    device: name(device)?,
                    request: name(request).filter(|r| is_request(r))?,
                    op: Op::from_name(op)?,
                    version: name(version)?,
                    error: match error {
                        NONE => None,
                        e => Some(e.to_owned()),
                    },
                });
            }
            _ => return None,
        }
        Some(())
    }

    fn parse(text: &str) -> Option<Entries> {
        let mut lines = text.strip_suffix('\n')?.split('\n');
        if lines.next()? != HEADER {
            return None;
        }
        let mut entries = Entries::default();
        for line in lines {
            entries.add(line)?;
        }
        (entries.format() == text).then_some(entries)
    }

    pub fn job(&self, device: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.device == device)
    }

    pub fn finish(&mut self, done: Done) {
        self.jobs.retain(|j| j.request != done.request);
        let device = done.device.clone();
        self.done.push(done);
        let mut surplus = self
            .done
            .iter()
            .filter(|d| d.device == device)
            .count()
            .saturating_sub(KEPT_PER_DEVICE);
        self.done.retain(|d| {
            let drop = surplus > 0 && d.device == device;
            surplus -= usize::from(drop);
            !drop
        });
    }
}

#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    entries: Entries,
}

impl Journal {
    pub fn create(path: &Path) -> Result<(), JournalError> {
        Ok(files::create(path, Entries::default().format().as_bytes())?)
    }

    pub fn open(path: &Path) -> Result<Journal, JournalError> {
        let text = String::from_utf8(fs::read(path)?).map_err(|_| JournalError::Corrupt)?;
        Ok(Journal {
            path: path.to_owned(),
            entries: Entries::parse(&text).ok_or(JournalError::Corrupt)?,
        })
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

    fn done(n: usize, device: &str) -> Done {
        Done {
            device: device.to_owned(),
            request: format!("{n:032x}"),
            op: Op::Install,
            version: "1.0".to_owned(),
            error: (n % 2 == 1).then(|| "trial_failed".to_owned()),
        }
    }

    #[test]
    fn entries_survive_the_file_and_damage_is_refused() {
        let mut e = Entries::default();
        e.previous.insert("one".into(), "0.9".into());
        e.jobs.push(Job {
            device: "one".into(),
            request: format!("{:032x}", 7),
            op: Op::Rollback,
            version: "0.9".into(),
            attempts_before: 3,
            from: Some("1.0".into()),
            sent: true,
        });
        e.finish(done(1, "one"));
        e.finish(done(2, "two"));
        let text = e.format();
        assert_eq!(Entries::parse(&text), Some(e));
        assert_eq!(Entries::parse(&text[..text.len() - 1]), None);
        assert_eq!(Entries::parse(&text.replace("rollback", "abandon")), None);
        assert_eq!(Entries::parse(&text.replace(" 3 ", " 03 ")), None);
        assert_eq!(Entries::parse(""), None);
    }

    #[test]
    fn old_results_are_dropped_for_each_device_separately() {
        let mut e = Entries::default();
        e.finish(done(0, "two"));
        for n in 1..=KEPT_PER_DEVICE + 5 {
            e.finish(done(n, "one"));
        }
        assert_eq!(e.done.len(), KEPT_PER_DEVICE + 1);
        assert_eq!(e.done[0].device, "two");
        assert_eq!(e.done[1].request, format!("{:032x}", 6));
    }
}
