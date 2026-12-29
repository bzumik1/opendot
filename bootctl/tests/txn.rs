mod common;

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::mem::{Fault, MemStore, OpKind};
use bootctl::record::{self, BuildId, FLAG_FALLBACK_ALLOWED};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::txn::{
    self, BootView, HealthCheck, ImageCheck, OperatorApproval, Proof, Refusal, RepairReport,
    TxnError,
};
use bootctl::uboot::{self, Inputs, Key, RawRecord};
use common::{build, evidence, identity, info, proof, proof_of, record, running_as};

fn store(seq: u32, active: Slot) -> MemStore {
    let enc = record(seq, active, [build(1), build(2)]).encode().unwrap();
    MemStore::with_copies(enc.clone(), enc)
}

fn refused(r: Result<impl std::fmt::Debug, TxnError>) -> Refusal {
    match r {
        Err(TxnError::Refused(x)) => x,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn changes(s: &MemStore) -> Vec<usize> {
    s.log
        .iter()
        .filter(|o| o.kind == OpKind::Change)
        .map(|o| o.lnum)
        .collect()
}

fn id(n: u8) -> [u8; 16] {
    [n; 16]
}

fn conf(boot: &BootInfo, n: u8, build: BuildId) -> Proof {
    proof(boot, &id(n), build)
}

fn newest(s: &mut MemStore) -> record::Record {
    *Snapshot::load(s).newest().unwrap()
}

#[test]
fn w1_clears_the_target_and_writes_leb1_first_on_a_tie() {
    let mut s = store(4, Slot::A);
    let lease = txn::begin_update(&mut s, &info(Slot::A, BootReason::Normal, 4), Slot::B).unwrap();
    assert_eq!(lease.slot(), Slot::B);
    assert_eq!(lease.seq(), 5);
    assert_eq!(changes(&s), vec![1, 0]);
    let r = newest(&mut s);
    assert!(!r.is_bootable(Slot::B));
    assert_eq!(r.build_id[1], [0; 8]);
    assert_eq!(s.lebs[0], s.lebs[1]);
}

#[test]
fn w1_is_idempotent_without_writes() {
    let mut s = store(4, Slot::A);
    let boot = info(Slot::A, BootReason::Normal, 4);
    txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    s.log.clear();
    let lease = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    assert_eq!(lease.seq(), 5);
    assert!(changes(&s).is_empty());
}

#[test]
fn write_order_puts_the_older_or_invalid_copy_first() {
    let new = record(9, Slot::A, [build(1), build(2)]).encode().unwrap();
    let old = record(8, Slot::A, [build(1), build(2)]).encode().unwrap();
    let bad = vec![0xff; record::LEB_SIZE];
    let order = |c0: &Vec<u8>, c1: &Vec<u8>| {
        Snapshot::load(&mut MemStore::with_copies(c0.clone(), c1.clone())).write_order()
    };
    assert_eq!(order(&new, &old), [1, 0]);
    assert_eq!(order(&old, &new), [0, 1]);
    assert_eq!(order(&new, &bad), [1, 0]);
    assert_eq!(order(&bad, &new), [0, 1]);
    assert_eq!(order(&new, &new), [1, 0]);
    assert_eq!(order(&bad, &bad), [1, 0]);
    let mut s = MemStore::with_copies(new, old);
    assert_eq!(
        txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 9)).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 9 }
    );
    assert_eq!(changes(&s), vec![1]);
}

#[test]
fn begin_update_refusals() {
    let mut s = store(4, Slot::A);
    assert_eq!(
        refused(txn::begin_update(
            &mut s,
            &info(Slot::A, BootReason::Normal, 4),
            Slot::A
        )),
        Refusal::TargetIsRunning
    );
    assert_eq!(
        refused(txn::begin_update(
            &mut s,
            &info(Slot::B, BootReason::Trial, 4),
            Slot::A
        )),
        Refusal::TrialBoot
    );
    for reason in [
        BootReason::Fallback,
        BootReason::FallbackLoadFailed,
        BootReason::BothFailing,
        BootReason::Manual,
        BootReason::NoRecord,
    ] {
        assert_eq!(
            refused(txn::begin_update(
                &mut s,
                &info(Slot::A, reason, 4),
                Slot::B
            )),
            Refusal::BootReason(reason)
        );
    }
    assert_eq!(
        refused(txn::begin_update(
            &mut s,
            &info(Slot::B, BootReason::Normal, 4),
            Slot::A
        )),
        Refusal::NotRunningCommitted {
            running: Slot::B,
            committed: Slot::A
        }
    );
    assert!(changes(&s).is_empty());
}

#[test]
fn writes_fail_closed_on_unreadable_or_divergent_copies() {
    let boot = info(Slot::A, BootReason::Normal, 4);
    let mut s = store(4, Slot::A);
    s.inject(1, bootctl::mem::Fault::ReadFails);
    assert_eq!(
        refused(txn::begin_update(&mut s, &boot, Slot::B)),
        Refusal::Unreadable
    );
    assert!(changes(&s).is_empty());
    let mut s = store(4, Slot::A);
    s.lebs[1][20] ^= 1;
    assert_eq!(
        refused(txn::begin_update(&mut s, &boot, Slot::B)),
        Refusal::RecordsDiverge
    );
    let mut s = MemStore::erased();
    assert_eq!(
        refused(txn::begin_update(&mut s, &boot, Slot::B)),
        Refusal::NoValidRecord
    );
    assert_eq!(
        refused(txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 4))),
        Refusal::NoValidRecord
    );
}

