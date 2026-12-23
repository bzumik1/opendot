use std::fmt;
use std::io;
use std::time::{Duration, Instant};

use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};

use crate::Slot;
use crate::bl2::{self, Bl2Record, Change, READ_LEN, RECORD_AT, RECORD_LEN, RESERVES};
use crate::confirm::{
    CONFIRMATION_TTL, Nonce, SIGNATURE_BYTES, Signature, SigningKey, VerifyingKey, fresh_nonce,
};
use crate::fdt::Tree;
use crate::identity::{BootId, hex, unhex};
use crate::uboot_bundle::{Bl2Build, BundleError, Manifest};
use crate::uboot_fit::{Fit, FitError, LEB, STAMP_MAGIC};

pub const LEBS: usize = 4;
pub const BL2_COPIES: usize = 4;
pub const TRIAL_LIMIT: Duration = Duration::from_secs(840);
pub const MAX_STATEMENT: usize = 2048;
const EBADMSG: i32 = 74;
const STATEMENT_HEADER: &str = "opendot-uboot-statement 1";
const STATEMENT_CONTEXT: &[u8] = b"opendot uboot statement 1\0";
const CONFIRMATION_CONTEXT: &[u8] = b"opendot uboot confirmation 1\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Guard {
    None(String),
    Stable { slot: Slot, erased: bool },
    Armed(Slot),
    Trial(Slot),
    Failed(Slot),
    Unproven(Slot),
    Repaired { slot: Slot, erased: bool },
}

impl fmt::Display for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, slot, erased) = match self {
            Guard::None(reason) => return write!(f, "none {reason}"),
            Guard::Stable { slot, erased } => ("stable", slot, *erased),
            Guard::Armed(slot) => ("armed", slot, false),
            Guard::Trial(slot) => ("trial", slot, false),
            Guard::Failed(slot) => ("failed", slot, false),
            Guard::Unproven(slot) => ("unproven", slot, false),
            Guard::Repaired { slot, erased } => ("repaired", slot, *erased),
        };
        write!(f, "{name} {slot}{}", if erased { " erased" } else { "" })
    }
}

fn is_reason(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

impl Guard {
    pub fn parse(text: &str) -> Option<Guard> {
        let fields: Vec<&str> = text.split(' ').collect();
        if let ["none", reason] = fields[..] {
            return is_reason(reason).then(|| Guard::None(reason.to_owned()));
        }
        let slot = Slot::from_letter(fields.get(1)?)?;
        Some(match (fields[0], &fields[2..]) {
            ("stable", []) => Guard::Stable {
                slot,
                erased: false,
            },
            ("stable", ["erased"]) => Guard::Stable { slot, erased: true },
            ("repaired", []) => Guard::Repaired {
                slot,
                erased: false,
            },
            ("repaired", ["erased"]) => Guard::Repaired { slot, erased: true },
            ("armed", []) => Guard::Armed(slot),
            ("trial", []) => Guard::Trial(slot),
            ("failed", []) => Guard::Failed(slot),
            ("unproven", []) => Guard::Unproven(slot),
            _ => return None,
        })
    }

    pub fn undecided(&self) -> bool {
        match self {
            Guard::Armed(_) | Guard::Trial(_) | Guard::Unproven(_) => true,
            Guard::None(reason) => reason == "write-failed",
            Guard::Stable { .. } | Guard::Failed(_) | Guard::Repaired { .. } => false,
        }
    }
}

#[derive(Debug)]
pub enum Refusal {
    Guard(Guard),
    GuardUnreadable,
    OsNotCommitted,
    Bl2,
    Coprocessors,
    RunningLoader,
    WrongSlot,
    ForeignLoader,
    Older,
    AlreadyRunning,
    Keys,
    NotStaged,
    AnotherRunningBuild,
    Derived,
    Bundle(BundleError),
    Record,
    Reserves(io::Error),
    ReadBack,
    Io(io::Error),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Guard(guard) => return write!(f, "guard {guard}"),
            Refusal::GuardUnreadable => "guard-unreadable",
            Refusal::OsNotCommitted => "os-not-committed",
            Refusal::Bl2 => "unsupported-bl2",
            Refusal::Coprocessors => "coprocessor-slots-differ",
            Refusal::RunningLoader => "running-loader-not-verified",
            Refusal::WrongSlot => "wrong-slot",
            Refusal::ForeignLoader => "slot-holds-a-foreign-loader",
            Refusal::Older => "older-than-the-running-loader",
            Refusal::AlreadyRunning => "already-running",
            Refusal::Keys => "different-verification-keys",
            Refusal::NotStaged => "loader-not-staged",
            Refusal::AnotherRunningBuild => "another-running-build",
            Refusal::Derived => "derived-loader-differs",
            Refusal::Bundle(e) => return write!(f, "{e}"),
            Refusal::Record => "bl2-record",
            Refusal::Reserves(e) => return write!(f, "reserves-not-erased: {e}"),
            Refusal::ReadBack => "read-back-differs",
            Refusal::Io(e) => return write!(f, "io: {e}"),
        })
    }
}

