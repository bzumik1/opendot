use core::fmt;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::chosen::BootReason;
use crate::confirm::{
    CONFIRMATION_TTL, DeviceKey, Nonce, SIGNATURE_BYTES, SigningKey, Standing, Statement,
    VerifyingKey, fresh_nonce,
};
use crate::identity::{BootId, BuildIdentity, RunningSystem, SystemId, hex, unhex};
use crate::slot::Slot;
use crate::uboot_ota;

const HEADER: &str = "opendot-trial-ledger 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub device: DeviceKey,
    pub from_boot: BootId,
    pub slot: Slot,
    pub seq: u32,
    pub build: BuildIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Started,
    Committed,
    Failed,
    RetryAllowed,
    NotStarted,
}

impl Outcome {
    const ALL: [Outcome; 5] = [
        Outcome::Started,
        Outcome::Committed,
        Outcome::Failed,
        Outcome::RetryAllowed,
        Outcome::NotStarted,
    ];

    fn name(self) -> &'static str {
        match self {
            Outcome::Started => "started",
            Outcome::Committed => "committed",
            Outcome::Failed => "failed",
            Outcome::RetryAllowed => "retry-allowed",
            Outcome::NotStarted => "not-started",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub order: Order,
    pub outcome: Outcome,
    pub reported_refusal: Option<&'static str>,
}

fn known_refusal(reason: &str) -> Option<&'static str> {
    [
        "trial-pair-unverified",
        "the-slot-holds-another-build",
        "missing-approval",
        "trial-record-mismatch",
        "trial-record-refused",
        "trial-state-changed",
        "another-seq",
        "other",
    ]
    .into_iter()
    .find(|&code| code == reason)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Slot,
    Seq,
    BootReason,
    BootId,
    Build,
    Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recovery {
    pub boot_id: BootId,
    pub slot: Slot,
    pub build: BuildIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub current_seq: Option<u32>,
    pub running: RunningSystem,
    pub committed: bool,
    pub undecided: bool,
}

#[derive(Debug)]
pub enum ControlError {
    Io(io::Error),
    Corrupt,
    Busy,
    Unusable,
    NoRandomness,
    IncompleteBuild,
    AttemptOpen,
    BuildFailed,
    NoAttempt,
    NoQuery,
    QueryExpired,
    BadStatement,
    AnotherNonce,
    Mismatch(Item),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::Io(e) => write!(f, "{e}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for ControlError {}

impl From<io::Error> for ControlError {
    fn from(e: io::Error) -> Self {
        ControlError::Io(e)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Confirm([u8; SIGNATURE_BYTES]),
    NotYet,
    Undecided,
    CommittedNotRunning,
    Committed,
    Failed,
}

#[derive(Debug)]
pub struct Ledger {
    path: PathBuf,
    _lock: File,
    attempts: Vec<Attempt>,
    usable: bool,
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn format_attempt(a: &Attempt) -> String {
    format!(
        "{} {} {} {} {} {} {} {}{}\n",
        a.outcome.name(),
        hex(&a.order.device),
        hex(&a.order.from_boot),
        a.order.slot.letter(),
        a.order.seq,
        hex(&a.order.build.fit_sha256),
        a.order.build.system.bytes,
        hex(&a.order.build.system.sha256),
        a.reported_refusal
            .map_or_else(String::new, |code| format!(" {code}")),
    )
}

fn parse_attempt(line: &str) -> Option<Attempt> {
    let fields: Vec<&str> = line.split(' ').collect();
    let [
        outcome,
        device,
        from_boot,
        slot,
        seq,
        fit,
        bytes,
        sha256,
        ref extra @ ..,
    ] = fields[..]
    else {
        return None;
    };
    let attempt = Attempt {
        outcome: Outcome::ALL.into_iter().find(|o| o.name() == outcome)?,
        reported_refusal: match extra {
            [] => None,
            [code] if outcome == Outcome::NotStarted.name() => Some(known_refusal(code)?),
            _ => return None,
        },
        order: Order {
            device: unhex(device)?,
            from_boot: unhex(from_boot)?,
            slot: Slot::from_letter(slot)?,
            seq: seq.parse().ok()?,
            build: BuildIdentity {
                fit_sha256: unhex(fit)?,
                system: SystemId {
                    bytes: bytes.parse().ok()?,
                    sha256: unhex(sha256)?,
                },
            },
        },
    };
    (format_attempt(&attempt).strip_suffix('\n') == Some(line)).then_some(attempt)
}

fn parse_ledger(text: &str) -> Option<Vec<Attempt>> {
    let mut lines = text.strip_suffix('\n')?.split('\n');
    if lines.next()? != HEADER {
        return None;
    }
    let attempts: Vec<Attempt> = lines.map(parse_attempt).collect::<Option<_>>()?;
    for (i, a) in attempts.iter().enumerate() {
        let superseded = attempts[i + 1..]
            .iter()
            .any(|b| b.order.device == a.order.device);
        if a.outcome == Outcome::Started && superseded {
            return None;
        }
    }
    Some(attempts)
}

impl Ledger {
    pub fn create(path: &Path) -> Result<Ledger, ControlError> {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(beside(path, ".lock"))?
            .sync_all()?;
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        writeln!(file, "{HEADER}")?;
        file.sync_all()?;
        sync_parent(path)?;
        Ledger::open(path)
    }

    pub fn open(path: &Path) -> Result<Ledger, ControlError> {
        let lock = File::open(beside(path, ".lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(ControlError::Busy),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let text = String::from_utf8(fs::read(path)?).map_err(|_| ControlError::Corrupt)?;
        Ok(Ledger {
            path: path.to_owned(),
            _lock: lock,
            attempts: parse_ledger(&text).ok_or(ControlError::Corrupt)?,
            usable: true,
        })
    }

    pub fn attempts(&self) -> &[Attempt] {
        &self.attempts
    }

    fn last(&self, device: &DeviceKey) -> Option<usize> {
        self.attempts
            .iter()
            .rposition(|a| a.order.device == *device)
    }

    fn replace(&mut self, attempts: Vec<Attempt>) -> Result<(), ControlError> {
        if !self.usable {
            return Err(ControlError::Unusable);
        }
        self.usable = false;
        let mut text = format!("{HEADER}\n");
        for a in &attempts {
            text.push_str(&format_attempt(a));
        }
        let new = beside(&self.path, ".new");
        let mut file = File::create(&new)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, &self.path)?;
        sync_parent(&self.path)?;
        self.attempts = attempts;
        self.usable = true;
        Ok(())
    }

    fn set(&mut self, index: usize, outcome: Outcome) -> Result<(), ControlError> {
        if self.attempts[index].outcome == outcome {
            return Ok(());
        }
        let mut attempts = self.attempts.clone();
        attempts[index].outcome = outcome;
        self.replace(attempts)
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    File::open(parent)?.sync_all()
}

#[derive(Debug)]
pub struct Controller {
    key: SigningKey,
    ledger: Ledger,
    queries: BTreeMap<DeviceKey, (Nonce, Instant)>,
}

impl Controller {
    pub fn new(key: SigningKey, ledger: Ledger) -> Controller {
        Controller {
            key,
            ledger,
            queries: BTreeMap::new(),
        }
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub fn confirm_loader(&self, seen: &uboot_ota::Statement) -> [u8; SIGNATURE_BYTES] {
        seen.confirm(&self.key)
    }

    pub fn build_failed(&self, build: &BuildIdentity) -> bool {
        self.ledger
            .attempts
            .iter()
            .any(|a| a.outcome == Outcome::Failed && a.order.build == *build)
    }

    pub fn admissible(
        &self,
        device: &DeviceKey,
        build: &BuildIdentity,
    ) -> Result<(), ControlError> {
        if !build.is_complete() {
            return Err(ControlError::IncompleteBuild);
        }
        if self
            .ledger
            .attempts
            .iter()
            .any(|a| a.outcome == Outcome::Started && a.order.device == *device)
        {
            return Err(ControlError::AttemptOpen);
        }
        if self.build_failed(build) {
            return Err(ControlError::BuildFailed);
        }
        Ok(())
    }

    pub fn begin(&mut self, order: &Order) -> Result<(), ControlError> {
        self.admissible(&order.device, &order.build)?;
        let mut attempts = self.ledger.attempts.clone();
        attempts.push(Attempt {
            order: *order,
            outcome: Outcome::Started,
            reported_refusal: None,
        });
        self.ledger.replace(attempts)
    }

    pub fn record_refusal(
        &mut self,
        order: &Order,
        signed: &[u8],
        now: Instant,
    ) -> Result<(), ControlError> {
        self.record_refusal_with_reason(order, signed, now, None)
    }

    pub fn record_refusal_with_reason(
        &mut self,
        order: &Order,
        signed: &[u8],
        now: Instant,
        reason: Option<&str>,
    ) -> Result<(), ControlError> {
        let index = self
            .ledger
            .last(&order.device)
            .ok_or(ControlError::NoAttempt)?;
        let attempt = self.ledger.attempts[index];
        if attempt.outcome != Outcome::Started || attempt.order != *order {
            return Err(ControlError::NoAttempt);
        }
        let statement = self.answer(&order.device, signed, now)?;
        let running = &statement.running;
        if running.boot_id() != &order.from_boot {
            return Err(ControlError::Mismatch(Item::BootId));
        }
        if running.boot().trial
            || !matches!(
                running.boot().reason,
                BootReason::Normal | BootReason::TrialFailed | BootReason::TrialLoadFailed
            )
        {
            return Err(ControlError::Mismatch(Item::BootReason));
        }
        if running.boot().slot == order.slot || statement.standing != Standing::Committed {
            return Err(ControlError::Mismatch(Item::Slot));
        }
        Self::check_record(&statement, running.boot().slot, running.build(), order.seq)?;
        Self::check_record(&statement, order.slot, &order.build, order.seq)?;
        let mut attempts = self.ledger.attempts.clone();
        attempts[index].outcome = Outcome::NotStarted;
        attempts[index].reported_refusal = reason.map(|r| known_refusal(r).unwrap_or("other"));
        self.ledger.replace(attempts)
    }

    pub fn abandon(&mut self, device: &DeviceKey) -> Result<(), ControlError> {
        let index = self.ledger.last(device).ok_or(ControlError::NoAttempt)?;
        if self.ledger.attempts[index].outcome != Outcome::Started {
            return Err(ControlError::NoAttempt);
        }
        self.ledger.set(index, Outcome::Failed)
    }

    pub fn allow_retry(&mut self, build: &BuildIdentity) -> Result<(), ControlError> {
        let mut attempts = self.ledger.attempts.clone();
        let mut found = false;
        for a in &mut attempts {
            if a.outcome == Outcome::Failed && a.order.build == *build {
                a.outcome = Outcome::RetryAllowed;
                found = true;
            }
        }
        if !found {
            return Err(ControlError::NoAttempt);
        }
        self.ledger.replace(attempts)
    }

    pub fn query(&mut self, device: &DeviceKey, now: Instant) -> Result<Nonce, ControlError> {
        let nonce = fresh_nonce().map_err(|_| ControlError::NoRandomness)?;
        self.queries
            .insert(*device, (nonce, now + CONFIRMATION_TTL));
        Ok(nonce)
    }

    pub(crate) fn cancel_query(&mut self, device: &DeviceKey) {
        self.queries.remove(device);
    }

    pub fn observe(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<Seen, ControlError> {
        let statement = self.answer(device, signed, now)?;
        Ok(Self::seen(&statement))
    }

    pub(crate) fn seen(statement: &Statement) -> Seen {
        Seen {
            current_seq: statement.current().map(|record| record.seq),
            running: statement.running,
            committed: statement.standing == Standing::Committed,
            undecided: statement.standing == Standing::Undecided,
        }
    }

    pub fn monitor(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<(Seen, Option<Item>), ControlError> {
        let statement = self.answer(device, signed, now)?;
        let mismatch = self.review_latest(&statement)?;
        Ok((Self::seen(&statement), mismatch))
    }

    fn review_latest(&mut self, statement: &Statement) -> Result<Option<Item>, ControlError> {
        if let Some(index) = self.ledger.last(&statement.device)
            && self.ledger.attempts[index].outcome == Outcome::Committed
            && let Err(error) = self.review_commit(index, statement)
        {
            return match error {
                ControlError::Mismatch(item) => Ok(Some(item)),
                other => Err(other),
            };
        }
        Ok(None)
    }

    pub fn receive(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<Reply, ControlError> {
        self.receive_with_boot(device, signed, now)
            .map(|(reply, _)| reply)
    }

    pub fn receive_with_boot(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<(Reply, BootId), ControlError> {
        self.receive_with_seen(device, signed, now)
            .map(|(reply, seen)| (reply, *seen.running.boot_id()))
    }

    pub fn receive_with_seen(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<(Reply, Seen), ControlError> {
        let index = self.ledger.last(device).ok_or(ControlError::NoAttempt)?;
        let statement = self.answer(device, signed, now)?;
        let Attempt { order, outcome, .. } = self.ledger.attempts[index];
        let reply = match outcome {
            Outcome::Started => self.judge(index, &order, &statement),
            Outcome::Committed => self.review_commit(index, &statement),
            Outcome::Failed | Outcome::RetryAllowed => Ok(Reply::Failed),
            Outcome::NotStarted => Err(ControlError::NoAttempt),
        }?;
        Ok((reply, Self::seen(&statement)))
    }

    fn review_commit(
        &mut self,
        index: usize,
        statement: &Statement,
    ) -> Result<Reply, ControlError> {
        let order = self.ledger.attempts[index].order;
        let boot = statement.running.boot();
        if boot.slot != order.slot {
            return match boot.reason {
                BootReason::Fallback | BootReason::BothFailing => {
                    self.ledger.set(index, Outcome::Failed)?;
                    Ok(Reply::Failed)
                }
                _ => Err(ControlError::Mismatch(Item::Slot)),
            };
        }
        if *statement.running.build() != order.build {
            return Err(ControlError::Mismatch(Item::Build));
        }
        if statement.standing != Standing::Committed {
            return Ok(Reply::Undecided);
        }
        if boot.reason == BootReason::BothFailing {
            return Err(ControlError::Mismatch(Item::BootReason));
        }
        Ok(Reply::Committed)
    }

    fn check_record(
        statement: &Statement,
        slot: Slot,
        expected: &BuildIdentity,
        seq: u32,
    ) -> Result<(), ControlError> {
        let rec = statement.current().ok_or(ControlError::BadStatement)?;
        if rec.seq != seq {
            return Err(ControlError::Mismatch(Item::Seq));
        }
        if !rec.is_bootable(slot) {
            return Err(ControlError::Mismatch(Item::Slot));
        }
        let build = rec.build_id[usize::from(slot.index())];
        if build == [0; 8] || build != expected.system.build_id() {
            return Err(ControlError::Mismatch(Item::Build));
        }
        Ok(())
    }

    fn judge(
        &mut self,
        index: usize,
        order: &Order,
        statement: &Statement,
    ) -> Result<Reply, ControlError> {
        let running = &statement.running;
        let boot = running.boot();
        if *running.boot_id() == order.from_boot {
            return if boot.slot == order.slot {
                Err(ControlError::Mismatch(Item::BootId))
            } else {
                Ok(Reply::NotYet)
            };
        }
        let fell_back = matches!(boot.reason, BootReason::Fallback | BootReason::BothFailing);
        let elsewhere = boot.slot != order.slot;
        if elsewhere {
            match statement.standing {
                Standing::Undecided => return Ok(Reply::Undecided),
                Standing::OtherSlot if !fell_back => {
                    Self::check_record(
                        statement,
                        order.slot,
                        &order.build,
                        crate::seq::next(order.seq),
                    )?;
                    return Ok(Reply::CommittedNotRunning);
                }
                Standing::OtherSlot | Standing::Committed => {}
            }
        }
        if elsewhere || *running.build() != order.build {
            self.ledger.set(index, Outcome::Failed)?;
            return Ok(Reply::Failed);
        }
        match statement.standing {
            Standing::Undecided => return Ok(Reply::Undecided),
            Standing::OtherSlot => {}
            Standing::Committed => {
                let expected = match boot.reason {
                    BootReason::Trial => order.seq,
                    BootReason::Normal => crate::seq::next(order.seq),
                    _ => return Err(ControlError::Mismatch(Item::BootReason)),
                };
                if boot.record_seq != expected {
                    return Err(ControlError::Mismatch(Item::Seq));
                }
                Self::check_record(
                    statement,
                    order.slot,
                    &order.build,
                    crate::seq::next(order.seq),
                )?;
                self.ledger.set(index, Outcome::Committed)?;
                return Ok(Reply::Committed);
            }
        }
        if boot.reason != BootReason::Trial {
            return Err(ControlError::Mismatch(Item::BootReason));
        }
        if boot.record_seq != order.seq {
            return Err(ControlError::Mismatch(Item::Seq));
        }
        Self::check_record(statement, order.slot, &order.build, order.seq)?;
        Ok(Reply::Confirm(statement.confirm(&self.key)))
    }

    fn answer(
        &mut self,
        device: &DeviceKey,
        signed: &[u8],
        now: Instant,
    ) -> Result<Statement, ControlError> {
        let (nonce, valid_until) = *self.queries.get(device).ok_or(ControlError::NoQuery)?;
        if now >= valid_until {
            self.queries.remove(device);
            return Err(ControlError::QueryExpired);
        }
        let statement = VerifyingKey::from_bytes(device)
            .ok()
            .and_then(|key| Statement::open(&key, signed))
            .ok_or(ControlError::BadStatement)?;
        if statement.controller_nonce != nonce {
            return Err(ControlError::AnotherNonce);
        }
        self.queries.remove(device);
        Ok(statement)
    }

    pub fn confirm_recovery(
        &mut self,
        device: &DeviceKey,
        expected: &Recovery,
        signed: &[u8],
        now: Instant,
    ) -> Result<[u8; SIGNATURE_BYTES], ControlError> {
        let statement = self.answer(device, signed, now)?;
        let running = &statement.running;
        let boot = running.boot();
        self.review_latest(&statement)?;
        let recovery = matches!(
            boot.reason,
            BootReason::Fallback | BootReason::BothFailing | BootReason::NoRecord
        );
        for (matches, item) in [
            (recovery, Item::BootReason),
            (*running.boot_id() == expected.boot_id, Item::BootId),
            (boot.slot == expected.slot, Item::Slot),
            (*running.build() == expected.build, Item::Build),
        ] {
            if !matches {
                return Err(ControlError::Mismatch(item));
            }
        }
        if boot.reason == BootReason::NoRecord {
            if !statement.can_recreate {
                return Err(ControlError::Mismatch(Item::Record));
            }
        } else {
            if statement.standing != Standing::OtherSlot {
                return Err(ControlError::Mismatch(Item::Record));
            }
            Self::check_record(&statement, boot.slot, running.build(), boot.record_seq)?;
        }
        Ok(statement.confirm(&self.key))
    }
}