#[test]
fn equal_seq_divergent_copies_are_repaired_towards_leb0_as_uboot_reads_it() {
    let a = record(6, Slot::A, [build(1), build(2)]).encode().unwrap();
    let b = record(6, Slot::B, [build(1), build(2)]).encode().unwrap();
    let mut s = MemStore::with_copies(a.clone(), b);
    assert_eq!(Snapshot::load(&mut s).chosen(), Some(0));
    assert_eq!(
        txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 6)).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 6 }
    );
    assert_eq!(s.lebs[1], a);
}

type Mutation = fn(&mut txn::ImageEvidence);

#[test]
fn mark_installed_checks_fit_and_rootfs() {
    let boot = info(Slot::A, BootReason::Normal, 4);
    let cases: [(Mutation, ImageCheck); 7] = [
        (|e| e.readback.fit_sha256[3] ^= 1, ImageCheck::FitHash),
        (
            |e| e.readback.system.sha256[31] ^= 1,
            ImageCheck::RootfsHash,
        ),
        (|e| e.readback.system.bytes += 4096, ImageCheck::RootfsHash),
        (|e| e.fit_system.sha256[31] ^= 1, ImageCheck::FitSystem),
        (|e| e.fit_system.bytes += 4096, ImageCheck::FitSystem),
        (
            |e| {
                e.readback.system.sha256 = [0; 32];
                e.manifest.system.sha256 = [0; 32];
            },
            ImageCheck::ZeroBuildId,
        ),
        (
            |e| {
                e.readback.fit_sha256 = [0; 32];
                e.manifest.fit_sha256 = [0; 32];
            },
            ImageCheck::ZeroBuildId,
        ),
    ];
    for (mutate, check) in cases {
        let mut s = store(4, Slot::A);
        let lease = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
        let mut e = evidence(build(9));
        mutate(&mut e);
        s.log.clear();
        assert_eq!(
            refused(txn::mark_installed(&mut s, &boot, lease, &e)),
            Refusal::Image(check)
        );
        assert!(changes(&s).is_empty());
        assert!(!newest(&mut s).is_bootable(Slot::B));
    }
}

#[test]
fn mark_installed_refuses_a_lease_overtaken_by_another_write() {
    let boot = info(Slot::A, BootReason::Normal, 4);
    let mut s = store(4, Slot::A);
    let stale = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    let lease = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    txn::mark_installed(&mut s, &boot, lease, &evidence(build(9))).unwrap();
    assert_eq!(
        refused(txn::mark_installed(
            &mut s,
            &boot,
            stale,
            &evidence(build(9))
        )),
        Refusal::RecordChangedSinceLease
    );
}

fn installed(seq: u32) -> (MemStore, u32) {
    let boot = info(Slot::A, BootReason::Normal, seq);
    let mut s = store(seq, Slot::A);
    let lease = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    let rec = txn::mark_installed(&mut s, &boot, lease, &evidence(build(9))).unwrap();
    (s, rec.seq)
}

#[test]
fn commit_requires_a_verified_confirmed_update_trial() {
    let (mut s, seq) = installed(4);
    let trial = info(Slot::B, BootReason::Trial, seq);
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &info(Slot::B, BootReason::Key, seq),
            &id(1),
            &conf(&info(Slot::B, BootReason::Key, seq), 1, build(9)),
            build(9),
            0
        )),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &info(Slot::A, BootReason::Normal, seq),
            &id(1),
            &conf(&info(Slot::A, BootReason::Normal, seq), 1, build(9)),
            build(9),
            0
        )),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(&trial, 2, build(9)),
            build(9),
            0
        )),
        Refusal::ConfirmationFromAnotherBoot
    );
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(&trial, 1, build(8)),
            build(8),
            0
        )),
        Refusal::BuildMismatch
    );
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(&trial, 1, [0; 8]),
            [0; 8],
            0
        )),
        Refusal::NoBuildId
    );
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &info(Slot::B, BootReason::Trial, seq - 1),
            &id(1),
            &conf(&info(Slot::B, BootReason::Trial, seq - 1), 1, build(9)),
            build(9),
            0
        )),
        Refusal::RecordChangedSinceBoot {
            at_boot: seq - 1,
            now: seq
        }
    );
    assert!(changes(&s).len() == 4);
    let r = common::commit_trial(
        &mut s,
        &trial,
        &id(1),
        &conf(&trial, 1, build(9)),
        build(9),
        77,
    )
    .unwrap();
    assert_eq!(r.record.active, Slot::B);
    assert!(r.record.is_bootable(Slot::A) && r.record.is_bootable(Slot::B));
    assert!(r.record.fallback_allowed());
    assert_eq!(r.record.commit_time, 77);
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(&trial, 1, build(9)),
            build(9),
            0
        )),
        Refusal::AlreadyCommitted
    );
}

#[test]
fn commit_refuses_a_trial_of_a_slot_cleared_by_w1() {
    let boot = info(Slot::A, BootReason::Normal, 4);
    let mut s = store(4, Slot::A);
    let lease = txn::begin_update(&mut s, &boot, Slot::B).unwrap();
    let trial = info(Slot::B, BootReason::Trial, lease.seq());
    assert_eq!(
        refused(common::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(&trial, 1, build(9)),
            build(9),
            0
        )),
        Refusal::TargetNotBootable
    );
}

#[test]
fn commit_across_seq_wrap_is_chosen_by_uboot() {
    let (mut s, seq) = installed(0xffff_fffc);
    assert_eq!(seq, 0xffff_fffe);
    let trial = info(Slot::B, BootReason::Trial, seq);
    let r = common::commit_trial(
        &mut s,
        &trial,
        &id(1),
        &conf(&trial, 1, build(9)),
        build(9),
        0,
    )
    .unwrap();
    assert_eq!(r.record.seq, 1);
    let snap = Snapshot::load(&mut s);
    let rec = snap.newest().unwrap();
    let d = uboot::decide(&Inputs {
        el: 2,
        reg: 0x0000_c000,
        key: Key::None,
        record_valid: true,
        record: RawRecord {
            seq: rec.seq,
            active_slot: rec.active.index(),
            flags: rec.flags,
            max_fail: rec.max_fail,
        },
    });
    assert_eq!(d.slot, Slot::B);
    assert_eq!(d.seq, 1);
}