impl std::error::Error for Refusal {}

impl From<io::Error> for Refusal {
    fn from(e: io::Error) -> Refusal {
        Refusal::Io(e)
    }
}

impl From<BundleError> for Refusal {
    fn from(e: BundleError) -> Refusal {
        Refusal::Bundle(e)
    }
}

pub trait Flash {
    fn guard(&mut self) -> io::Result<String>;
    fn running(&mut self) -> io::Result<Option<[u8; 32]>>;
    fn os_committed(&mut self) -> io::Result<bool>;
    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>>;
    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()>;
    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()>;
    fn misc(&mut self) -> io::Result<Vec<u8>>;
    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()>;
    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>>;
    fn erase_reserves(&mut self) -> io::Result<()>;
    fn bl2(&mut self, bytes: u32) -> io::Result<[[u8; 32]; BL2_COPIES]>;

    fn bl2_is_known(&self, build: &Bl2Build) -> bool {
        build.is_supported()
    }

    fn coprocessors_match(&mut self) -> io::Result<bool>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Held {
    Nothing,
    Unreadable,
    Foreign([u8; 32]),
    Broken([u8; 32]),
    Loader {
        sha256: [u8; 32],
        id: [u8; 32],
        sequence: u32,
        label: String,
    },
}

impl Held {
    pub fn of(slot: Slot, image: &[u8]) -> Held {
        if image.iter().all(|&b| b == 0xff) {
            return Held::Nothing;
        }
        let sha256 = Sha256::digest(image).into();
        match Fit::open(image) {
            Ok(fit) if fit.stamp.slot == slot => Held::Loader {
                sha256,
                id: fit.stamp.id,
                sequence: fit.stamp.sequence,
                label: fit.stamp.label,
            },
            _ if foreign(image) => Held::Foreign(sha256),
            _ => Held::Broken(sha256),
        }
    }

    fn line(&self) -> String {
        match self {
            Held::Nothing => "nothing".into(),
            Held::Unreadable => "unreadable".into(),
            Held::Foreign(sha256) => format!("foreign {}", hex(sha256)),
            Held::Broken(sha256) => format!("broken {}", hex(sha256)),
            Held::Loader {
                sha256,
                id,
                sequence,
                label,
            } => format!("loader {} {} {sequence} {label}", hex(sha256), hex(id)),
        }
    }

    fn parse(text: &str) -> Option<Held> {
        let fields: Vec<&str> = text.split(' ').collect();
        Some(match fields[..] {
            ["nothing"] => Held::Nothing,
            ["unreadable"] => Held::Unreadable,
            ["foreign", sha256] => Held::Foreign(unhex(sha256)?),
            ["broken", sha256] => Held::Broken(unhex(sha256)?),
            ["loader", sha256, id, sequence, label] => Held::Loader {
                sha256: unhex(sha256)?,
                id: unhex(id)?,
                sequence: sequence.parse().ok()?,
                label: label.to_owned(),
            },
            _ => return None,
        })
    }
}

fn foreign(image: &[u8]) -> bool {
    Tree::parse(image).is_ok() && !image.windows(STAMP_MAGIC.len()).any(|w| w == STAMP_MAGIC)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub guard: Guard,
    pub os_committed: bool,
    pub running: Option<[u8; 32]>,
    pub record: [u8; RECORD_LEN],
    pub reserves: [Option<[u8; RECORD_LEN]>; RESERVES],
    pub a: Held,
    pub b: Held,
}

fn readable(flash: &mut impl Flash, slot: Slot) -> io::Result<Option<Vec<u8>>> {
    match flash.loader(slot) {
        Err(e) if e.raw_os_error() == Some(EBADMSG) => Ok(None),
        image => image.map(Some),
    }
}

fn held(flash: &mut impl Flash, slot: Slot) -> io::Result<Held> {
    Ok(readable(flash, slot)?.map_or(Held::Unreadable, |image| Held::of(slot, &image)))
}

fn record_bytes(raw: &[u8]) -> Option<[u8; RECORD_LEN]> {
    raw.get(RECORD_AT..READ_LEN)?.try_into().ok()
}

impl Status {
    pub fn read(flash: &mut impl Flash) -> Result<Status, Refusal> {
        let guard = guard(flash)?;
        let misc = flash.misc()?;
        Ok(Status {
            guard,
            os_committed: flash.os_committed()?,
            running: flash.running()?,
            record: record_bytes(&misc).ok_or(Refusal::Record)?,
            reserves: std::array::from_fn(|i| {
                flash.reserve(i).ok().and_then(|raw| record_bytes(&raw))
            }),
            a: held(flash, Slot::A)?,
            b: held(flash, Slot::B)?,
        })
    }

