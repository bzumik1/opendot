use crate::chosen::{BootInfo, BootReason};
use crate::record::{
    BuildId, FLAG_FALLBACK_ALLOWED, MAX_FAIL_DEFAULT, Record, RecordError, SEQ_FIRST,
};
use crate::seq;
use crate::slot::Slot;
use crate::snapshot::{Copy, Snapshot};
use crate::store::{IoError, RecordStore};

pub type BootId = [u8; 16];
pub type Sha256 = [u8; 32];

const NO_BUILD_ID: BuildId = [0; 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCheck {
    FitHash,
    RootfsHash,
    FitRootfsId,
    ZeroBuildId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthCheck {
    BootCompleted,
    Network,
    Sshd,
    Agent,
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
    RecordContradictsBoot { running: Slot, committed: Slot },
    RecordChangedSinceLease,
    TargetNotBootable,
    NoBuildId,
    BuildMismatch,
    Image(ImageCheck),
    HealthFromAnotherBoot,
    Unhealthy(HealthCheck),
    ConfirmationFromAnotherBoot,
    ConfirmationForAnotherSystem,
    ApprovalFromAnotherBoot,
    AlreadyCommitted,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageEvidence {
    pub manifest_fit_sha256: Sha256,
    pub manifest_rootfs_sha256: Sha256,
    pub readback_fit_sha256: Sha256,
    pub readback_rootfs_sha256: Sha256,
    pub fit_rootfs_id: BuildId,
}

impl ImageEvidence {
    pub fn build_id(&self) -> Result<BuildId, ImageCheck> {
        if self.readback_fit_sha256 != self.manifest_fit_sha256 {
            return Err(ImageCheck::FitHash);
        }
        if self.readback_rootfs_sha256 != self.manifest_rootfs_sha256 {
            return Err(ImageCheck::RootfsHash);
        }
        let mut id = NO_BUILD_ID;
        id.copy_from_slice(&self.readback_rootfs_sha256[..8]);
        if id == NO_BUILD_ID {
            return Err(ImageCheck::ZeroBuildId);
        }
        if self.fit_rootfs_id != id {
            return Err(ImageCheck::FitRootfsId);
        }
        Ok(id)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrialRequest {
    slot: Slot,
    seq: u32,
    build_id: BuildId,
}

impl TrialRequest {
    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn seq(&self) -> u32 {
        self.seq
    }

    pub fn build_id(&self) -> BuildId {
        self.build_id
    }

    pub fn reboot_argument(&self) -> &'static str {
        match self.slot {
            Slot::A => "try-a",
            Slot::B => "try-b",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootIdentity {
    pub boot_id: BootId,
    pub slot: Slot,
    pub record_seq: u32,
    pub build_id: BuildId,
}

impl BootIdentity {
    pub fn new(boot: &BootInfo, boot_id: &BootId, build_id: BuildId) -> BootIdentity {
        BootIdentity {
            boot_id: *boot_id,
            slot: boot.slot,
            record_seq: boot.record_seq,
            build_id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalHealth {
    pub boot_id: BootId,
    pub boot_completed: bool,
    pub network: bool,
    pub sshd: bool,
    pub agent: bool,
}

impl LocalHealth {
    fn check(&self, boot_id: &BootId) -> Result<(), Refusal> {
        if self.boot_id != *boot_id {
            return Err(Refusal::HealthFromAnotherBoot);
        }
        for (ok, check) in [
            (self.boot_completed, HealthCheck::BootCompleted),
            (self.network, HealthCheck::Network),
            (self.sshd, HealthCheck::Sshd),
            (self.agent, HealthCheck::Agent),
        ] {
            if !ok {
                return Err(Refusal::Unhealthy(check));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteConfirmation {
    pub seen: BootIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proof {
    pub health: LocalHealth,
    pub remote: RemoteConfirmation,
}

impl Proof {
    fn check(&self, running: &BootIdentity) -> Result<(), Refusal> {
        if self.remote.seen.boot_id != running.boot_id {
            return Err(Refusal::ConfirmationFromAnotherBoot);
        }
        if self.remote.seen != *running {
            return Err(Refusal::ConfirmationForAnotherSystem);
        }
        self.health.check(&running.boot_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperatorApproval {
    pub boot_id: BootId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitReport {
    pub record: Record,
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

fn writable(store: &mut dyn RecordStore) -> Result<(Snapshot, Record), TxnError> {
    let snap = readable(store)?;
    let rec = *snap.newest().ok_or(Refusal::NoValidRecord)?;
    if !snap.consistent() {
        return Err(Refusal::RecordsDiverge.into());
    }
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
    let snap = loaded(store)?;
    let chosen = snap.chosen().ok_or(Refusal::NoValidRecord)?;
    let Copy::Valid { record, raw } = &snap.copies[chosen] else {
        return Err(Refusal::NoValidRecord.into());
    };
    require_agrees_with_boot(boot, record)?;
    let Some(stale) = snap.stale() else {
        return Ok(RepairReport::Consistent { seq: record.seq });
    };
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
    require_committed_boot(boot)?;
    if target == boot.slot {
        return Err(Refusal::TargetIsRunning.into());
    }
    let (snap, rec) = writable(store)?;
    require_running_committed(boot, &rec)?;
    if !rec.is_bootable(target) {
        return Ok(InactiveSlotLease {
            slot: target,
            seq: rec.seq,
        });
    }
    let mut next = successor(&rec);
    next.flags &= !target.bootable_flag();
    next.build_id[usize::from(target.index())] = NO_BUILD_ID;
    write_record(store, &snap, &next)?;
    Ok(InactiveSlotLease {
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
    require_committed_boot(boot)?;
    if lease.slot == boot.slot {
        return Err(Refusal::TargetIsRunning.into());
    }
    let (snap, rec) = writable(store)?;
    require_running_committed(boot, &rec)?;
    if rec.seq != lease.seq || rec.is_bootable(lease.slot) {
        return Err(Refusal::RecordChangedSinceLease.into());
    }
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
    build_id: BuildId,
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
    require_build(&rec, target, build_id)?;
    Ok(TrialRequest {
        slot: target,
        seq: rec.seq,
        build_id,
    })
}

pub fn commit_trial(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    boot_id: &BootId,
    proof: &Proof,
    running_build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    if !boot.trial || boot.reason != BootReason::Trial {
        return Err(Refusal::NotAnUpdateTrial.into());
    }
    proof.check(&BootIdentity::new(boot, boot_id, running_build))?;
    let (snap, rec) = writable(store)?;
    let running = boot.slot;
    if rec.active == running {
        return Err(Refusal::AlreadyCommitted.into());
    }
    if rec.seq != boot.record_seq {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    if !rec.is_bootable(running) {
        return Err(Refusal::TargetNotBootable.into());
    }
    require_build(&rec, running, running_build)?;
    let mut next = successor(&rec);
    next.active = running;
    next.flags |= running.bootable_flag() | running.other().bootable_flag();
    next.commit_time = commit_time;
    write_record(store, &snap, &next)?;
    Ok(CommitReport { record: next })
}

pub fn adopt_running(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    boot_id: &BootId,
    approval: &OperatorApproval,
    proof: &Proof,
    running_build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    if boot.trial {
        return Err(Refusal::TrialBoot.into());
    }
    if !matches!(boot.reason, BootReason::Fallback | BootReason::BothFailing) {
        return Err(Refusal::NotInFallback.into());
    }
    if approval.boot_id != *boot_id {
        return Err(Refusal::ApprovalFromAnotherBoot.into());
    }
    proof.check(&BootIdentity::new(boot, boot_id, running_build))?;
    let (snap, rec) = writable(store)?;
    let running = boot.slot;
    if rec.active == running {
        return Err(Refusal::NotInFallback.into());
    }
    if rec.seq != boot.record_seq {
        return Err(Refusal::RecordChangedSinceBoot {
            at_boot: boot.record_seq,
            now: rec.seq,
        }
        .into());
    }
    if !rec.is_bootable(running) {
        return Err(Refusal::TargetNotBootable.into());
    }
    require_build(&rec, running, running_build)?;
    let mut next = successor(&rec);
    next.active = running;
    next.flags = running.bootable_flag() | (rec.flags & FLAG_FALLBACK_ALLOWED);
    next.commit_time = commit_time;
    write_record(store, &snap, &next)?;
    Ok(CommitReport { record: next })
}

pub fn recreate(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    boot_id: &BootId,
    proof: &Proof,
    running_build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    if boot.trial {
        return Err(Refusal::TrialBoot.into());
    }
    if boot.reason != BootReason::NoRecord {
        return Err(Refusal::BootReason(boot.reason).into());
    }
    if boot.slot != Slot::A {
        return Err(Refusal::NotSlotA.into());
    }
    proof.check(&BootIdentity::new(boot, boot_id, running_build))?;
    if running_build == NO_BUILD_ID {
        return Err(Refusal::NoBuildId.into());
    }
    let snap = readable(store)?;
    if snap.chosen().is_some() {
        return Err(Refusal::ValidRecordPresent.into());
    }
    let mut build_id = [NO_BUILD_ID; 2];
    build_id[0] = running_build;
    let rec = Record {
        seq: SEQ_FIRST,
        active: Slot::A,
        flags: Slot::A.bootable_flag(),
        max_fail: MAX_FAIL_DEFAULT,
        commit_time,
        build_id,
    };
    write_record(store, &snap, &rec)?;
    Ok(CommitReport { record: rec })
}