#[test]
fn fallback_view_separates_running_and_committed_slot() {
    let mut s = store(6, Slot::A);
    let fb = info(Slot::B, BootReason::Fallback, 6);
    let view = BootView::new(&fb, &Snapshot::load(&mut s));
    assert_eq!(view.running, Slot::B);
    assert_eq!(view.committed, Some(Slot::A));
    assert!(view.degraded);
    assert_eq!(
        refused(txn::begin_update(&mut s, &fb, Slot::A)),
        Refusal::BootReason(BootReason::Fallback)
    );
    let normal_b = info(Slot::B, BootReason::Normal, 6);
    assert_eq!(
        refused(txn::begin_update(&mut s, &normal_b, Slot::A)),
        Refusal::NotRunningCommitted {
            running: Slot::B,
            committed: Slot::A
        }
    );
    let trial = info(Slot::B, BootReason::Trial, 6);
    assert!(!BootView::new(&trial, &Snapshot::load(&mut s)).degraded);
}

#[test]
fn adopt_running_fallback_needs_operator_and_confirmation() {
    let mut s = store(6, Slot::A);
    let fb = info(Slot::B, BootReason::Fallback, 6);
    let ok = OperatorApproval { boot_id: id(3) };
    assert_eq!(
        refused(common::adopt_running(
            &mut s,
            &info(Slot::A, BootReason::Normal, 6),
            &id(3),
            &ok,
            &conf(&info(Slot::A, BootReason::Normal, 6), 3, build(2)),
            build(2),
            0
        )),
        Refusal::NotInFallback
    );
    assert_eq!(
        refused(common::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &OperatorApproval { boot_id: id(4) },
            &conf(&fb, 3, build(2)),
            build(2),
            0
        )),
        Refusal::ApprovalFromAnotherBoot
    );
    assert_eq!(
        refused(common::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &ok,
            &conf(&fb, 4, build(2)),
            build(2),
            0
        )),
        Refusal::ConfirmationFromAnotherBoot
    );
    assert_eq!(
        refused(common::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &ok,
            &conf(&fb, 3, build(1)),
            build(1),
            0
        )),
        Refusal::BuildMismatch
    );
    let r = common::adopt_running(
        &mut s,
        &fb,
        &id(3),
        &ok,
        &conf(&fb, 3, build(2)),
        build(2),
        5,
    )
    .unwrap();
    assert_eq!(r.record.active, Slot::B);
    assert!(!r.record.is_bootable(Slot::A));
    assert_eq!(
        r.record.flags & FLAG_FALLBACK_ALLOWED,
        FLAG_FALLBACK_ALLOWED
    );
    let after = info(Slot::B, BootReason::Normal, r.record.seq);
    let lease = txn::begin_update(&mut s, &after, Slot::A).unwrap();
    assert_eq!(lease.slot(), Slot::A);
}

#[test]
fn adoption_preserves_records_with_unknown_flags() {
    for (active, running, running_build) in
        [(Slot::A, Slot::B, build(2)), (Slot::B, Slot::A, build(1))]
    {
        let mut s = store(4, active);
        s.lebs = s.lebs.map(common::with_unknown_flag);
        let before = s.lebs.clone();
        let fb = info(running, BootReason::Fallback, 4);
        let ok = OperatorApproval { boot_id: id(3) };
        let system = common::running(&fb, &id(3), running_build);
        let seen = Proof {
            health: common::health(&system, common::epoch()),
            remote: common::remote_with(&system, common::epoch(), &mut s),
        };
        assert_eq!(
            refused(common::adopt_running(
                &mut s,
                &fb,
                &id(3),
                &ok,
                &seen,
                running_build,
                5
            )),
            Refusal::Record(record::RecordError::UnknownFlags)
        );
        assert!(changes(&s).is_empty());
        assert_eq!(s.lebs, before);
        assert_eq!(s.lebs[0], s.lebs[1]);
    }
}

#[test]
fn recreate_only_when_both_copies_are_readable_and_invalid() {
    let boot = info(Slot::A, BootReason::NoRecord, 0);
    let mut s = store(6, Slot::A);
    assert_eq!(
        refused(common::recreate(
            &mut s,
            &boot,
            &id(1),
            &conf(&boot, 1, build(1)),
            build(1),
            0
        )),
        Refusal::ValidRecordPresent
    );
    let mut s = MemStore::erased();
    s.inject(0, bootctl::mem::Fault::ReadFails);
    assert_eq!(
        refused(common::recreate(
            &mut s,
            &boot,
            &id(1),
            &conf(&boot, 1, build(1)),
            build(1),
            0
        )),
        Refusal::Unreadable
    );
    let mut s = MemStore::erased();
    assert_eq!(
        refused(common::recreate(
            &mut s,
            &info(Slot::B, BootReason::Key, 0),
            &id(1),
            &conf(&info(Slot::B, BootReason::Key, 0), 1, build(1)),
            build(1),
            0
        )),
        Refusal::TrialBoot
    );
    assert_eq!(
        refused(common::recreate(
            &mut s,
            &boot,
            &id(1),
            &conf(&boot, 2, build(1)),
            build(1),
            0
        )),
        Refusal::ConfirmationFromAnotherBoot
    );
    let r = common::recreate(
        &mut s,
        &boot,
        &id(1),
        &conf(&boot, 1, build(1)),
        build(1),
        0,
    )
    .unwrap();
    assert_eq!(r.record.seq, 1);
    assert_eq!(r.record.active, Slot::A);
    assert!(!r.record.is_bootable(Slot::B));
    assert_eq!(changes(&s), vec![1, 0]);
}

