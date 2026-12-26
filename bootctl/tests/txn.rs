mod common;

use bootctl::chosen::BootReason;
use bootctl::mem::{MemStore, OpKind};
use bootctl::record::{self, FLAG_FALLBACK_ALLOWED};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::txn::{
    self, BootView, Confirmation, ImageCheck, OperatorApproval, Refusal, RepairReport, TxnError,
};
use bootctl::uboot::{self, Inputs, Key, RawRecord};
use common::{build, evidence, info, record};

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

fn conf(n: u8) -> Confirmation {
    Confirmation { boot_id: id(n) }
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
        txn::repair(&mut s, 9).unwrap(),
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
    assert_eq!(refused(txn::repair(&mut s, 4)), Refusal::NoValidRecord);
}

#[test]
fn equal_seq_divergent_copies_are_repaired_towards_leb0_as_uboot_reads_it() {
    let a = record(6, Slot::A, [build(1), build(2)]).encode().unwrap();
    let b = record(6, Slot::B, [build(1), build(2)]).encode().unwrap();
    let mut s = MemStore::with_copies(a.clone(), b);
    assert_eq!(Snapshot::load(&mut s).chosen(), Some(0));
    assert_eq!(
        txn::repair(&mut s, 6).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 6 }
    );
    assert_eq!(s.lebs[1], a);
}

type Mutation = fn(&mut txn::ImageEvidence);

#[test]
fn mark_installed_checks_fit_and_rootfs() {
    let boot = info(Slot::A, BootReason::Normal, 4);
    let cases: [(Mutation, ImageCheck); 4] = [
        (|e| e.readback_fit_sha256[3] ^= 1, ImageCheck::FitHash),
        (
            |e| e.readback_rootfs_sha256[31] ^= 1,
            ImageCheck::RootfsHash,
        ),
        (|e| e.fit_rootfs_id[0] ^= 1, ImageCheck::FitRootfsId),
        (
            |e| {
                e.readback_rootfs_sha256 = [0; 32];
                e.manifest_rootfs_sha256 = [0; 32];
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
        refused(txn::commit_trial(
            &mut s,
            &info(Slot::B, BootReason::Key, seq),
            &id(1),
            &conf(1),
            build(9),
            0
        )),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &info(Slot::A, BootReason::Normal, seq),
            &id(1),
            &conf(1),
            build(9),
            0
        )),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(2),
            build(9),
            0
        )),
        Refusal::ConfirmationFromAnotherBoot
    );
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(1),
            build(8),
            0
        )),
        Refusal::BuildMismatch
    );
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(1),
            [0; 8],
            0
        )),
        Refusal::NoBuildId
    );
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &info(Slot::B, BootReason::Trial, seq - 1),
            &id(1),
            &conf(1),
            build(9),
            0
        )),
        Refusal::RecordChangedSinceBoot {
            at_boot: seq - 1,
            now: seq
        }
    );
    assert!(changes(&s).len() == 4);
    let r = txn::commit_trial(&mut s, &trial, &id(1), &conf(1), build(9), 77).unwrap();
    assert_eq!(r.record.active, Slot::B);
    assert!(r.record.is_bootable(Slot::A) && r.record.is_bootable(Slot::B));
    assert!(r.record.fallback_allowed());
    assert_eq!(r.record.commit_time, 77);
    assert_eq!(
        refused(txn::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(1),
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
        refused(txn::commit_trial(
            &mut s,
            &trial,
            &id(1),
            &conf(1),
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
    let r = txn::commit_trial(&mut s, &trial, &id(1), &conf(1), build(9), 0).unwrap();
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
        refused(txn::adopt_running(
            &mut s,
            &info(Slot::A, BootReason::Normal, 6),
            &id(3),
            &ok,
            &conf(3),
            build(2),
            0
        )),
        Refusal::NotInFallback
    );
    assert_eq!(
        refused(txn::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &OperatorApproval { boot_id: id(4) },
            &conf(3),
            build(2),
            0
        )),
        Refusal::ApprovalFromAnotherBoot
    );
    assert_eq!(
        refused(txn::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &ok,
            &conf(4),
            build(2),
            0
        )),
        Refusal::ConfirmationFromAnotherBoot
    );
    assert_eq!(
        refused(txn::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &ok,
            &conf(3),
            build(1),
            0
        )),
        Refusal::BuildMismatch
    );
    let r = txn::adopt_running(&mut s, &fb, &id(3), &ok, &conf(3), build(2), 5).unwrap();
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
fn recreate_only_when_both_copies_are_readable_and_invalid() {
    let boot = info(Slot::A, BootReason::NoRecord, 0);
    let mut s = store(6, Slot::A);
    assert_eq!(
        refused(txn::recreate(&mut s, &boot, &id(1), &conf(1), build(1), 0)),
        Refusal::ValidRecordPresent
    );
    let mut s = MemStore::erased();
    s.inject(0, bootctl::mem::Fault::ReadFails);
    assert_eq!(
        refused(txn::recreate(&mut s, &boot, &id(1), &conf(1), build(1), 0)),
        Refusal::Unreadable
    );
    let mut s = MemStore::erased();
    assert_eq!(
        refused(txn::recreate(
            &mut s,
            &info(Slot::B, BootReason::Key, 0),
            &id(1),
            &conf(1),
            build(1),
            0
        )),
        Refusal::TrialBoot
    );
    assert_eq!(
        refused(txn::recreate(&mut s, &boot, &id(1), &conf(2), build(1), 0)),
        Refusal::ConfirmationFromAnotherBoot
    );
    let r = txn::recreate(&mut s, &boot, &id(1), &conf(1), build(1), 0).unwrap();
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
            txn::repair(&mut s, 4).unwrap(),
            RepairReport::Repaired { lnum, seq: 4 }
        );
        assert_eq!(s.lebs[lnum], good);
        assert_eq!(changes(&s), vec![lnum]);
    }
}

