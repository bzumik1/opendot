use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bootctl::confirm::DeviceKey;
use bootctl::identity::{BuildIdentity, SystemId, hex, unhex};

use crate::files::{self, is_name, is_request};

pub const IDLE_HEADER: &str = "opendot-ota-journal 2";
pub const OPEN_HEADER: &str = "opendot-ota-journal 3";
pub const KEPT_PER_DEVICE: usize = 64;
const NONE: &str = "-";
const SENT: &str = "sent";
const JOB: &str = "job";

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
    pub key: DeviceKey,
    pub request: String,
    pub op: Op,
    pub version: String,
    pub build: BuildIdentity,
    pub attempts_before: usize,
    pub from: Option<(String, BuildIdentity)>,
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
    Unbound,
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Io(e) => write!(f, "journal: {e}"),
            JournalError::Corrupt => write!(f, "journal: damaged"),
            JournalError::Unbound => write!(
                f,
                "journal: format 2 holds an open job that was accepted without its device and build binding, finish that job under the controller that wrote it with the original registry before starting this one"
            ),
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

fn identity_text(build: &BuildIdentity) -> String {
    format!(
        "{} {} {}",
        hex(&build.fit_sha256),
        build.system.bytes,
        hex(&build.system.sha256)
    )
}

fn identity_of(fields: &[&str]) -> Option<BuildIdentity> {
    let [fit, bytes, system] = fields else {
        return None;
    };
    Some(BuildIdentity {
        fit_sha256: unhex(fit)?,
        system: SystemId {
            bytes: bytes.parse().ok()?,
            sha256: unhex(system)?,
        },
    })
}

fn job_text(j: &Job) -> String {
    let mut line = format!(
        "{JOB} {} {} {} {} {} {} {} {} {}",
        j.device,
        j.request,
        j.op.name(),
        j.version,
        j.attempts_before,
        j.from
            .as_ref()
            .map_or(NONE, |(version, _)| version.as_str()),
        if j.sent { SENT } else { NONE },
        hex(&j.key),
        identity_text(&j.build)
    );
    if let Some((_, build)) = &j.from {
        line.push(' ');
        line.push_str(&identity_text(build));
    }
    line
}