#[test]
fn repair_rewrites_an_unreadable_copy_from_the_readable_one() {
    for lnum in 0..2 {
        let mut s = store(4, Slot::A);
        let good = s.lebs[1 - lnum].clone();
        s.lebs[lnum] = vec![0u8; record::LEB_SIZE];
        s.inject(lnum as u64, bootctl::mem::Fault::ReadFails);
        assert_eq!(
            txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 4)).unwrap(),
            RepairReport::Repaired { lnum, seq: 4 }
        );
        assert_eq!(s.lebs[lnum], good);
        assert_eq!(changes(&s), vec![lnum]);
    }
}

const BAD_CRC: Fault = Fault::ReadCorrupt { offset: 20, xor: 1 };

struct Noting<'a>(&'a mut MemStore, bootctl::Seen);

impl bootctl::RecordStore for Noting<'_> {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, bootctl::IoError> {
        let read = self.0.read(lnum);
        self.1.note(lnum, &read);
        read
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), bootctl::IoError> {
        self.0.change(lnum, data)
    }
}

struct Passes {
    auto: txn::AutoRepair,
    store: MemStore,
    boot: BootInfo,
    start: std::time::Instant,
}

impl Passes {
    fn new(store: MemStore, seq: u32) -> Self {
        Passes {
            auto: txn::AutoRepair::default(),
            store,
            boot: info(Slot::A, BootReason::Normal, seq),
            start: std::time::Instant::now(),
        }
    }

    fn at(&mut self, seconds: u64, unreadable: &[usize]) -> Result<RepairReport, TxnError> {
        self.with(seconds, Fault::ReadFails, unreadable)
    }

    fn with(
        &mut self,
        seconds: u64,
        fault: Fault,
        copies: &[usize],
    ) -> Result<RepairReport, TxnError> {
        self.fail(fault, copies);
        let now = self.start + std::time::Duration::from_secs(seconds);
        let mut store = Noting(&mut self.store, self.auto.seen().clone());
        self.auto.repair(&mut store, &self.boot, now)
    }

    fn fail(&mut self, fault: Fault, copies: &[usize]) {
        for &lnum in copies {
            let next = self.store.ops() + lnum as u64;
            self.store.inject(next, fault);
        }
    }

    fn another_request(&mut self) {
        Snapshot::load(&mut Noting(&mut self.store, self.auto.seen().clone()));
    }

    fn unreadable_at(&mut self, seconds: u64, unreadable: &[usize]) {
        assert_eq!(refused(self.at(seconds, unreadable)), Refusal::Unreadable);
        assert!(changes(&self.store).is_empty());
    }
}

#[test]
fn automatic_repair_counts_only_spaced_reads_of_one_unreadable_copy() {
    for lnum in 0..2 {
        let mut torn = store(4, Slot::A);
        let good = torn.lebs[1 - lnum].clone();
        torn.lebs[lnum] = vec![0u8; record::LEB_SIZE];
        let mut p = Passes::new(torn, 4);
        for seconds in [0, 1, 2, 3, 4, 5, 6, 9] {
            p.unreadable_at(seconds, &[lnum]);
        }
        assert_eq!(
            p.at(10, &[lnum]).unwrap(),
            RepairReport::Repaired { lnum, seq: 4 }
        );
        assert_eq!(p.store.lebs, [good.clone(), good]);
    }
}

#[test]
fn automatic_repair_starts_counting_again_after_any_other_result() {
    let mut p = Passes::new(store(4, Slot::A), 4);
    p.unreadable_at(0, &[1]);
    p.unreadable_at(10, &[1]);
    p.unreadable_at(20, &[0]);
    p.unreadable_at(30, &[0]);
    p.unreadable_at(40, &[1]);
    p.unreadable_at(50, &[0]);
    p.unreadable_at(60, &[0]);
    assert_eq!(p.at(70, &[]).unwrap(), RepairReport::Consistent { seq: 4 });
    p.unreadable_at(80, &[0]);
    p.unreadable_at(90, &[0]);
}

#[test]
fn automatic_repair_does_not_start_again_when_the_good_copy_fails_too() {
    for lnum in 0..2 {
        let mut torn = store(4, Slot::A);
        torn.lebs[lnum][30..].fill(0xff);
        let mut p = Passes::new(torn, 4);
        assert_eq!(refused(p.at(0, &[])), Refusal::RecordsDiverge);
        p.unreadable_at(5, &[1 - lnum]);
        assert_eq!(refused(p.at(15, &[])), Refusal::RecordsDiverge);
        p.unreadable_at(35, &[1 - lnum]);
        assert_eq!(
            p.at(75, &[]).unwrap(),
            RepairReport::Repaired { lnum, seq: 4 }
        );
    }
}

#[test]
fn automatic_repair_keeps_a_copy_it_has_once_refused_to_overwrite() {
    let copy = |seq| record(seq, Slot::A, [build(1), build(2)]).encode().unwrap();
    let flags = Refusal::Record(record::RecordError::UnknownFlags);
    for lnum in 0..2 {
        for fault in [Fault::ReadFails, BAD_CRC] {
            let mut lebs = [copy(4), copy(4)];
            lebs[lnum] = common::with_unknown_flag(copy(3));
            let [copy0, copy1] = lebs.clone();
            let mut p = Passes::new(MemStore::with_copies(copy0, copy1), 4);
            p.unreadable_at(0, &[lnum]);
            assert_eq!(refused(p.at(10, &[])), flags);
            for seconds in [20, 30, 40, 50] {
                assert_eq!(refused(p.with(seconds, fault, &[lnum])), flags);
            }
            assert_eq!(p.store.lebs, lebs);
        }
    }
}