    pub fn held(&self, slot: Slot) -> &Held {
        match slot {
            Slot::A => &self.a,
            Slot::B => &self.b,
        }
    }

    pub fn text(&self) -> String {
        let or_none = |id: Option<String>| id.unwrap_or_else(|| "none".into());
        let reserves: Vec<String> = self
            .reserves
            .iter()
            .map(|r| r.map_or_else(|| "unreadable".into(), |raw| hex(&raw)))
            .collect();
        format!(
            "guard {}\nos {}\nrunning {}\nmisc {}\nreserves {}\na {}\nb {}\n",
            self.guard,
            if self.os_committed {
                "committed"
            } else {
                "uncommitted"
            },
            or_none(self.running.map(|id| hex(&id))),
            hex(&self.record),
            reserves.join(" "),
            self.a.line(),
            self.b.line(),
        )
    }

    pub fn parse(text: &str) -> Option<Status> {
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let mut field = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ');
        let guard = Guard::parse(field("guard")?)?;
        let os_committed = field("os")? == "committed";
        let running = match field("running")? {
            "none" => None,
            id => Some(unhex(id)?),
        };
        let record = unhex(field("misc")?)?;
        let mut reserves = [None; RESERVES];
        let found: Vec<&str> = field("reserves")?.split(' ').collect();
        if found.len() != RESERVES {
            return None;
        }
        for (reserve, raw) in reserves.iter_mut().zip(found) {
            if raw != "unreadable" {
                *reserve = Some(unhex(raw)?);
            }
        }
        let status = Status {
            guard,
            os_committed,
            running,
            record,
            reserves,
            a: Held::parse(field("a")?)?,
            b: Held::parse(field("b")?)?,
        };
        (status.text() == text).then_some(status)
    }
}

fn guard(flash: &mut impl Flash) -> Result<Guard, Refusal> {
    let text = flash.guard()?;
    text.strip_suffix('\n')
        .and_then(Guard::parse)
        .ok_or(Refusal::GuardUnreadable)
}

fn stable(flash: &mut impl Flash) -> Result<Slot, Refusal> {
    match guard(flash)? {
        Guard::Stable { slot, .. } => Ok(slot),
        other => Err(Refusal::Guard(other)),
    }
}

fn running_image(flash: &mut impl Flash, slot: Slot) -> Result<(Vec<u8>, Fit), Refusal> {
    let image = flash.loader(slot)?;
    let id = flash.running()?;
    let fit = Fit::open(&image)
        .ok()
        .filter(|f| f.stamp.slot == slot && Some(f.stamp.id) == id)
        .ok_or(Refusal::RunningLoader)?;
    Ok((image, fit))
}

fn require_board(flash: &mut impl Flash, manifest: &Manifest) -> Result<(), Refusal> {
    if !flash.os_committed()? {
        return Err(Refusal::OsNotCommitted);
    }
    let mut supported = false;
    for build in &manifest.bl2 {
        if !flash.bl2_is_known(build) {
            return Err(Refusal::Bl2);
        }
        supported |= flash.bl2(build.bytes)? == [build.sha256; BL2_COPIES];
    }
    if !supported {
        return Err(Refusal::Bl2);
    }
    if !flash.coprocessors_match()? {
        return Err(Refusal::Coprocessors);
    }
    Ok(())
}

fn require_successor(running: &Fit, next: &Fit) -> Result<(), Refusal> {
    if next.stamp.id == running.stamp.id {
        return Err(Refusal::AlreadyRunning);
    }
    if next.stamp.sequence < running.stamp.sequence {
        return Err(Refusal::Older);
    }
    if next.keys != running.keys {
        return Err(Refusal::Keys);
    }
    Ok(())
}

fn write(flash: &mut impl Flash, slot: Slot, image: &[u8]) -> Result<(), Refusal> {
    if let Some(held) = readable(flash, slot)? {
        if held == image {
            return Ok(());
        }
        if foreign(&held) {
            return Err(Refusal::ForeignLoader);
        }
    }
    for leb in 0..LEBS {
        flash.erase(slot, leb)?;
    }
    if flash.loader(slot)?.iter().any(|&b| b != 0xff) {
        return Err(Refusal::ReadBack);
    }
    for leb in (0..LEBS).rev() {
        flash.put(slot, leb, &image[leb * LEB..(leb + 1) * LEB])?;
    }
    if flash.loader(slot)? != image {
        return Err(Refusal::ReadBack);
    }
    Ok(())
}

pub fn ready(flash: &mut impl Flash, manifest: &Manifest) -> Result<(), Refusal> {
    if stable(flash)? != Slot::A {
        return Err(Refusal::WrongSlot);
    }
    require_board(flash, manifest)?;
    let (_, running) = running_image(flash, Slot::A)?;
    if manifest.sequence < running.stamp.sequence {
        return Err(Refusal::Older);
    }
    if readable(flash, Slot::B)?.is_some_and(|held| foreign(&held)) {
        return Err(Refusal::ForeignLoader);
    }
    Ok(())
}

pub fn stage(flash: &mut impl Flash, manifest: &Manifest, image: &[u8]) -> Result<(), Refusal> {
    let next = manifest.check(image)?;
    ready(flash, manifest)?;
    let (_, running) = running_image(flash, Slot::A)?;
    if manifest.a.id == running.stamp.id {
        return Err(Refusal::AlreadyRunning);
    }
    require_successor(&running, &next)?;
    write(flash, Slot::B, image)
}

fn change(flash: &mut impl Flash, change: Change) -> Result<(), Refusal> {
    let old = flash.misc()?;
    let record = Bl2Record::strict(&old).map_err(|_| Refusal::Record)?;
    let new = bl2::patched(&old, &record.after(change)).map_err(|_| Refusal::Record)?;
    flash.put_misc(&new)?;
    if flash.misc()? != new {
        return Err(Refusal::ReadBack);
    }
    Ok(())
}

pub fn arm(flash: &mut impl Flash, manifest: &Manifest, trial: Slot) -> Result<(), Refusal> {
    let top = stable(flash)?;
    if top != trial.other() {
        return Err(Refusal::WrongSlot);
    }
    require_board(flash, manifest)?;
    let (image, running) = running_image(flash, top)?;
    match trial {
        Slot::B => {
            let staged = readable(flash, Slot::B)?.ok_or(Refusal::NotStaged)?;
            let next = manifest.check(&staged).map_err(|_| Refusal::NotStaged)?;
            require_successor(&running, &next)?;
        }
        Slot::A => {
            if running.sha256 != manifest.b.sha256 {
                return Err(Refusal::AnotherRunningBuild);
            }
            let derived = derived(&image, &running)?;
            if Sha256::digest(&derived)[..] != manifest.a.sha256 {
                return Err(Refusal::Derived);
            }
            write(flash, Slot::A, &derived)?;
        }
    }
    flash.erase_reserves().map_err(Refusal::Reserves)?;
    match guard(flash)? {
        Guard::Stable { slot, erased: true } if slot == top => {}
        other => return Err(Refusal::Guard(other)),
    }
    change(flash, Change::Arm { trial })?;
    match guard(flash)? {
        Guard::Armed(slot) if slot == trial => Ok(()),
        other => Err(Refusal::Guard(other)),
    }
}

fn derived(image: &[u8], fit: &Fit) -> Result<Vec<u8>, Refusal> {
    let next = |e: FitError| Refusal::Bundle(BundleError::Image(e));
    fit.variant(image, Slot::A).map_err(next)
}

#[derive(Debug)]
pub struct Committed {
    pub slot: Slot,
    pub cleaned: Result<(), Refusal>,
}

pub fn commit(flash: &mut impl Flash, seen: &Confirmed) -> Result<Committed, Refusal> {
    let trial = match guard(flash)? {
        Guard::Trial(slot) => slot,
        other => return Err(Refusal::Guard(other)),
    };
    if !flash.os_committed()? {
        return Err(Refusal::OsNotCommitted);
    }
    let (_, fit) = running_image(flash, trial)?;
    let Held::Loader { sha256, .. } = seen.status.held(trial) else {
        return Err(Refusal::RunningLoader);
    };
    if *sha256 != fit.sha256 {
        return Err(Refusal::RunningLoader);
    }
    change(flash, Change::Commit { trial })?;
    match guard(flash)? {
        Guard::Stable { slot, .. } if slot == trial => {}
        other => return Err(Refusal::Guard(other)),
    }
    Ok(Committed {
        slot: trial,
        cleaned: flash.erase_reserves().map_err(Refusal::Reserves),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Repaired {
    Stable(Slot),
    Restart(Slot),
}

pub fn repair(flash: &mut impl Flash) -> Result<Repaired, Refusal> {
    let top = match guard(flash)? {
        Guard::Armed(slot) | Guard::Trial(slot) | Guard::Failed(slot) | Guard::Unproven(slot) => {
            slot.other()
        }
        other => return Err(Refusal::Guard(other)),
    };
    change(flash, Change::Repair { top })?;
    let done = match guard(flash)? {
        Guard::Stable { slot, .. } if slot == top => Repaired::Stable(top),
        Guard::Repaired { slot, .. } if slot == top => Repaired::Restart(top),
        other => return Err(Refusal::Guard(other)),
    };
    flash.erase_reserves().map_err(Refusal::Reserves)?;
    Ok(done)
}

#[derive(Debug, Default)]
pub struct Settled {
    pub guard: Option<Guard>,
    pub rejected: Option<Slot>,
    pub restart: bool,
    pub cleaned: bool,
    pub derived: bool,
    pub problem: Option<Refusal>,
}

fn reserves_blank(flash: &mut impl Flash) -> bool {
    (0..RESERVES).all(|i| {
        flash
            .reserve(i)
            .is_ok_and(|raw| raw.iter().all(|&b| b == 0xff))
    })
}

fn rederive(flash: &mut impl Flash, always: bool) -> Result<bool, Refusal> {
    if let Some(held) = readable(flash, Slot::A)?
        && (foreign(&held) || (!always && matches!(Held::of(Slot::A, &held), Held::Loader { .. })))
    {
        return Ok(false);
    }
    let (image, running) = running_image(flash, Slot::B)?;
    let next = derived(&image, &running)?;
    if always {
        for leb in 0..LEBS {
            flash.erase(Slot::A, leb)?;
        }
    }
    write(flash, Slot::A, &next)?;
    Ok(true)
}

fn settle_into(flash: &mut impl Flash, done: &mut Settled) -> Result<(), Refusal> {
    let mut cleaned = Ok(());
    match guard(flash)? {
        Guard::None(_) | Guard::Trial(_) => return Ok(()),
        Guard::Repaired { .. } => {
            done.restart = true;
            return Ok(());
        }
        Guard::Armed(slot) | Guard::Failed(slot) | Guard::Unproven(slot) => {
            let result = repair(flash);
            if !matches!(
                guard(flash)?,
                Guard::Armed(_) | Guard::Failed(_) | Guard::Unproven(_) | Guard::None(_)
            ) {
                done.rejected = Some(slot);
            }
            done.restart = matches!(guard(flash)?, Guard::Repaired { .. });
            match result {
                Err(problem @ Refusal::Reserves(_)) => cleaned = Err(problem),
                other => {
                    other?;
                    done.cleaned = true;
                }
            }
        }
        Guard::Stable { .. } => {
            if !reserves_blank(flash) {
                cleaned = flash.erase_reserves().map_err(Refusal::Reserves);
                done.cleaned = cleaned.is_ok();
            }
        }
    }
    if let Guard::Stable { slot: Slot::B, .. } = guard(flash)?
        && flash.os_committed()?
    {
        done.derived = rederive(flash, done.rejected == Some(Slot::A))?;
    }
    cleaned
}

pub fn settle(flash: &mut impl Flash) -> Settled {
    let mut done = Settled::default();
    done.problem = settle_into(flash, &mut done).err();
    done.guard = guard(flash).ok();
    done
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub boot_id: BootId,
    pub controller_nonce: Nonce,
    pub device_nonce: Nonce,
    pub status: Status,
}

impl Statement {
    pub fn text(&self) -> String {
        format!(
            "{STATEMENT_HEADER}\nboot {}\ncontroller {}\ndevice {}\n{}",
            hex(&self.boot_id),
            hex(&self.controller_nonce),
            hex(&self.device_nonce),
            self.status.text()
        )
    }

    fn parse(text: &str) -> Option<Statement> {
        let rest = text
            .strip_prefix(STATEMENT_HEADER)?
            .strip_prefix("\nboot ")?;
        let (boot, rest) = rest.split_once("\ncontroller ")?;
        let (controller, rest) = rest.split_once("\ndevice ")?;
        let (device, rest) = rest.split_once('\n')?;
        let statement = Statement {
            boot_id: unhex(boot)?,
            controller_nonce: unhex(controller)?,
            device_nonce: unhex(device)?,
            status: Status::parse(rest)?,
        };
        (statement.text() == text).then_some(statement)
    }

    pub fn open(device: &VerifyingKey, nonce: &Nonce, signed: &[u8]) -> Option<Statement> {
        if signed.len() > MAX_STATEMENT {
            return None;
        }
        let (signature, text) = signed.split_first_chunk::<SIGNATURE_BYTES>()?;
        let message = [STATEMENT_CONTEXT, text].concat();
        device
            .verify_strict(&message, &Signature::from_bytes(signature))
            .ok()?;
        Statement::parse(std::str::from_utf8(text).ok()?).filter(|s| s.controller_nonce == *nonce)
    }

    pub fn confirm(&self, controller: &SigningKey) -> [u8; SIGNATURE_BYTES] {
        let message = [CONFIRMATION_CONTEXT, self.text().as_bytes()].concat();
        controller.sign(&message).to_bytes()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Confirmed {
    status: Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WitnessError {
    NoRandomness,
    NothingPending,
    Expired,
    BadSignature,
    Changed,
}

impl fmt::Display for WitnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WitnessError::NoRandomness => "no-randomness",
            WitnessError::NothingPending => "nothing-pending",
            WitnessError::Expired => "expired",
            WitnessError::BadSignature => "bad-signature",
            WitnessError::Changed => "state-changed",
        })
    }
}

#[derive(Debug)]
pub struct Witness {
    device: SigningKey,
    controller: VerifyingKey,
    pending: Option<(Statement, Instant)>,
}

impl Witness {
    pub fn new(device: SigningKey, controller: VerifyingKey) -> Witness {
        Witness {
            device,
            controller,
            pending: None,
        }
    }

    pub fn statement(
        &mut self,
        boot_id: BootId,
        controller_nonce: Nonce,
        status: Status,
        now: Instant,
    ) -> Result<Vec<u8>, WitnessError> {
        self.pending = None;
        let statement = Statement {
            boot_id,
            controller_nonce,
            device_nonce: fresh_nonce().map_err(|_| WitnessError::NoRandomness)?,
            status,
        };
        let text = statement.text();
        let message = [STATEMENT_CONTEXT, text.as_bytes()].concat();
        let signature = self.device.sign(&message).to_bytes();
        self.pending = Some((statement, now + CONFIRMATION_TTL));
        Ok([&signature[..], text.as_bytes()].concat())
    }

    pub fn accept(
        &mut self,
        signature: &[u8; SIGNATURE_BYTES],
        status: &Status,
        now: Instant,
    ) -> Result<Confirmed, WitnessError> {
        let (statement, until) = self.pending.as_ref().ok_or(WitnessError::NothingPending)?;
        if now >= *until {
            self.pending = None;
            return Err(WitnessError::Expired);
        }
        let message = [CONFIRMATION_CONTEXT, statement.text().as_bytes()].concat();
        self.controller
            .verify_strict(&message, &Signature::from_bytes(signature))
            .map_err(|_| WitnessError::BadSignature)?;
        let (statement, _) = self.pending.take().ok_or(WitnessError::NothingPending)?;
        if statement.status != *status {
            return Err(WitnessError::Changed);
        }
        Ok(Confirmed {
            status: statement.status,
        })
    }
}

#[cfg(test)]
#[path = "uboot_ota_tests.rs"]
mod tests;