impl Entries {
    fn header(&self) -> &'static str {
        if self.jobs.is_empty() {
            IDLE_HEADER
        } else {
            OPEN_HEADER
        }
    }

    fn format(&self) -> String {
        let mut out = format!("{}\n", self.header());
        for (device, version) in &self.previous {
            out.push_str(&format!("previous {device} {version}\n"));
        }
        for j in &self.jobs {
            out.push_str(&job_text(j));
            out.push('\n');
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
            [
                "job",
                device,
                request,
                op,
                version,
                before,
                from,
                sent,
                key,
                fit,
                bytes,
                system,
                ref source @ ..,
            ] => {
                let op = Op::from_name(op).filter(|o| o.is_update())?;
                if self.jobs.iter().any(|j| j.device == device) {
                    return None;
                }
                let from = match (from, source) {
                    (NONE, []) => None,
                    (version, [_, _, _]) => Some((name(version)?, identity_of(source)?)),
                    _ => return None,
                };
                self.jobs.push(Job {
                    device: name(device)?,
                    key: unhex(key)?,
                    request: name(request).filter(|r| is_request(r))?,
                    op,
                    version: name(version)?,
                    build: identity_of(&[fit, bytes, system])?,
                    attempts_before: before.parse().ok()?,
                    from,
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
        lines.next()?;
        let mut entries = Entries::default();
        for line in lines {
            entries.add(line)?;
        }
        (entries.format() == text).then_some(entries)
    }

    fn read(text: &str) -> Result<Entries, JournalError> {
        let idle = text
            .strip_prefix(IDLE_HEADER)
            .and_then(|t| t.strip_prefix('\n'));
        if idle.is_some_and(|rest| rest.lines().any(|l| l.split(' ').next() == Some(JOB))) {
            return Err(JournalError::Unbound);
        }
        Entries::parse(text).ok_or(JournalError::Corrupt)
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
            entries: Entries::read(&text)?,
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
    use std::env;
    use std::process;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    const IDLE: &str = "opendot-ota-journal 2\n";
    const OPEN: &str = "opendot-ota-journal 3\n";

    fn done(n: usize, device: &str) -> Done {
        Done {
            device: device.to_owned(),
            request: format!("{n:032x}"),
            op: Op::Install,
            version: "1.0".to_owned(),
            error: (n % 2 == 1).then(|| "trial_failed".to_owned()),
        }
    }

    fn identity(fit: u8, bytes: u32, system: u8) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: [fit; 32],
            system: SystemId {
                bytes,
                sha256: [system; 32],
            },
        }
    }

    fn target_text() -> String {
        format!(
            "{} {} 8192 {}",
            hex(&[0xab; 32]),
            hex(&[0xcd; 32]),
            hex(&[0xef; 32])
        )
    }

    fn source_text() -> String {
        format!("{} 4096 {}", hex(&[0x11; 32]), hex(&[0x22; 32]))
    }

    fn job(device: &str, n: usize) -> Job {
        Job {
            device: device.into(),
            key: [0xab; 32],
            request: format!("{n:032x}"),
            op: Op::Rollback,
            version: "0.9".into(),
            build: identity(0xcd, 8192, 0xef),
            attempts_before: 3,
            from: Some(("1.0".into(), identity(0x11, 4096, 0x22))),
            sent: true,
        }
    }

    fn closing(job: &Job) -> Done {
        Done {
            device: job.device.clone(),
            request: job.request.clone(),
            op: job.op,
            version: job.version.clone(),
            error: None,
        }
    }

    fn open_entries() -> Entries {
        let mut e = Entries::default();
        e.previous.insert("one".into(), "0.9".into());
        e.jobs.push(job("one", 7));
        e.finish(done(1, "one"));
        e.finish(done(2, "two"));
        e
    }

    fn two_open() -> Entries {
        let mut e = open_entries();
        e.previous.insert("two".into(), "0.8".into());
        e.jobs.push(job("two", 8));
        e
    }

    fn unbound_job() -> String {
        format!("job one {:032x} rollback 0.9 3 1.0 sent\n", 7)
    }

    fn scratch() -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "ota-journal-{}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn entries_survive_the_file_and_damage_is_refused() {
        let e = open_entries();
        let text = e.format();
        assert_eq!(Entries::parse(&text), Some(e));
        assert_eq!(Entries::parse(&text[..text.len() - 1]), None);
        assert_eq!(Entries::parse(&text.replace("rollback", "abandon")), None);
        assert_eq!(Entries::parse(&text.replace(" 3 ", " 03 ")), None);
        assert_eq!(Entries::parse(""), None);
    }

    #[test]
    fn an_open_job_keeps_its_key_target_and_source_in_the_file() {
        let text = open_entries().format();
        let line = format!(
            "job one {:032x} rollback 0.9 3 1.0 sent {} {}\n",
            7,
            target_text(),
            source_text()
        );
        assert!(text.starts_with(OPEN));
        assert!(text.contains(&line));
    }

    #[test]
    fn a_job_without_a_known_source_ends_after_the_target() {
        let mut e = open_entries();
        e.jobs[0].from = None;
        let text = e.format();
        let line = format!(
            "job one {:032x} rollback 0.9 3 - sent {}\n",
            7,
            target_text()
        );
        assert!(text.contains(&line));
        assert_eq!(Entries::read(&text).unwrap(), e);
    }

    #[test]
    fn a_missing_or_damaged_binding_is_refused() {
        let text = open_entries().format();
        let key = hex(&[0xab; 32]);
        let fit = hex(&[0xcd; 32]);
        let system = hex(&[0xef; 32]);
        let origin_fit = hex(&[0x11; 32]);
        let origin_system = hex(&[0x22; 32]);
        let (target, origin) = (target_text(), source_text());
        let whole = format!("{target} {origin}");
        let kept = format!(" 3 1.0 sent {target} {origin}");
        let unlisted = format!(" 3 - sent {target} {origin}");
        let lone = format!(" 3 1.0 sent {target}");
        for damaged in [
            text.replace(&format!(" {whole}"), ""),
            text.replace(&format!(" {origin}"), ""),
            text.replace(&format!(" {origin}"), &format!(" {origin_fit} 4096")),
            text.replace(&format!(" {origin}"), &format!(" {origin} {origin_fit}")),
            text.replace(&kept, &unlisted),
            text.replace(&kept, &lone),
            text.replace(&target, &format!("{fit} 8192 {system}")),
            text.replace(&target, &format!("{key} {fit} 8192")),
            text.replace(&whole, ""),
            text.replace(&key, &key[..62]),
            text.replace(&key, &key.to_uppercase()),
            text.replace(&system, &system[2..]),
            text.replace(&origin_system, &origin_system[2..]),
            text.replace(&origin_fit, &origin_fit.replace('1', "g")),
            text.replace(&fit, &fit.replace('c', "g")),
            text.replace(" 8192 ", " 08192 "),
            text.replace(" 8192 ", " +8192 "),
            text.replace(" 8192 ", " x "),
            text.replace(" 4096 ", " 04096 "),
            text.replace(" 4096 ", " +4096 "),
            text.replace(" 4096 ", " -1 "),
            text[..text.find(&origin).unwrap() + 40].to_owned(),
            text[..text.find(&origin).unwrap() + 40].to_owned() + "\n",
        ] {
            assert_ne!(damaged, text);
            assert_eq!(Entries::parse(&damaged), None, "{damaged}");
            assert!(matches!(
                Entries::read(&damaged),
                Err(JournalError::Corrupt)
            ));
        }
    }

    #[test]
    fn the_header_follows_the_open_jobs() {
        let open = open_entries();
        assert!(open.format().starts_with(OPEN));
        let mut idle = open.clone();
        idle.jobs.clear();
        let text = idle.format();
        assert!(text.starts_with(IDLE));
        assert_eq!(Entries::parse(&text), Some(idle));
        assert_eq!(Entries::default().format(), IDLE);
        assert_eq!(
            Entries::parse(&open.format().replacen("journal 3", "journal 2", 1)),
            None
        );
        assert_eq!(
            Entries::parse(&text.replacen("journal 2", "journal 3", 1)),
            None
        );
        assert!(matches!(
            Entries::read(&text.replacen("journal 2", "journal 3", 1)),
            Err(JournalError::Corrupt)
        ));
    }

    #[test]
    fn a_version_2_file_without_job_lines_is_the_current_idle_format() {
        let old = format!(
            "{IDLE}previous one 0.9\ndone one {:032x} install 1.0 trial_failed\ndone two {:032x} install 1.0 -\n",
            1, 2
        );
        let mut e = Entries::default();
        e.previous.insert("one".into(), "0.9".into());
        e.finish(done(1, "one"));
        e.finish(done(2, "two"));
        assert_eq!(Entries::read(&old).unwrap(), e);
        assert_eq!(e.format(), old);
    }

    #[test]
    fn a_version_2_job_line_is_unbound_before_it_is_parsed() {
        let body = open_entries().format();
        let lines = body.split_once('\n').unwrap().1;
        for text in [
            format!("{IDLE}previous one 0.9\n{}", unbound_job()),
            format!("{IDLE}{}garbage\n", unbound_job()),
            format!("{IDLE}job\n"),
            format!("{IDLE}job one\nprevious"),
            format!("{IDLE}{lines}"),
            body.replacen("journal 3", "journal 2", 1),
        ] {
            assert!(
                matches!(Entries::read(&text), Err(JournalError::Unbound)),
                "{text}"
            );
        }
        for text in [
            IDLE[..IDLE.len() - 1].to_owned(),
            format!("{IDLE}previous one 0.9"),
            format!("{IDLE}jobs\n"),
            "opendot-ota-journal 1\n".to_owned(),
            format!("opendot-ota-journal 1\n{}", unbound_job()),
            "opendot-ota-journal 4\n".to_owned(),
            OPEN.to_owned(),
            format!("{OPEN}{}", unbound_job()),
            String::new(),
        ] {
            assert!(
                matches!(Entries::read(&text), Err(JournalError::Corrupt)),
                "{text}"
            );
        }
    }

    #[test]
    fn version_3_lasts_until_the_last_open_job_finishes() {
        let mut e = two_open();
        let (one, two) = (closing(&e.jobs[0]), closing(&e.jobs[1]));
        let both = e.format();
        assert!(both.starts_with(OPEN));
        assert_eq!(both.matches("\njob ").count(), 2);
        assert_eq!(Entries::read(&both).unwrap(), e);
        e.finish(one.clone());
        let middle = e.format();
        assert!(middle.starts_with(OPEN));
        assert_eq!(middle.matches("\njob ").count(), 1);
        assert!(middle.contains(&format!("\njob two {:032x} ", 8)));
        assert_eq!(Entries::read(&middle).unwrap(), e);
        e.finish(two.clone());
        let last = e.format();
        assert!(last.starts_with(IDLE));
        assert!(!last.contains("job "));
        assert_eq!(Entries::read(&last).unwrap(), e);
        assert_eq!(e.previous["one"], "0.9");
        assert_eq!(e.previous["two"], "0.8");
        let requests: Vec<&str> = e.done.iter().map(|d| d.request.as_str()).collect();
        let expected = [
            format!("{:032x}", 1),
            format!("{:032x}", 2),
            one.request.clone(),
            two.request.clone(),
        ];
        assert_eq!(requests, expected);
    }

    #[test]
    fn the_file_follows_the_open_jobs_and_keeps_results_and_previous() {
        let dir = scratch();
        let path = dir.join("journal");
        Journal::create(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), IDLE);
        let mut journal = Journal::open(&path).unwrap();
        let (one, two) = (job("one", 7), job("two", 8));
        journal
            .update(|e| {
                e.previous.insert("one".into(), "0.9".into());
                e.previous.insert("two".into(), "0.8".into());
            })
            .unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with(IDLE));
        journal.update(|e| e.jobs.push(one.clone())).unwrap();
        journal.update(|e| e.jobs.push(two.clone())).unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with(OPEN));
        assert_eq!(Journal::open(&path).unwrap().entries(), journal.entries());
        journal.update(|e| e.finish(closing(&one))).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(OPEN));
        assert_eq!(text.matches("\njob ").count(), 1);
        assert_eq!(Journal::open(&path).unwrap().entries(), journal.entries());
        journal.update(|e| e.finish(closing(&two))).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(IDLE));
        assert!(!text.contains("job "));
        let reopened = Journal::open(&path).unwrap();
        assert_eq!(reopened.entries(), journal.entries());
        assert_eq!(reopened.entries().done.len(), 2);
        assert_eq!(reopened.entries().previous.len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_version_2_file_with_an_open_job_is_refused_and_left_alone() {
        let dir = scratch();
        let path = dir.join("journal");
        let old = format!("{IDLE}previous one 0.9\n{}", unbound_job());
        fs::write(&path, &old).unwrap();
        assert!(matches!(Journal::open(&path), Err(JournalError::Unbound)));
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        fs::remove_dir_all(dir).unwrap();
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