#[test]
fn automatic_repair_remembers_a_copy_read_while_the_other_one_failed() {
    let copy = record(5, Slot::A, [build(1), build(2)]).encode().unwrap();
    for fault in [Fault::ReadFails, BAD_CRC] {
        let flagged = common::with_unknown_flag(copy.clone());
        let mut p = Passes::new(MemStore::with_copies(flagged.clone(), copy.clone()), 5);
        p.unreadable_at(0, &[1]);
        for seconds in [5, 15, 35, 75, 135] {
            assert_eq!(
                refused(p.with(seconds, fault, &[0])),
                Refusal::RecordsDiverge
            );
        }
        assert_eq!(p.store.lebs, [flagged, copy.clone()]);
    }
}

#[test]
fn automatic_repair_does_not_put_an_older_record_over_a_newer_one_it_has_read() {
    let copy = |seq| record(seq, Slot::A, [build(1), build(2)]).encode().unwrap();
    let mut p = Passes::new(MemStore::with_copies(copy(6), copy(5)), 5);
    p.unreadable_at(0, &[1]);
    for seconds in [10, 20, 30, 40] {
        assert_eq!(refused(p.at(seconds, &[0])), Refusal::RecordsDiverge);
    }
    assert_eq!(
        p.at(50, &[]).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 6 }
    );
}

#[test]
fn automatic_repair_replaces_a_damaged_copy_in_the_third_pass() {
    for (lnum, seq) in [(0, 4), (1, 4), (0, 0), (1, 0)] {
        let mut torn = store(4, Slot::A);
        torn.lebs[lnum][30..].fill(0xff);
        let mut p = Passes::new(torn, seq);
        for seconds in [0, 5, 9] {
            assert_eq!(refused(p.at(seconds, &[])), Refusal::RecordsDiverge);
            assert!(changes(&p.store).is_empty());
        }
        assert_eq!(
            p.at(15, &[]).unwrap(),
            RepairReport::Repaired { lnum, seq: 4 }
        );
        assert_eq!(p.store.lebs[0], p.store.lebs[1]);
    }
}

#[test]
fn automatic_repair_never_writes_over_an_unreadable_copy_after_a_boot_without_a_sequence() {
    let mut p = Passes::new(store(4, Slot::A), 0);
    for seconds in [0, 10, 20, 30] {
        p.unreadable_at(seconds, &[1]);
    }
}

const PASSES: usize = 4;

struct Order {
    passes: usize,
    restart: usize,
    request: Option<(usize, usize)>,
}

fn overwrites_flags_only_by_the_named_risk(
    flagged: usize,
    lebs: &[Vec<u8>; 2],
    (plain_seq, boot_seq): (u32, u32),
    order: &Order,
) -> bool {
    let [copy0, copy1] = lebs.clone();
    let reads = |step: usize| {
        let read = [None, Some(Fault::ReadFails), Some(BAD_CRC)];
        [read[step % 3], read[step / 3]]
    };
    let fail = |p: &mut Passes, faults: [Option<Fault>; 2]| {
        for (lnum, fault) in faults.into_iter().enumerate() {
            if let Some(fault) = fault {
                p.fail(fault, &[lnum]);
            }
        }
    };
    let mut p = Passes::new(MemStore::with_copies(copy0, copy1), boot_seq);
    let (mut lost, mut known) = (0, false);
    for pass in 0..PASSES {
        if order.restart > 0 && pass == order.restart {
            p.auto = txn::AutoRepair::default();
            (lost, known) = (0, false);
        }
        if let Some((_, step)) = order.request.filter(|(before, _)| *before == pass) {
            let faults = reads(step);
            fail(&mut p, faults);
            p.another_request();
            known |= faults[flagged].is_none();
        }
        let faults = reads(order.passes / 9usize.pow(pass as u32) % 9);
        known |= faults[flagged].is_none();
        lost = match (faults[flagged], faults[1 - flagged]) {
            (Some(_), None) => lost + 1,
            (Some(_), Some(_)) => lost,
            (None, _) => 0,
        };
        let same = p.store.lebs[1 - flagged] == lebs[flagged];
        let countable = faults[1 - flagged].is_none();
        let named_risk = countable && lost >= 3 && !known && !same && plain_seq >= boot_seq;
        fail(&mut p, faults);
        let _ = p.at(10 * pass as u64, &[]);
        let overwritten = p.store.lebs[flagged] != lebs[flagged];
        assert_eq!(
            overwritten, named_risk,
            "copy {flagged}, sequence {plain_seq}, boot {boot_seq}, passes {}, restart {}, \
             request {:?}, pass {pass}",
            order.passes, order.restart, order.request
        );
        if overwritten {
            return true;
        }
    }
    false
}

#[test]
fn automatic_repair_loses_unknown_flags_only_after_three_lost_reads_and_no_good_one() {
    let requests: Vec<_> = std::iter::once(None)
        .chain((0..PASSES).flat_map(|before| [0, 1, 3].map(|step| Some((before, step)))))
        .collect();
    let requests = &requests;
    let written: usize = std::thread::scope(|scope| {
        let runs: Vec<_> = [0, 1]
            .into_iter()
            .flat_map(|flagged| {
                [(4, 4), (4, 5), (5, 5), (6, 5), (6, 6)].map(|(plain, boot)| (flagged, plain, boot))
            })
            .map(|(flagged, plain, boot)| {
                scope.spawn(move || {
                    let copy = |seq| record(seq, Slot::A, [build(1), build(2)]).encode().unwrap();
                    let kept = common::with_unknown_flag(copy(5));
                    let mut lebs = [kept.clone(), kept];
                    lebs[1 - flagged] = copy(plain);
                    let mut written = 0;
                    for passes in 0..9usize.pow(PASSES as u32) {
                        for restart in 0..PASSES {
                            let in_time = |request: &&Option<(usize, usize)>| {
                                request.is_none_or(|(before, _)| restart == 0 || before < restart)
                            };
                            for &request in requests.iter().filter(in_time) {
                                let order = Order {
                                    passes,
                                    restart,
                                    request,
                                };
                                written += usize::from(overwrites_flags_only_by_the_named_risk(
                                    flagged,
                                    &lebs,
                                    (plain, boot),
                                    &order,
                                ));
                            }
                        }
                    }
                    written
                })
            })
            .collect();
        runs.into_iter().map(|run| run.join().unwrap()).sum()
    });
    assert!(written > 0);
}

