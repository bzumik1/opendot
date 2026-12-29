use std::time::{Duration, Instant};

use crate::chosen::{BootInfo, BootReason};
use crate::confirm::RemoteConfirmation;
use crate::identity::{BootId, BuildIdentity, RunningSystem, SystemId};
use crate::record::{
    BuildId, FLAG_FALLBACK_ALLOWED, MAX_FAIL_DEFAULT, RECORD_LEN, Record, RecordError, SEQ_FIRST,
    SEQ_LAST,
};
use crate::seq;
use crate::slot::Slot;
use crate::snapshot::{Copy, Snapshot};
use crate::store::{COPIES, IoError, RecordStore};
use crate::supervisor::{
    LIVE_TIMEOUT, Moment, SupervisorCheck, SupervisorLink, SupervisorReport, live_report, settle,
};

const NO_BUILD_ID: BuildId = [0; 8];
const LOST_PASSES: u32 = 3;
const LOST_SPACING: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCheck {
    FitHash,
    RootfsHash,
    FitSystem,
    ZeroBuildId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthCheck {
    BootCompleted,
    Agent,
    Sound,
    Unavailable,
}

pub trait CommitLink: SupervisorLink {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unreadable,
    NoValidRecord,
    RecordsDiverge,
    ValidRecordPresent,
    NotRunningCommitted { running: Slot, committed: Slot },
    NotInFallback,
    BootReason(BootReason),
    TrialBoot,
    NotAnUpdateTrial,
    TargetIsRunning,
    RecordChangedSinceBoot { at_boot: u32, now: u32 },
    RecordOlderThanBoot { at_boot: u32, now: u32 },
    NoBootSequence,
    RecordContradictsBoot { running: Slot, committed: Slot },
    RecordChangedSinceLease,
    TargetNotBootable,
    NoBuildId,
    BuildMismatch,
    Image(ImageCheck),
    HealthFromAnotherBoot,
    Unhealthy(HealthCheck),
    Supervisor(SupervisorCheck),
    ConfirmationFromAnotherBoot,
    ConfirmationForAnotherSystem,
    ConfirmationForAnotherRecord,
    ConfirmationExpired,
    ApprovalFromAnotherBoot,
    AlreadyCommitted,
    NotCommitted,
    NotSlotA,
    Record(RecordError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Change,
    Readback,
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxnError {
    Refused(Refusal),
    Io {
        step: usize,
        lnum: usize,
        phase: Phase,
        error: IoError,
    },
    ReadbackMismatch {
        step: usize,
        lnum: usize,
    },
    VerifyMismatch,
}

impl TxnError {
    pub fn outcome_uncertain(&self) -> bool {
        !matches!(self, TxnError::Refused(_))
    }
}

impl From<SupervisorCheck> for Refusal {
    fn from(c: SupervisorCheck) -> Self {
        Refusal::Supervisor(c)
    }
}

impl From<Refusal> for TxnError {
    fn from(r: Refusal) -> Self {
        TxnError::Refused(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairReport {
    Consistent { seq: u32 },
    Repaired { lnum: usize, seq: u32 },
}

#[derive(Debug, PartialEq, Eq)]
pub struct InactiveSlotLease {
    boot: BootInfo,
    raw: Vec<u8>,
    slot: Slot,
    seq: u32,
}

impl InactiveSlotLease {
    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn seq(&self) -> u32 {
        self.seq
    }

    fn checked(
        &self,
        store: &mut dyn RecordStore,
        boot: &BootInfo,
    ) -> Result<(Snapshot, Record), TxnError> {
        require_committed_boot(boot)?;
        if self.slot == boot.slot {
            return Err(Refusal::TargetIsRunning.into());
        }
        let (snap, rec) = writable(store)?;
        require_running_committed(boot, &rec)?;
        if self.boot != *boot
            || rec.is_bootable(self.slot)
            || snap.newest_raw() != Some(self.raw.as_slice())
        {
            return Err(Refusal::RecordChangedSinceLease.into());
        }
        Ok((snap, rec))
    }

    pub fn recheck(&self, store: &mut dyn RecordStore, boot: &BootInfo) -> Result<Slot, TxnError> {
        self.checked(store, boot).map(|_| self.slot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageEvidence {
    pub manifest: BuildIdentity,
    pub readback: BuildIdentity,
    pub fit_system: SystemId,
}

impl ImageEvidence {
    pub fn build_id(&self) -> Result<BuildId, ImageCheck> {
        if self.readback.fit_sha256 != self.manifest.fit_sha256 {
            return Err(ImageCheck::FitHash);
        }
        if self.readback.system != self.manifest.system {
            return Err(ImageCheck::RootfsHash);
        }
        if !self.readback.is_complete() {
            return Err(ImageCheck::ZeroBuildId);
        }
        if self.fit_system != self.readback.system {
            return Err(ImageCheck::FitSystem);
        }
        Ok(self.readback.system.build_id())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrialRequest {
    slot: Slot,
    seq: u32,
    build: BuildIdentity,
}

impl TrialRequest {
    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn seq(&self) -> u32 {
        self.seq
    }

    pub fn build(&self) -> &BuildIdentity {
        &self.build
    }

    pub fn reboot_argument(&self) -> &'static str {
        match self.slot {
            Slot::A => "try-a",
            Slot::B => "try-b",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalHealth {
    pub supervisor: SupervisorReport,
    pub boot_completed: bool,
    pub agent: bool,
}

impl LocalHealth {
    fn check(
        &self,
        supervisor: &SupervisorReport,
        running: &RunningSystem,
        now: Instant,
    ) -> Result<(), Refusal> {
        if supervisor.boot_id() != running.boot_id() {
            return Err(Refusal::HealthFromAnotherBoot);
        }
        supervisor.check_health(running, now)?;
        for (ok, check) in [
            (self.boot_completed, HealthCheck::BootCompleted),
            (self.agent, HealthCheck::Agent),
        ] {
            if !ok {
                return Err(Refusal::Unhealthy(check));
            }
        }
        if running.boot().trial {
            supervisor.check_trial(now)?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Proof {
    pub health: LocalHealth,
    pub remote: RemoteConfirmation,
}

impl Proof {
    fn check_remote(&self, running: &RunningSystem, now: Instant) -> Result<(), Refusal> {
        let seen = self.remote.seen();
        if seen.boot_id() != running.boot_id() {
            return Err(Refusal::ConfirmationFromAnotherBoot);
        }
        if seen != running {
            return Err(Refusal::ConfirmationForAnotherSystem);
        }
        if self.remote.expired(now) {
            return Err(Refusal::ConfirmationExpired);
        }
        Ok(())
    }

    fn begin(
        &self,
        running: &RunningSystem,
        link: &mut dyn SupervisorLink,
    ) -> Result<Moment, Refusal> {
        let began = link.now()?;
        self.check_remote(running, began.monotonic)?;
        self.health
            .check(&self.health.supervisor, running, began.monotonic)?;
        Ok(began)
    }

    fn check_live(
        &self,
        running: &RunningSystem,
        link: &mut dyn CommitLink,
        began: &Moment,
    ) -> Result<(), Refusal> {
        let (report, sent, answered) = live_report(link)?;
        let reading = sent.elapsed_since(began)?;
        let waiting = answered.elapsed_since(&sent)?;
        link.check_local(running).map_err(Refusal::Unhealthy)?;
        let probing = link.now()?.elapsed_since(&answered)?;
        let remote_at = began
            .monotonic
            .checked_add(reading)
            .and_then(|at| at.checked_add(waiting))
            .and_then(|at| at.checked_add(probing))
            .ok_or(Refusal::ConfirmationExpired)?;
        self.check_remote(running, remote_at)?;
        let report_at = answered
            .monotonic
            .checked_add(probing)
            .ok_or(SupervisorCheck::Stale)?;
        self.health.check(&report, running, report_at)?;
        if probing > LIVE_TIMEOUT - waiting {
            return Err(SupervisorCheck::LateReply.into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperatorApproval {
    pub boot_id: BootId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitReport {
    pub record: Record,
    pub settled: Result<(), SupervisorCheck>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootView {
    pub running: Slot,
    pub committed: Option<Slot>,
    pub trial: bool,
    pub degraded: bool,
    pub seq_at_boot: u32,
    pub seq_now: Option<u32>,
    pub copies_consistent: bool,
}

impl BootView {
    pub fn new(boot: &BootInfo, snap: &Snapshot) -> BootView {
        let committed = snap.newest().map(|r| r.active);
        BootView {
            running: boot.slot,
            committed,
            trial: boot.trial,
            degraded: !boot.trial && committed.is_some_and(|c| c != boot.slot),
            seq_at_boot: boot.record_seq,
            seq_now: snap.newest().map(|r| r.seq),
            copies_consistent: snap.consistent(),
        }
    }
}

fn loaded(store: &mut dyn RecordStore) -> Result<Snapshot, TxnError> {
    let snap = Snapshot::load(store);
    if snap.power_lost() {
        return Err(TxnError::Io {
            step: 0,
            lnum: 0,
            phase: Phase::Verify,
            error: IoError::PowerLost,
        });
    }
    Ok(snap)
}

fn readable(store: &mut dyn RecordStore) -> Result<Snapshot, TxnError> {
    let snap = loaded(store)?;
    if !snap.fully_readable() {
        return Err(Refusal::Unreadable.into());
    }
    Ok(snap)
}

fn agreed(store: &mut dyn RecordStore) -> Result<(Snapshot, Record), TxnError> {
    let snap = readable(store)?;
    let rec = *snap.newest().ok_or(Refusal::NoValidRecord)?;
    if !snap.consistent() {
        return Err(Refusal::RecordsDiverge.into());
    }
    Ok((snap, rec))
}

fn writable(store: &mut dyn RecordStore) -> Result<(Snapshot, Record), TxnError> {
    let (snap, rec) = agreed(store)?;
    rec.validate().map_err(Refusal::Record)?;
    Ok((snap, rec))
}

fn put_one(
    store: &mut dyn RecordStore,
    step: usize,
    lnum: usize,
    bytes: &[u8],
) -> Result<(), TxnError> {
    store.change(lnum, bytes).map_err(|error| TxnError::Io {
        step,
        lnum,
        phase: Phase::Change,
        error,
    })?;
    let back = store.read(lnum).map_err(|error| TxnError::Io {
        step,
        lnum,
        phase: Phase::Readback,
        error,
    })?;
    if back != bytes {
        return Err(TxnError::ReadbackMismatch { step, lnum });
    }
    Ok(())
}

fn verify(store: &mut dyn RecordStore, bytes: &[u8]) -> Result<(), TxnError> {
    let snap = Snapshot::load(store);
    if snap.power_lost() {
        return Err(TxnError::Io {
            step: 2,
            lnum: 0,
            phase: Phase::Verify,
            error: IoError::PowerLost,
        });
    }
    if !snap.consistent() || snap.newest_raw() != Some(bytes) {
        return Err(TxnError::VerifyMismatch);
    }
    Ok(())
}

fn put(store: &mut dyn RecordStore, order: [usize; 2], bytes: &[u8]) -> Result<(), TxnError> {
    for (step, lnum) in order.into_iter().enumerate() {
        put_one(store, step, lnum, bytes)?;
    }
    verify(store, bytes)
}

fn write_record(
    store: &mut dyn RecordStore,
    snap: &Snapshot,
    rec: &Record,
) -> Result<(), TxnError> {
    let bytes = rec.encode().map_err(Refusal::Record)?;
    put(store, snap.write_order(), &bytes)
}

fn write_confirmed(
    store: &mut dyn RecordStore,
    snap: &Snapshot,
    rec: &Record,
    confirm: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), TxnError> {
    let bytes = rec.encode().map_err(Refusal::Record)?;
    let order = snap.write_order();
    confirm()?;
    put(store, order, &bytes)
}

fn successor(rec: &Record) -> Record {
    Record {
        seq: seq::next(rec.seq),
        ..*rec
    }
}

fn require_committed_boot(boot: &BootInfo) -> Result<(), Refusal> {
    if boot.trial {
        return Err(Refusal::TrialBoot);
    }
    match boot.reason {
        BootReason::Normal | BootReason::TrialFailed | BootReason::TrialLoadFailed => Ok(()),
        other => Err(Refusal::BootReason(other)),
    }
}

fn require_running_committed(boot: &BootInfo, rec: &Record) -> Result<(), Refusal> {
    if rec.active != boot.slot {
        return Err(Refusal::NotRunningCommitted {
            running: boot.slot,
            committed: rec.active,
        });
    }
    if boot.record_seq == 0 {
        return Err(Refusal::NoBootSequence);
    }
    require_agrees_with_boot(boot, rec)
}

fn require_build(rec: &Record, slot: Slot, running: BuildId) -> Result<(), Refusal> {
    let recorded = rec.build_id[usize::from(slot.index())];
    if recorded == NO_BUILD_ID || running == NO_BUILD_ID {
        return Err(Refusal::NoBuildId);
    }
    if recorded != running {
        return Err(Refusal::BuildMismatch);
    }
    Ok(())
}

fn require_agrees_with_boot(boot: &BootInfo, rec: &Record) -> Result<(), Refusal> {
    if boot.record_seq != 0 && seq::is_newer(boot.record_seq, rec.seq) {
        return Err(Refusal::RecordOlderThanBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        });
    }
    if boot.record_seq != 0
        && rec.seq != boot.record_seq
        && !seq::is_newer(rec.seq, boot.record_seq)
    {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        });
    }
    let booted_active = matches!(
        boot.reason,
        BootReason::Normal
            | BootReason::TrialFailed
            | BootReason::TrialLoadFailed
            | BootReason::FallbackLoadFailed
            | BootReason::Manual
    );
    if booted_active && rec.seq == boot.record_seq && rec.active != boot.slot {
        return Err(Refusal::RecordContradictsBoot {
            running: boot.slot,
            committed: rec.active,
        });
    }
    Ok(())
}

pub fn repair(store: &mut dyn RecordStore, boot: &BootInfo) -> Result<RepairReport, TxnError> {
    let snap = if boot.reason == BootReason::Trial {
        trial_snapshot(store, boot, None)?
    } else if boot.record_seq == 0 {
        readable(store)?
    } else {
        loaded(store)?
    };
    repair_snapshot(store, boot, snap)
}

#[derive(Debug, Default)]
pub struct AutoRepair {
    seen: [Option<Copy>; COPIES],
    lost: Option<(usize, u32, Instant)>,
}

impl AutoRepair {
    pub fn repair(
        &mut self,
        store: &mut dyn RecordStore,
        boot: &BootInfo,
        now: Instant,
    ) -> Result<RepairReport, TxnError> {
        if boot.reason == BootReason::Trial {
            return repair(store, boot);
        }
        let snap = loaded(store)?;
        for (seen, copy) in self.seen.iter_mut().zip(&snap.copies) {
            if copy.record().is_some() {
                *seen = Some(copy.clone());
            }
        }
        let refusal = if snap.fully_readable() {
            Refusal::RecordsDiverge
        } else {
            Refusal::Unreadable
        };
        let lnum = match (snap.copies[0].record(), snap.copies[1].record()) {
            (None, Some(_)) => 0,
            (Some(_), None) => 1,
            _ => {
                self.lost = None;
                return if snap.fully_readable() {
                    repair_snapshot(store, boot, snap)
                } else {
                    Err(refusal.into())
                };
            }
        };
        let lost_for_good = self.lost_for_good(lnum, now);
        self.may_replace(&snap, lnum)?;
        if !lost_for_good || (boot.record_seq == 0 && !snap.fully_readable()) {
            return Err(refusal.into());
        }
        repair_snapshot(store, boot, snap)
    }

    fn may_replace(&self, snap: &Snapshot, lnum: usize) -> Result<(), Refusal> {
        let Some(seen) = &self.seen[lnum] else {
            return Ok(());
        };
        let mut known = snap.clone();
        known.copies[lnum] = seen.clone();
        if known.consistent() {
            return Ok(());
        }
        if known.stale() != Some(lnum) {
            return Err(Refusal::RecordsDiverge);
        }
        if let Some(record) = seen.record() {
            record.validate().map_err(Refusal::Record)?;
        }
        Ok(())
    }

    fn lost_for_good(&mut self, lnum: usize, now: Instant) -> bool {
        let passes = match self.lost {
            Some((same, passes, last)) if same == lnum => {
                if now.saturating_duration_since(last) < LOST_SPACING {
                    return false;
                }
                passes + 1
            }
            _ => 1,
        };
        self.lost = Some((lnum, passes, now));
        passes >= LOST_PASSES
    }
}

pub fn repair_trial(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
) -> Result<RepairReport, TxnError> {
    let boot = running.boot();
    let snap = trial_snapshot(store, boot, Some(running.build().system.build_id()))?;
    repair_snapshot(store, boot, snap)
}

fn trial_snapshot(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    build: Option<BuildId>,
) -> Result<Snapshot, TxnError> {
    if !boot.trial
        || boot.reason != BootReason::Trial
        || !(SEQ_FIRST..=SEQ_LAST).contains(&boot.record_seq)
    {
        return Err(Refusal::NotAnUpdateTrial.into());
    }
    let snap = readable(store)?;
    let rec = snap.newest().ok_or(Refusal::NoValidRecord)?;
    let committed = rec.active == boot.slot;
    let expected = if committed {
        seq::next(boot.record_seq)
    } else {
        boot.record_seq
    };
    if rec.seq != expected {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    if !rec.is_bootable(boot.slot) {
        return Err(Refusal::TargetNotBootable.into());
    }
    if let Some(build) = build {
        require_build(rec, boot.slot, build)?;
    }
    if let Some(stale) = snap.stale() {
        rec.validate().map_err(Refusal::Record)?;
        if let Copy::Valid { record: other, raw } = &snap.copies[stale] {
            if other.seq == rec.seq {
                let chosen = snap.newest_raw().ok_or(Refusal::NoValidRecord)?;
                if raw[..RECORD_LEN] != chosen[..RECORD_LEN] {
                    return Err(Refusal::RecordsDiverge.into());
                }
            } else if !seq::is_newer(rec.seq, other.seq) {
                return Err(Refusal::RecordsDiverge.into());
            } else if committed {
                let predecessor = Record {
                    seq: boot.record_seq,
                    active: boot.slot.other(),
                    commit_time: other.commit_time,
                    ..*rec
                };
                if *other != predecessor {
                    return Err(Refusal::RecordsDiverge.into());
                }
            }
        }
        if readable(store)? != snap {
            return Err(Refusal::RecordsDiverge.into());
        }
    }
    Ok(snap)
}

fn repair_snapshot(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    snap: Snapshot,
) -> Result<RepairReport, TxnError> {
    let chosen = snap.chosen().ok_or(Refusal::NoValidRecord)?;
    let Copy::Valid { record, raw } = &snap.copies[chosen] else {
        return Err(Refusal::NoValidRecord.into());
    };
    require_agrees_with_boot(boot, record)?;
    let Some(stale) = snap.stale() else {
        return Ok(RepairReport::Consistent { seq: record.seq });
    };
    if let Copy::Valid { record: other, .. } = &snap.copies[stale] {
        other.validate().map_err(Refusal::Record)?;
    }
    let seq = record.seq;
    let raw = raw.clone();
    put_one(store, 0, stale, &raw)?;
    verify(store, &raw)?;
    Ok(RepairReport::Repaired { lnum: stale, seq })
}

pub fn begin_update(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    target: Slot,
) -> Result<InactiveSlotLease, TxnError> {
    disable_target(store, boot, target, None)
}

pub fn begin_verified_update(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    target: Slot,
    readback: &BuildIdentity,
) -> Result<InactiveSlotLease, TxnError> {
    if running.build() != readback {
        return Err(Refusal::BuildMismatch.into());
    }
    disable_target(
        store,
        running.boot(),
        target,
        Some(readback.system.build_id()),
    )
}

fn disable_target(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    target: Slot,
    running_build: Option<BuildId>,
) -> Result<InactiveSlotLease, TxnError> {
    require_committed_boot(boot)?;
    if target == boot.slot {
        return Err(Refusal::TargetIsRunning.into());
    }
    let (snap, rec) = writable(store)?;
    require_running_committed(boot, &rec)?;
    if let Some(build) = running_build {
        require_build(&rec, boot.slot, build)?;
    }
    if !rec.is_bootable(target) {
        return Ok(InactiveSlotLease {
            boot: *boot,
            raw: snap.newest_raw().ok_or(Refusal::NoValidRecord)?.to_vec(),
            slot: target,
            seq: rec.seq,
        });
    }
    let mut next = successor(&rec);
    next.flags &= !target.bootable_flag();
    next.build_id[usize::from(target.index())] = NO_BUILD_ID;
    let raw = next.encode().map_err(Refusal::Record)?;
    put(store, snap.write_order(), &raw)?;
    Ok(InactiveSlotLease {
        boot: *boot,
        raw,
        slot: target,
        seq: next.seq,
    })
}

pub fn mark_installed(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    lease: InactiveSlotLease,
    evidence: &ImageEvidence,
) -> Result<Record, TxnError> {
    let id = evidence.build_id().map_err(Refusal::Image)?;
    let (snap, rec) = lease.checked(store, boot)?;
    let mut next = successor(&rec);
    next.flags |= lease.slot.bootable_flag();
    next.build_id[usize::from(lease.slot.index())] = id;
    write_record(store, &snap, &next)?;
    Ok(next)
}

pub fn authorize_trial(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    target: Slot,
    build: &BuildIdentity,
) -> Result<TrialRequest, TxnError> {
    require_committed_boot(boot)?;
    if target == boot.slot {
        return Err(Refusal::TargetIsRunning.into());
    }
    let (_, rec) = writable(store)?;
    require_running_committed(boot, &rec)?;
    if !rec.is_bootable(target) {
        return Err(Refusal::TargetNotBootable.into());
    }
    require_build(&rec, target, build.system.build_id())?;
    Ok(TrialRequest {
        slot: target,
        seq: rec.seq,
        build: *build,
    })
}

pub fn commit_trial(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    proof: &Proof,
    link: &mut dyn CommitLink,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let boot = running.boot();
    let running_build = running.build().system.build_id();
    if !boot.trial || boot.reason != BootReason::Trial {
        return Err(Refusal::NotAnUpdateTrial.into());
    }
    let began = proof.begin(running, link)?;
    let (snap, rec) = writable(store)?;
    let slot = boot.slot;
    if rec.active == slot {
        return Err(Refusal::AlreadyCommitted.into());
    }
    if rec.seq != boot.record_seq {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    if !rec.is_bootable(slot) {
        return Err(Refusal::TargetNotBootable.into());
    }
    require_build(&rec, slot, running_build)?;
    if !proof.remote.matches_record(&snap) {
        return Err(Refusal::ConfirmationForAnotherRecord.into());
    }
    let mut next = successor(&rec);
    next.active = slot;
    next.flags |= slot.bootable_flag() | slot.other().bootable_flag();
    next.commit_time = commit_time;
    write_confirmed(store, &snap, &next, || {
        proof.check_live(running, link, &began)
    })?;
    Ok(CommitReport {
        record: next,
        settled: settle(link, running.boot_id()),
    })
}

pub fn settle_trial(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    link: &mut dyn SupervisorLink,
) -> Result<CommitReport, TxnError> {
    let boot = running.boot();
    if !boot.trial || boot.reason != BootReason::Trial {
        return Err(Refusal::NotAnUpdateTrial.into());
    }
    let (_, rec) = agreed(store)?;
    if rec.active != boot.slot {
        return Err(Refusal::NotCommitted.into());
    }
    if rec.seq != seq::next(boot.record_seq) {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    require_build(&rec, boot.slot, running.build().system.build_id())?;
    Ok(CommitReport {
        record: rec,
        settled: settle(link, running.boot_id()),
    })
}

pub fn adopt_running(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    approval: &OperatorApproval,
    proof: &Proof,
    link: &mut dyn CommitLink,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let boot = running.boot();
    let running_build = running.build().system.build_id();
    if boot.trial {
        return Err(Refusal::TrialBoot.into());
    }
    if !matches!(boot.reason, BootReason::Fallback | BootReason::BothFailing) {
        return Err(Refusal::NotInFallback.into());
    }
    if approval.boot_id != *running.boot_id() {
        return Err(Refusal::ApprovalFromAnotherBoot.into());
    }
    let began = proof.begin(running, link)?;
    let (snap, rec) = writable(store)?;
    let slot = boot.slot;
    if rec.active == slot {
        return Err(Refusal::NotInFallback.into());
    }
    if rec.seq != boot.record_seq {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    if !rec.is_bootable(slot) {
        return Err(Refusal::TargetNotBootable.into());
    }
    require_build(&rec, slot, running_build)?;
    if !proof.remote.matches_record(&snap) {
        return Err(Refusal::ConfirmationForAnotherRecord.into());
    }
    let mut next = successor(&rec);
    next.active = slot;
    next.flags = slot.bootable_flag() | (rec.flags & FLAG_FALLBACK_ALLOWED);
    next.commit_time = commit_time;
    write_confirmed(store, &snap, &next, || {
        proof.check_live(running, link, &began)
    })?;
    Ok(CommitReport {
        record: next,
        settled: Ok(()),
    })
}

pub fn recreate(
    store: &mut dyn RecordStore,
    running: &RunningSystem,
    proof: &Proof,
    link: &mut dyn CommitLink,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let boot = running.boot();
    let running_build = running.build().system.build_id();
    if boot.trial {
        return Err(Refusal::TrialBoot.into());
    }
    if boot.reason != BootReason::NoRecord {
        return Err(Refusal::BootReason(boot.reason).into());
    }
    if boot.slot != Slot::A {
        return Err(Refusal::NotSlotA.into());
    }
    let began = proof.begin(running, link)?;
    if running_build == NO_BUILD_ID {
        return Err(Refusal::NoBuildId.into());
    }
    let snap = readable(store)?;
    if snap.chosen().is_some() {
        return Err(Refusal::ValidRecordPresent.into());
    }
    if !proof.remote.can_recreate {
        return Err(Refusal::ConfirmationForAnotherRecord.into());
    }
    let mut build_id = [NO_BUILD_ID; 2];
    build_id[0] = running_build;
    let rec = Record {
        seq: SEQ_FIRST,
        active: Slot::A,
        flags: Slot::A.bootable_flag() | FLAG_FALLBACK_ALLOWED,
        max_fail: MAX_FAIL_DEFAULT,
        commit_time,
        build_id,
    };
    write_confirmed(store, &snap, &rec, || {
        proof.check_live(running, link, &began)
    })?;
    Ok(CommitReport {
        record: rec,
        settled: Ok(()),
    })
}