#[test]
fn repair_never_moves_the_record_behind_what_uboot_booted() {
    let new = record(9, Slot::B, [build(1), build(9)]).encode().unwrap();
    let old = record(8, Slot::A, [build(1), build(9)]).encode().unwrap();
    let mut s = MemStore::with_copies(old.clone(), new);
    s.inject(1, bootctl::mem::Fault::ReadCorrupt { offset: 12, xor: 1 });
    assert_eq!(
        refused(txn::repair(&mut s, 9)),
        Refusal::RecordOlderThanBoot { at_boot: 9, now: 8 }
    );
    assert!(changes(&s).is_empty());
    let mut s = MemStore::with_copies(old, vec![0xff; record::LEB_SIZE]);
    assert_eq!(
        txn::repair(&mut s, 8).unwrap(),
        RepairReport::Repaired { lnum: 1, seq: 8 }
    );
    assert!(matches!(
        txn::repair(&mut s, 100),
        Err(TxnError::Refused(Refusal::RecordOlderThanBoot { .. }))
    ));
}

#[test]
fn leases_refuse_missing_stale_or_ambiguous_sequences() {
    for (at_boot, expected) in [
        (0, Refusal::InvalidBootSequence),
        (u32::MAX, Refusal::InvalidBootSequence),
        (5, Refusal::RecordOlderThanBoot { at_boot: 5, now: 4 }),
        (0x8000_0004, Refusal::AmbiguousSequence),
    ] {
        let mut s = store(4, Slot::A);
        let boot = info(Slot::A, BootReason::Normal, at_boot);
        assert_eq!(refused(txn::begin_update(&mut s, &boot, Slot::B)), expected);
        assert!(changes(&s).is_empty());
    }
    let mut s = store(4, Slot::A);
    s.lebs[1] = store(0x8000_0004, Slot::B).lebs[1].clone();
    assert_eq!(refused(txn::repair(&mut s, 4)), Refusal::AmbiguousSequence);
    assert!(changes(&s).is_empty());
}

#[test]
fn adoption_preserves_records_with_unknown_flags() {
    let mut s = store(4, Slot::A);
    for bytes in &mut s.lebs {
        bytes[13] |= 8;
        let crc = bootctl::crc::crc32(&bytes[..60]);
        bytes[60..64].copy_from_slice(&crc.to_le_bytes());
    }
    let fb = info(Slot::B, BootReason::Fallback, 4);
    let ok = OperatorApproval { boot_id: id(3) };
    assert_eq!(
        refused(txn::adopt_running(
            &mut s,
            &fb,
            &id(3),
            &ok,
            &conf(3),
            build(2),
            5
        )),
        Refusal::Record(record::RecordError::UnknownFlags)
    );
    assert!(changes(&s).is_empty());
}