#[test]
fn repair_does_not_write_over_a_copy_with_unknown_flags() {
    let copy = |seq| record(seq, Slot::A, [build(1), build(2)]).encode().unwrap();
    for (lnum, seq) in [(1, 4), (0, 3), (1, 3)] {
        let mut lebs = [copy(4), copy(4)];
        lebs[lnum] = common::with_unknown_flag(copy(seq));
        let [copy0, copy1] = lebs.clone();
        let mut s = MemStore::with_copies(copy0, copy1);
        assert_eq!(
            refused(txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 4))),
            Refusal::Record(record::RecordError::UnknownFlags),
            "copy {lnum}, sequence {seq}"
        );
        assert!(changes(&s).is_empty());
        assert_eq!(s.lebs, lebs);
    }
}

#[test]
fn repair_copies_a_newer_record_with_unknown_flags_unchanged() {
    let old = record(4, Slot::A, [build(1), build(2)]).encode().unwrap();
    let new = common::with_unknown_flag(record(5, Slot::A, [build(1), build(2)]).encode().unwrap());
    for lnum in 0..2 {
        let mut lebs = [new.clone(), new.clone()];
        lebs[lnum] = old.clone();
        let [copy0, copy1] = lebs;
        let mut s = MemStore::with_copies(copy0, copy1);
        assert_eq!(
            txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 5)).unwrap(),
            RepairReport::Repaired { lnum, seq: 5 }
        );
        assert_eq!(s.lebs, [new.clone(), new.clone()]);
    }
}

#[test]
fn repair_never_moves_the_record_behind_what_uboot_booted() {
    let new = record(9, Slot::B, [build(1), build(9)]).encode().unwrap();
    let old = record(8, Slot::A, [build(1), build(9)]).encode().unwrap();
    let mut s = MemStore::with_copies(old.clone(), new);
    s.inject(1, bootctl::mem::Fault::ReadCorrupt { offset: 12, xor: 1 });
    assert_eq!(
        refused(txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 9))),
        Refusal::RecordOlderThanBoot { at_boot: 9, now: 8 }
    );
    assert!(changes(&s).is_empty());
    let mut s = MemStore::with_copies(old, vec![0xff; record::LEB_SIZE]);
    assert_eq!(
        txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 8)).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 8 }
    );
    assert!(matches!(
        txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 100)),
        Err(TxnError::Refused(Refusal::RecordOlderThanBoot { .. }))
    ));
}

#[test]
fn repair_refuses_a_record_that_contradicts_the_boot() {
    let a = record(6, Slot::A, [build(1), build(2)]).encode().unwrap();
    let b = record(6, Slot::B, [build(1), build(2)]).encode().unwrap();
    let mut s = MemStore::with_copies(a, b);
    s.inject(0, bootctl::mem::Fault::ReadFails);
    assert_eq!(
        refused(txn::repair(&mut s, &info(Slot::A, BootReason::Normal, 6))),
        Refusal::RecordContradictsBoot {
            running: Slot::A,
            committed: Slot::B
        }
    );
    assert!(changes(&s).is_empty());
}

#[test]
fn a_trial_needs_a_verified_pair_that_names_the_build() {
    for x in Slot::ALL {
        let y = x.other();
        let boot = info(x, BootReason::Normal, 4);
        let mut s = store(4, x);
        let lease = txn::begin_update(&mut s, &boot, y).unwrap();
        assert_eq!(
            refused(txn::authorize_trial(&mut s, &boot, y, &identity(build(9)))),
            Refusal::TargetNotBootable
        );
        let rec = txn::mark_installed(&mut s, &boot, lease, &evidence(build(9))).unwrap();
        assert_eq!(
            refused(txn::authorize_trial(&mut s, &boot, y, &identity(build(8)))),
            Refusal::BuildMismatch
        );
        assert_eq!(
            refused(txn::authorize_trial(&mut s, &boot, x, &identity(build(9)))),
            Refusal::TargetIsRunning
        );
        assert_eq!(
            refused(txn::authorize_trial(
                &mut s,
                &info(x, BootReason::BothFailing, 4),
                y,
                &identity(build(9))
            )),
            Refusal::BootReason(BootReason::BothFailing)
        );
        assert_eq!(
            refused(txn::authorize_trial(
                &mut s,
                &info(x, BootReason::Normal, rec.seq + 1),
                y,
                &identity(build(9))
            )),
            Refusal::RecordOlderThanBoot {
                at_boot: rec.seq + 1,
                now: rec.seq
            }
        );
        for lnum in 0..2 {
            let mut half = s.clone();
            half.lebs[lnum] = store(4, x).lebs[0].clone();
            assert_eq!(
                refused(txn::authorize_trial(
                    &mut half,
                    &boot,
                    y,
                    &identity(build(9))
                )),
                Refusal::RecordsDiverge
            );
        }
        let request = txn::authorize_trial(&mut s, &boot, y, &identity(build(9))).unwrap();
        assert_eq!(
            (request.slot(), request.seq(), *request.build()),
            (y, rec.seq, identity(build(9)))
        );
        assert_eq!(
            request.reboot_argument(),
            ["try-a", "try-b"][usize::from(y.index())]
        );
    }
}

type HealthChange = fn(&mut txn::LocalHealth);

