use core::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::confirm::fresh_nonce;
use crate::identity::{BootId, RunningSystem, hex, lines, parse_uuid};
use crate::slot::Slot;

pub const SUPERVISOR_FILE: &str = "/run/opendot/supervisor";
pub const UPTIME_FILE: &str = "/proc/uptime";
pub const TRIAL_DEADLINE: Duration = Duration::from_secs(300);
pub const COMMIT_DEADLINE: Duration = Duration::from_secs(900);
pub const COMMIT_RESERVE: Duration = Duration::from_secs(60);
pub const MAX_REPORT_AGE: Duration = Duration::from_secs(15);
pub const LIVE_TIMEOUT: Duration = Duration::from_secs(8);

const MAX_FILE_BYTES: u64 = 4096;
const MAX_SECOND_DIGITS: usize = 10;

#[derive(Debug)]
pub enum SupervisorError {
    NoReport,
    Malformed,
    MalformedUptime,
    FromTheFuture,
    Io(PathBuf, io::Error),
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SupervisorError::Io(path, e) => write!(f, "{}: {e}", path.display()),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for SupervisorError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupervisorCheck {
    Slot,
    Trial,
    Stale,
    NotAlive,
    NoNetwork,
    NotFeeding,
    KeepaliveFailed,
    KeepaliveFailedEarlier,
    Deadline,
    Expired,
    NotConfirmed,
    ConfirmedTooLate,
    TooLittleTime,
    NotSettled,
    NoClock,
    ClockWentBack,
    NoRandomness,
    Unreachable,
    NoReply,
    LateReply,
    OldReply,
    MalformedReply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub monotonic: Instant,
    pub uptime: Duration,
}

impl Moment {
    pub fn elapsed_since(&self, earlier: &Moment) -> Result<Duration, SupervisorCheck> {
        let monotonic = self
            .monotonic
            .checked_duration_since(earlier.monotonic)
            .ok_or(SupervisorCheck::ClockWentBack)?;
        let uptime = self
            .uptime
            .checked_sub(earlier.uptime)
            .ok_or(SupervisorCheck::ClockWentBack)?;
        Ok(monotonic.max(uptime))
    }
}

pub trait SupervisorLink {
    fn now(&mut self) -> Result<Moment, SupervisorCheck>;
    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck>;
    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keepalive {
    NotSent,
    Accepted,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupervisorReport {
    boot_id: BootId,
    slot: Slot,
    trial: bool,
    checked: Duration,
    alive: bool,
    network: bool,
    feed: bool,
    keepalive: Keepalive,
    keepalive_failures: u32,
    fed: Option<Duration>,
    deadline: Duration,
    confirmed: Option<Duration>,
    commit_deadline: Option<Duration>,
    committed: Option<Duration>,
    expired: bool,
    age: Duration,
    read_at: Instant,
}

impl SupervisorReport {
    pub fn from_parts(
        report: &str,
        uptime: &str,
        read_at: Instant,
    ) -> Result<SupervisorReport, SupervisorError> {
        let uptime = parse_uptime(uptime).ok_or(SupervisorError::MalformedUptime)?;
        SupervisorReport::at(report, uptime, read_at)
    }

    fn at(
        report: &str,
        uptime: Duration,
        read_at: Instant,
    ) -> Result<SupervisorReport, SupervisorError> {
        let mut report = parse(report, read_at).ok_or(SupervisorError::Malformed)?;
        if [report.fed, report.confirmed, report.committed]
            .iter()
            .any(|t| *t > Some(uptime))
        {
            return Err(SupervisorError::FromTheFuture);
        }
        report.age = uptime
            .checked_sub(report.checked)
            .ok_or(SupervisorError::FromTheFuture)?;
        Ok(report)
    }

    pub fn read_from(
        report_file: &Path,
        uptime_file: &Path,
    ) -> Result<SupervisorReport, SupervisorError> {
        let read_at = Instant::now();
        let report = match read_text(report_file) {
            Err(SupervisorError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound => {
                return Err(SupervisorError::NoReport);
            }
            other => other?,
        };
        SupervisorReport::from_parts(&report, &read_text(uptime_file)?, read_at)
    }

    pub fn read() -> Result<SupervisorReport, SupervisorError> {
        SupervisorReport::read_from(Path::new(SUPERVISOR_FILE), Path::new(UPTIME_FILE))
    }

    pub fn boot_id(&self) -> &BootId {
        &self.boot_id
    }

    pub fn alive(&self) -> bool {
        self.alive
    }

    pub fn network(&self) -> bool {
        self.network
    }

    pub fn feed(&self) -> bool {
        self.feed
    }

    pub fn keepalive(&self) -> Keepalive {
        self.keepalive
    }

    pub fn keepalive_failures(&self) -> u32 {
        self.keepalive_failures
    }

    pub fn checked(&self) -> Duration {
        self.checked
    }

    pub fn fed(&self) -> Option<Duration> {
        self.fed
    }

    pub fn confirmed(&self) -> Option<Duration> {
        self.confirmed
    }

    pub fn commit_deadline(&self) -> Option<Duration> {
        self.commit_deadline
    }

    pub fn committed(&self) -> Option<Duration> {
        self.committed
    }

    pub fn expired(&self) -> bool {
        self.expired
    }

    fn age_at(&self, now: Instant) -> Result<Duration, SupervisorCheck> {
        let since = now
            .checked_duration_since(self.read_at)
            .ok_or(SupervisorCheck::ClockWentBack)?;
        self.age.checked_add(since).ok_or(SupervisorCheck::Stale)
    }

    pub(crate) fn check_health(
        &self,
        running: &RunningSystem,
        now: Instant,
    ) -> Result<(), SupervisorCheck> {
        use SupervisorCheck as C;
        let boot = running.boot();
        let age = self.age_at(now)?;
        refuse_unless(self.slot == boot.slot, C::Slot)?;
        refuse_unless(self.trial == boot.trial, C::Trial)?;
        refuse_unless(age <= MAX_REPORT_AGE, C::Stale)?;
        refuse_unless(self.alive, C::NotAlive)?;
        refuse_unless(self.network, C::NoNetwork)?;
        match self.keepalive {
            Keepalive::NotSent => Err(C::NotFeeding),
            Keepalive::Failed => Err(C::KeepaliveFailed),
            Keepalive::Accepted => Ok(()),
        }
    }

    pub fn allows_reach(&self, running: &RunningSystem, now: Moment) -> bool {
        let read = Moment {
            monotonic: self.read_at,
            uptime: self.checked + self.age,
        };
        let Ok(elapsed) = now.elapsed_since(&read) else {
            return false;
        };
        let Some(age) = self
            .age
            .checked_add(elapsed)
            .filter(|age| *age <= MAX_REPORT_AGE)
        else {
            return false;
        };
        let uptime = self.checked + age;
        running.boot().reason == crate::BootReason::Trial
            && self.boot_id() == running.boot_id()
            && self.check_health(running, now.monotonic).is_ok()
            && self.check_trial_state().is_ok()
            && self.committed.is_none()
            && uptime < COMMIT_DEADLINE
            && self.confirmed.unwrap_or(uptime) < TRIAL_DEADLINE
    }

    fn check_trial_state(&self) -> Result<(), SupervisorCheck> {
        use SupervisorCheck as C;
        refuse_unless(self.keepalive_failures == 0, C::KeepaliveFailedEarlier)?;
        refuse_unless(self.deadline == TRIAL_DEADLINE, C::Deadline)?;
        refuse_unless(self.commit_deadline == Some(COMMIT_DEADLINE), C::Deadline)?;
        refuse_unless(!self.expired, C::Expired)
    }

    pub(crate) fn check_trial(&self, now: Instant) -> Result<(), SupervisorCheck> {
        use SupervisorCheck as C;
        self.check_trial_state()?;
        let confirmed = self.confirmed.ok_or(C::NotConfirmed)?;
        refuse_unless(confirmed < TRIAL_DEADLINE, C::ConfirmedTooLate)?;
        let uptime = self.checked + self.age_at(now)?;
        refuse_unless(uptime + COMMIT_RESERVE <= COMMIT_DEADLINE, C::TooLittleTime)
    }
}

pub(crate) fn live_report(
    link: &mut dyn SupervisorLink,
) -> Result<(SupervisorReport, Moment, Moment), SupervisorCheck> {
    exchange(link, "check")
}

pub(crate) fn settle(
    link: &mut dyn SupervisorLink,
    boot_id: &BootId,
) -> Result<(), SupervisorCheck> {
    let (report, _, _) = exchange(link, "committed")?;
    let settled = report.boot_id == *boot_id && report.committed.is_some();
    refuse_unless(settled, SupervisorCheck::NotSettled)
}

fn exchange(
    link: &mut dyn SupervisorLink,
    request: &str,
) -> Result<(SupervisorReport, Moment, Moment), SupervisorCheck> {
    use SupervisorCheck as C;
    let nonce = hex(&fresh_nonce().map_err(|_| C::NoRandomness)?);
    let sent = link.now()?;
    link.ask(&format!("{request} {nonce}"))?;
    let reply = link.answer(LIVE_TIMEOUT)?;
    let now = link.now()?;
    refuse_unless(now.elapsed_since(&sent)? <= LIVE_TIMEOUT, C::LateReply)?;
    let (answered, text) = reply
        .strip_prefix("reply ")
        .and_then(|r| r.split_once('\n'))
        .ok_or(C::MalformedReply)?;
    refuse_unless(answered == nonce, C::OldReply)?;
    let report =
        SupervisorReport::at(text, now.uptime, now.monotonic).map_err(|_| C::MalformedReply)?;
    refuse_unless(report.checked >= sent.uptime, C::OldReply)?;
    Ok((report, sent, now))
}

fn refuse_unless(ok: bool, check: SupervisorCheck) -> Result<(), SupervisorCheck> {
    if ok { Ok(()) } else { Err(check) }
}

fn read_text(path: &Path) -> Result<String, SupervisorError> {
    let io = |e| SupervisorError::Io(path.to_owned(), e);
    if !fs::symlink_metadata(path).map_err(io)?.is_file() {
        return Err(io(io::Error::from(io::ErrorKind::InvalidInput)));
    }
    let mut data = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut data)
        .map_err(io)?;
    String::from_utf8(data).map_err(|_| io(io::Error::from(io::ErrorKind::InvalidData)))
}

fn number(text: &str, max_digits: usize) -> Option<u64> {
    if text.is_empty()
        || text.len() > max_digits
        || (text.len() > 1 && text.starts_with('0'))
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

fn moment(text: &str) -> Option<Duration> {
    let (seconds, centis) = text.split_once('.')?;
    if centis.len() != 2 || !centis.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = number(seconds, MAX_SECOND_DIGITS)?;
    let centis: u64 = centis.parse().ok()?;
    Some(Duration::from_secs(seconds) + Duration::from_millis(centis * 10))
}

pub(crate) fn parse_uptime(text: &str) -> Option<Duration> {
    text.split_once(' ').and_then(|(up, _)| moment(up))
}

fn moment_or_never(text: &str) -> Option<Option<Duration>> {
    match text {
        "never" => Some(None),
        text => moment(text).map(Some),
    }
}

fn flag(text: &str) -> Option<bool> {
    match text {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn parse(text: &str, read_at: Instant) -> Option<SupervisorReport> {
    let [
        format,
        boot_id,
        slot,
        trial,
        checked,
        alive,
        network,
        feed,
        keepalive,
        failures,
        fed,
        deadline,
        confirmed,
        commit_deadline,
        committed,
        expired,
        end,
    ] = lines(text)?;
    if format != "format 2" || end != "end" {
        return None;
    }
    let report = SupervisorReport {
        boot_id: boot_id.strip_prefix("boot-id ").and_then(parse_uuid)?,
        slot: slot.strip_prefix("slot ").and_then(Slot::from_letter)?,
        trial: trial.strip_prefix("trial ").and_then(flag)?,
        checked: checked.strip_prefix("checked ").and_then(moment)?,
        alive: alive.strip_prefix("alive ").and_then(flag)?,
        network: network.strip_prefix("network ").and_then(flag)?,
        feed: feed.strip_prefix("feed ").and_then(flag)?,
        keepalive: match keepalive.strip_prefix("keepalive ")? {
            "none" => Keepalive::NotSent,
            "ok" => Keepalive::Accepted,
            "failed" => Keepalive::Failed,
            _ => return None,
        },
        keepalive_failures: number(failures.strip_prefix("keepalive-failures ")?, 10)?
            .try_into()
            .ok()?,
        fed: fed.strip_prefix("fed ").and_then(moment_or_never)?,
        deadline: Duration::from_secs(number(deadline.strip_prefix("deadline ")?, 5)?),
        confirmed: confirmed
            .strip_prefix("confirmed ")
            .and_then(moment_or_never)?,
        commit_deadline: match commit_deadline.strip_prefix("commit-deadline ")? {
            "none" => None,
            seconds => Some(Duration::from_secs(number(seconds, 5)?)),
        },
        committed: committed
            .strip_prefix("committed ")
            .and_then(moment_or_never)?,
        expired: expired.strip_prefix("expired ").and_then(flag)?,
        age: Duration::ZERO,
        read_at,
    };
    consistent(&report).then_some(report)
}

fn consistent(r: &SupervisorReport) -> bool {
    let sent = r.keepalive != Keepalive::NotSent;
    let accepted = r.keepalive == Keepalive::Accepted;
    let fed_now = r.fed.is_some_and(|t| t >= r.checked);
    r.feed == sent
        && (!accepted || fed_now)
        && (r.keepalive != Keepalive::Failed || r.keepalive_failures > 0)
        && (r.alive || !r.network)
        && !(r.expired && (r.feed || r.committed.is_some()))
        && !(r.expired && r.confirmed.is_some() && r.commit_deadline.is_none())
        && (r.trial || (!r.expired && r.confirmed.is_none() && r.commit_deadline.is_none()))
        && (r.committed.is_none() || (r.commit_deadline.is_some() && r.committed >= r.confirmed))
        && (r.committed.is_none() || r.confirmed.is_some())
}