#[test]
fn commit_needs_health_and_remote_reach_of_this_trial() {
    let (mut s, seq) = installed(4);
    let trial = info(Slot::B, BootReason::Trial, seq);
    let cases: [(HealthChange, Refusal); 3] = [
        (
            |h| h.boot_completed = false,
            Refusal::Unhealthy(HealthCheck::BootCompleted),
        ),
        (|h| h.agent = false, Refusal::Unhealthy(HealthCheck::Agent)),
        (
            |h| {
                let trial = info(Slot::B, BootReason::Trial, 5);
                h.supervisor = common::health(
                    &running_as(&trial, &id(2), &identity(build(9))),
                    common::epoch(),
                )
                .supervisor;
            },
            Refusal::HealthFromAnotherBoot,
        ),
    ];
    s.log.clear();
    for (change, want) in cases {
        let mut p = conf(&trial, 1, build(9));
        change(&mut p.health);
        assert_eq!(
            refused(common::commit_trial(
                &mut s,
                &trial,
                &id(1),
                &p,
                build(9),
                0
            )),
            want
        );
    }

    let mut another_kernel = identity(build(9));
    another_kernel.fit_sha256[31] ^= 1;
    let mut another_tail = identity(build(9));
    another_tail.system.sha256[31] ^= 1;
    let mut another_length = identity(build(9));
    another_length.system.bytes += 4096;
    let failing = BootInfo {
        fail_count: 1,
        ..trial
    };
    let good = identity(build(9));
    for (seen, build_seen) in [
        (info(Slot::A, BootReason::Trial, seq), good),
        (info(Slot::B, BootReason::Trial, seq - 1), good),
        (info(Slot::B, BootReason::Key, seq), good),
        (failing, good),
        (trial, another_kernel),
        (trial, another_tail),
        (trial, another_length),
    ] {
        let mut p = proof_of(&running_as(&seen, &id(1), &build_seen));
        p.health = common::health(&running_as(&trial, &id(1), &good), common::epoch());
        assert_eq!(
            refused(common::commit_trial(
                &mut s,
                &trial,
                &id(1),
                &p,
                build(9),
                0
            )),
            Refusal::ConfirmationForAnotherSystem
        );
    }
    assert!(s.log.is_empty());
    let good = conf(&trial, 1, build(9));
    common::commit_trial(&mut s, &trial, &id(1), &good, build(9), 0).unwrap();
}

#[test]
fn recovery_rejects_a_changed_policy_at_the_same_sequence() {
    let boot = info(Slot::B, BootReason::Fallback, 6);
    let mut before = newest(&mut store(6, Slot::A));
    let proof = common::proof_before(&boot, &id(3), &before);
    before.max_fail += 1;
    let bytes = before.encode().unwrap();
    let mut s = MemStore::with_copies(bytes.clone(), bytes);
    let approval = OperatorApproval { boot_id: id(3) };
    assert_eq!(
        refused(common::adopt_running(
            &mut s,
            &boot,
            &id(3),
            &approval,
            &proof,
            build(2),
            0
        )),
        Refusal::ConfirmationForAnotherRecord
    );
    assert!(changes(&s).is_empty());
    common::adopt_running(
        &mut s,
        &boot,
        &id(3),
        &approval,
        &common::proof_before(&boot, &id(3), &before),
        build(2),
        0,
    )
    .unwrap();
}

#[test]
fn recovery_without_a_boot_sequence_requires_two_reads_before_repair() {
    for reason in BootReason::ALL {
        if reason == BootReason::Trial {
            continue;
        }
        let boot = info(Slot::A, reason, 0);
        for index in 0..2 {
            let mut s = store(6, Slot::A);
            s.lebs[index] = store(7, Slot::B).lebs[index].clone();
            s.inject(index as u64, bootctl::mem::Fault::ReadFails);
            assert_eq!(
                refused(txn::repair(&mut s, &boot)),
                Refusal::Unreadable,
                "{reason:?}"
            );
            assert!(changes(&s).is_empty());
            s.clear_faults();
            assert_eq!(
                txn::repair(&mut s, &boot),
                Ok(RepairReport::Repaired {
                    lnum: 1 - index,
                    seq: 7
                }),
                "{reason:?}"
            );
        }
    }
}

#[test]
fn a_boot_without_a_record_sequence_starts_no_update_and_no_trial() {
    for reason in [
        BootReason::Normal,
        BootReason::TrialFailed,
        BootReason::TrialLoadFailed,
    ] {
        let boot = info(Slot::A, reason, 0);
        let known = info(Slot::A, reason, 4);

        let mut s = store(4, Slot::A);
        assert_eq!(
            refused(txn::begin_update(&mut s, &boot, Slot::B)),
            Refusal::NoBootSequence
        );
        assert_eq!(
            refused(txn::begin_verified_update(
                &mut s,
                &running_as(&boot, &id(1), &identity(build(1))),
                Slot::B,
                &identity(build(1))
            )),
            Refusal::NoBootSequence
        );
        assert_eq!(
            refused(txn::authorize_trial(
                &mut s,
                &boot,
                Slot::B,
                &identity(build(2))
            )),
            Refusal::NoBootSequence
        );
        assert!(changes(&s).is_empty());

        let lease = txn::begin_update(&mut s, &known, Slot::B).unwrap();
        s.log.clear();
        assert_eq!(
            refused(txn::begin_update(&mut s, &boot, Slot::B)),
            Refusal::NoBootSequence
        );
        assert_eq!(
            refused(lease.recheck(&mut s, &boot)),
            Refusal::NoBootSequence
        );
        assert_eq!(
            refused(txn::mark_installed(
                &mut s,
                &boot,
                lease,
                &evidence(build(9))
            )),
            Refusal::NoBootSequence
        );
        assert!(changes(&s).is_empty());
    }
}

#[test]
fn a_failed_trial_without_a_readable_record_needs_another_boot_before_an_update() {
    let mut s = store(4, Slot::A);
    let failed = uboot::decide(&Inputs {
        el: 2,
        reg: uboot::reg_compose(0, uboot::state(Slot::B, uboot::Kind::Trial), 0),
        key: Key::None,
        record_valid: false,
        record: RawRecord::default(),
    });
    let boot = failed.boot_info().unwrap();
    assert_eq!(boot, info(Slot::A, BootReason::TrialFailed, 0));
    assert_eq!(
        txn::repair(&mut s, &boot),
        Ok(RepairReport::Consistent { seq: 4 })
    );
    assert_eq!(
        refused(txn::begin_update(&mut s, &boot, Slot::B)),
        Refusal::NoBootSequence
    );
    assert!(changes(&s).is_empty());
}

#[test]
fn the_lease_covers_both_complete_copies_even_at_the_same_sequence() {
    for active in Slot::ALL {
        let target = active.other();
        for reused in [false, true] {
            for what in ["fallback", "limit", "build", "time", "padding"] {
                let boot = info(active, BootReason::Normal, record::SEQ_LAST);
                let mut s = store(boot.record_seq, active);
                if reused {
                    txn::begin_update(&mut s, &boot, target).unwrap();
                }
                let lease = txn::begin_update(&mut s, &boot, target).unwrap();
                assert_eq!(lease.seq(), record::SEQ_FIRST);
                let mut changed = newest(&mut s);
                match what {
                    "fallback" => changed.flags ^= FLAG_FALLBACK_ALLOWED,
                    "limit" => changed.max_fail = 6,
                    "build" => changed.build_id[active.index() as usize] = build(7),
                    "time" => changed.commit_time ^= 1,
                    "padding" => (),
                    _ => unreachable!(),
                }
                let mut raw = changed.encode().unwrap();
                if what == "padding" {
                    raw[record::LEB_SIZE - 1] ^= 1;
                }
                let mut s = MemStore::with_copies(raw.clone(), raw);
                assert_eq!(
                    refused(txn::mark_installed(
                        &mut s,
                        &boot,
                        lease,
                        &evidence(build(9))
                    )),
                    Refusal::RecordChangedSinceLease,
                    "{what}"
                );
                assert!(changes(&s).is_empty());
                assert!(!newest(&mut s).is_bootable(target));
            }
        }
    }
}

#[test]
fn rechecking_a_lease_never_writes_or_switches_the_target() {
    for active in Slot::ALL {
        let target = active.other();
        let boot = info(active, BootReason::Normal, 5);
        let mut s = store(5, active);
        let lease = txn::begin_update(&mut s, &boot, target).unwrap();
        s.log.clear();
        assert_eq!(lease.recheck(&mut s, &boot), Ok(target));
        for other in [
            BootInfo {
                fail_count: 1,
                ..boot
            },
            BootInfo {
                record_seq: 6,
                ..boot
            },
            BootInfo {
                reason: BootReason::TrialFailed,
                ..boot
            },
        ] {
            assert_eq!(
                refused(lease.recheck(&mut s, &other)),
                Refusal::RecordChangedSinceLease
            );
        }
        let wrong = info(target, BootReason::Normal, 6);
        assert_eq!(
            refused(lease.recheck(&mut s, &wrong)),
            Refusal::TargetIsRunning
        );
        s.lebs[0][record::LEB_SIZE - 1] ^= 1;
        assert_eq!(
            refused(lease.recheck(&mut s, &boot)),
            Refusal::RecordsDiverge
        );
        s.lebs[1][record::LEB_SIZE - 1] ^= 1;
        assert_eq!(
            refused(lease.recheck(&mut s, &boot)),
            Refusal::RecordChangedSinceLease
        );
        assert!(changes(&s).is_empty());
    }
}

#[test]
fn disabling_the_fallback_requires_the_same_running_build_on_flash_and_in_the_record() {
    for active in Slot::ALL {
        let target = active.other();
        let boot = info(active, BootReason::Normal, 4);
        let build_id = build(active.index() + 1);
        let measured = identity(build_id);
        let running = running_as(&boot, &id(2), &measured);
        for disabled in [false, true] {
            let mut s = store(4, active);
            if disabled {
                txn::begin_update(&mut s, &boot, target).unwrap();
                s.log.clear();
            }
            let original = Snapshot::load(&mut s);
            let mut fit = measured;
            fit.fit_sha256[31] ^= 1;
            let mut system = measured;
            system.system.sha256[31] ^= 1;
            let mut length = measured;
            length.system.bytes += 1;
            for other in [fit, system, length] {
                assert_eq!(other.system.build_id(), build_id);
                assert_eq!(
                    refused(txn::begin_verified_update(&mut s, &running, target, &other)),
                    Refusal::BuildMismatch
                );
            }
            for (recorded, reason) in [
                ([0; 8], Refusal::NoBuildId),
                (build(8), Refusal::BuildMismatch),
            ] {
                let mut rec = *original.newest().unwrap();
                rec.build_id[active.index() as usize] = recorded;
                let raw = rec.encode().unwrap();
                let mut wrong = MemStore::with_copies(raw.clone(), raw);
                assert_eq!(
                    refused(txn::begin_verified_update(
                        &mut wrong, &running, target, &measured
                    )),
                    reason
                );
                assert!(changes(&wrong).is_empty());
            }
            assert!(changes(&s).is_empty());
            assert_eq!(Snapshot::load(&mut s), original);
            let lease = txn::begin_verified_update(&mut s, &running, target, &measured).unwrap();
            assert_eq!(lease.seq(), 5);
            assert_eq!(lease.recheck(&mut s, &boot), Ok(target));
            assert_eq!(changes(&s).len(), if disabled { 0 } else { 2 });
        }
    }
}
