mod common;

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::identity::RunningSystem;
use bootctl::mem::{Fault, MemStore, OpKind};
use bootctl::record::{
    BuildId, FLAG_FALLBACK_ALLOWED, LEB_SIZE, PAD_BYTE, RECORD_LEN, Record, RecordError, SEQ_LAST,
};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::txn::{self, Refusal, RepairReport, TxnError};
use common::{boot_id, build, info, proof_before, record, running, with_unknown_flag};

const BOOT_SEQS: [u32; 5] = [1, 6, 0x7fff_ffff, SEQ_LAST - 1, SEQ_LAST];
const BOOT_SEQ: u32 = 6;
const COMMIT_TIME: u64 = 0x6766_e400;

fn index(slot: Slot) -> usize {
    usize::from(slot.index())
}

fn build_of(slot: Slot) -> BuildId {
    build(slot.index() + 1)
}

fn trial(slot: Slot, boot_seq: u32) -> BootInfo {
    info(slot, BootReason::Trial, boot_seq)
}

fn running_trial(slot: Slot, boot_seq: u32) -> RunningSystem {
    running(&trial(slot, boot_seq), &boot_id(1), build_of(slot))
}

fn before(slot: Slot, boot_seq: u32) -> Record {
    Record {
        max_fail: 5,
        commit_time: 77,
        ..record(boot_seq, slot.other(), [build(1), build(2)])
    }
}

fn committed(slot: Slot, boot_seq: u32) -> Record {
    Record {
        seq: seq::next(boot_seq),
        active: slot,
        commit_time: COMMIT_TIME,
        ..before(slot, boot_seq)
    }
}

fn older(slot: Slot, boot_seq: u32) -> Record {
    Record {
        seq: boot_seq.wrapping_sub(5),
        ..before(slot, boot_seq)
    }
}

fn bytes(rec: &Record) -> Vec<u8> {
    rec.encode().unwrap()
}

fn erased() -> Vec<u8> {
    vec![PAD_BYTE; LEB_SIZE]
}

fn flipped(rec: &Record) -> Vec<u8> {
    let mut raw = bytes(rec);
    raw[20] ^= 1;
    raw
}

fn arranged(good_at: usize, good: &[u8], peer: &[u8]) -> MemStore {
    let mut lebs = [peer.to_vec(), peer.to_vec()];
    lebs[good_at] = good.to_vec();
    let [copy0, copy1] = lebs;
    MemStore::with_copies(copy0, copy1)
}

fn changes(store: &MemStore) -> Vec<usize> {
    store
        .log
        .iter()
        .filter(|op| op.kind == OpKind::Change)
        .map(|op| op.lnum)
        .collect()
}

fn assert_refused(store: &mut MemStore, running: &RunningSystem, case: &str) {
    let lebs = store.lebs.clone();
    let result = txn::repair_trial(store, running);
    assert!(
        matches!(result, Err(TxnError::Refused(_))),
        "{case}: {result:?}"
    );
    assert!(changes(store).is_empty(), "{case}");
    assert_eq!(store.lebs, lebs, "{case}");
}

fn assert_pair_refused(good: &[u8], peer: &[u8], running: &RunningSystem, case: &str) {
    for at in [0, 1] {
        let mut store = arranged(at, good, peer);
        assert_refused(&mut store, running, &format!("{case}, copy {at}"));
    }
}

fn assert_repaired(good: &Record, peer: &[u8], running: &RunningSystem, case: &str) {
    let raw = bytes(good);
    for at in [0, 1] {
        let mut store = arranged(at, &raw, peer);
        assert_eq!(
            txn::repair_trial(&mut store, running),
            Ok(RepairReport::Repaired {
                lnum: 1 - at,
                seq: good.seq
            }),
            "{case}, copy {at}"
        );
        assert_eq!(changes(&store), [1 - at], "{case}, copy {at}");
        assert_eq!(store.lebs, [raw.clone(), raw.clone()], "{case}, copy {at}");
    }
}

#[test]
fn matching_copies_are_left_alone_before_and_after_the_commit() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            for rec in [before(slot, boot_seq), committed(slot, boot_seq)] {
                let raw = bytes(&rec);
                let mut store = arranged(0, &raw, &raw);
                assert_eq!(
                    txn::repair_trial(&mut store, &running_trial(slot, boot_seq)),
                    Ok(RepairReport::Consistent { seq: rec.seq }),
                    "{rec:?}"
                );
                assert!(changes(&store).is_empty(), "{rec:?}");
                assert_eq!(store.lebs, [raw.clone(), raw], "{rec:?}");
            }
        }
    }
}

#[test]
fn an_invalid_or_old_peer_is_rewritten_from_the_chosen_copy() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            let running = running_trial(slot, boot_seq);
            let stale = bytes(&older(slot, boot_seq));
            assert_repaired(
                &before(slot, boot_seq),
                &stale,
                &running,
                "stale before the commit",
            );
            assert_pair_refused(
                &bytes(&committed(slot, boot_seq)),
                &stale,
                &running,
                "unrelated predecessor",
            );
            for good in [before(slot, boot_seq), committed(slot, boot_seq)] {
                for (name, peer) in [
                    ("erased", erased()),
                    ("zeroed", vec![0; LEB_SIZE]),
                    ("flipped", flipped(&good)),
                ] {
                    assert_repaired(&good, &peer, &running, &format!("{name} {good:?}"));
                }
            }
        }
    }
}

#[test]
fn the_record_before_the_commit_is_replaced_by_the_committed_one() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            assert_repaired(
                &committed(slot, boot_seq),
                &bytes(&before(slot, boot_seq)),
                &running_trial(slot, boot_seq),
                &format!("slot {slot} boot {boot_seq:#x}"),
            );
        }
    }
}

#[test]
fn a_commit_cut_at_its_first_write_is_repaired() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            let old = before(slot, boot_seq);
            let new = committed(slot, boot_seq);
            for (fault, kept, stale) in [
                (Fault::PowerCutTorn(32), old, 1),
                (Fault::PowerCutAfter, new, 0),
            ] {
                let boot = trial(slot, boot_seq);
                let id = boot_id(1);
                let mut store = MemStore::with_copies(bytes(&old), bytes(&old));
                store.inject(2, fault);
                common::commit_trial(
                    &mut store,
                    &boot,
                    &id,
                    &proof_before(&boot, &id, &old),
                    build_of(slot),
                    COMMIT_TIME,
                )
                .unwrap_err();
                assert_eq!(store.fired, 1);
                store.power_on();
                store.clear_faults();
                store.log.clear();
                assert_eq!(
                    txn::repair_trial(&mut store, &running_trial(slot, boot_seq)),
                    Ok(RepairReport::Repaired {
                        lnum: stale,
                        seq: kept.seq
                    }),
                    "slot {slot} boot {boot_seq:#x} {fault:?}"
                );
                assert_eq!(changes(&store), [stale]);
                assert_eq!(store.lebs, [bytes(&kept), bytes(&kept)]);
            }
        }
    }
}

#[test]
fn only_an_update_trial_is_repaired() {
    for slot in Slot::ALL {
        for reason in BootReason::ALL {
            if reason == BootReason::Trial {
                continue;
            }
            let boot_seq = if reason == BootReason::NoRecord {
                0
            } else {
                BOOT_SEQ
            };
            let running = running(&info(slot, reason, boot_seq), &boot_id(1), build_of(slot));
            for good in [before(slot, BOOT_SEQ), committed(slot, BOOT_SEQ)] {
                for peer in [bytes(&good), erased()] {
                    assert_pair_refused(
                        &bytes(&good),
                        &peer,
                        &running,
                        &format!("{reason:?} {good:?}"),
                    );
                }
            }
        }
    }
}

#[test]
fn a_reserved_boot_sequence_is_refused() {
    for slot in Slot::ALL {
        for boot_seq in [0, u32::MAX] {
            let running = running_trial(slot, boot_seq);
            for good in [
                committed(slot, boot_seq),
                before(slot, 1),
                before(slot, SEQ_LAST),
            ] {
                for peer in [bytes(&good), erased()] {
                    assert_pair_refused(
                        &bytes(&good),
                        &peer,
                        &running,
                        &format!("boot {boot_seq:#x} {good:?}"),
                    );
                }
            }
        }
    }
}

#[test]
fn an_unreadable_copy_is_refused_without_a_write() {
    for slot in Slot::ALL {
        let running = running_trial(slot, BOOT_SEQ);
        let old = bytes(&before(slot, BOOT_SEQ));
        let new = bytes(&committed(slot, BOOT_SEQ));
        for lebs in [
            [old.clone(), old.clone()],
            [new.clone(), new.clone()],
            [old.clone(), new.clone()],
            [new.clone(), old.clone()],
            [new.clone(), erased()],
            [erased(), old.clone()],
        ] {
            for unreadable in [vec![0], vec![1], vec![0, 1]] {
                for fault in [
                    Fault::ReadFails,
                    Fault::ReadShort(0),
                    Fault::ReadShort(RECORD_LEN),
                    Fault::ReadShort(LEB_SIZE - 1),
                ] {
                    let [copy0, copy1] = lebs.clone();
                    let mut store = MemStore::with_copies(copy0, copy1);
                    for at in &unreadable {
                        store.inject(*at, fault);
                    }
                    assert_eq!(
                        txn::repair_trial(&mut store, &running),
                        Err(TxnError::Refused(Refusal::Unreadable)),
                        "slot {slot} {unreadable:?} {fault:?}"
                    );
                    assert!(changes(&store).is_empty());
                    assert_eq!(store.lebs, lebs);
                }
            }
        }
    }
}

#[test]
fn a_power_cut_while_reading_writes_nothing() {
    for slot in Slot::ALL {
        for at in [0, 1] {
            let mut store = arranged(
                0,
                &bytes(&committed(slot, BOOT_SEQ)),
                &bytes(&before(slot, BOOT_SEQ)),
            );
            let lebs = store.lebs.clone();
            store.inject(at, Fault::PowerCutBefore);
            assert!(txn::repair_trial(&mut store, &running_trial(slot, BOOT_SEQ)).is_err());
            assert_eq!(store.fired, 1);
            assert!(changes(&store).is_empty());
            assert_eq!(store.lebs, lebs);
        }
    }
}

#[test]
fn two_invalid_copies_are_refused() {
    for slot in Slot::ALL {
        let invalid = [
            erased(),
            vec![0; LEB_SIZE],
            flipped(&committed(slot, BOOT_SEQ)),
        ];
        for copy0 in &invalid {
            for copy1 in &invalid {
                let mut store = MemStore::with_copies(copy0.clone(), copy1.clone());
                assert_refused(&mut store, &running_trial(slot, BOOT_SEQ), "invalid");
            }
        }
    }
}

#[test]
fn the_chosen_record_must_name_the_running_build() {
    for slot in Slot::ALL {
        for good in [before(slot, BOOT_SEQ), committed(slot, BOOT_SEQ)] {
            for (recorded, booted) in [
                (build(9), build_of(slot)),
                (build_of(slot), build(9)),
                (build_of(slot), build_of(slot.other())),
                ([0; 8], build_of(slot)),
                (build_of(slot), [0; 8]),
                ([0; 8], [0; 8]),
            ] {
                let mut rec = good;
                rec.build_id[index(slot)] = recorded;
                let running = running(&trial(slot, BOOT_SEQ), &boot_id(1), booted);
                for peer in [bytes(&rec), erased()] {
                    assert_pair_refused(
                        &bytes(&rec),
                        &peer,
                        &running,
                        &format!("booted {booted:?} {rec:?}"),
                    );
                }
            }
        }
    }
}

#[test]
fn the_running_slot_must_be_bootable() {
    for slot in Slot::ALL {
        let mut rec = before(slot, BOOT_SEQ);
        rec.flags &= !slot.bootable_flag();
        for peer in [bytes(&rec), erased(), bytes(&older(slot, BOOT_SEQ))] {
            assert_pair_refused(
                &bytes(&rec),
                &peer,
                &running_trial(slot, BOOT_SEQ),
                &format!("slot {slot}"),
            );
        }
    }
}

#[test]
fn the_chosen_sequence_must_fit_the_boot_and_the_active_slot() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            let running = running_trial(slot, boot_seq);
            let next = seq::next(boot_seq);
            let past = boot_seq.wrapping_sub(5);
            for (active, seqs) in [
                (slot, [boot_seq, seq::next(next), past]),
                (slot.other(), [next, seq::next(next), past]),
            ] {
                for seq in seqs {
                    let rec = Record {
                        seq,
                        active,
                        ..before(slot, boot_seq)
                    };
                    for peer in [bytes(&rec), erased()] {
                        assert_pair_refused(
                            &bytes(&rec),
                            &peer,
                            &running,
                            &format!("boot {boot_seq:#x} {rec:?}"),
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_record_past_the_commit_is_refused_beside_an_acceptable_one() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            let good = committed(slot, boot_seq);
            for active in Slot::ALL {
                let later = Record {
                    seq: seq::next(good.seq),
                    active,
                    ..good
                };
                assert_pair_refused(
                    &bytes(&later),
                    &bytes(&good),
                    &running_trial(slot, boot_seq),
                    &format!("boot {boot_seq:#x} {later:?}"),
                );
            }
        }
    }
}

#[test]
fn equal_sequences_with_different_record_bytes_are_refused() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            for good in [before(slot, boot_seq), committed(slot, boot_seq)] {
                let mut padding = bytes(&good);
                padding[LEB_SIZE - 1] ^= 1;
                for at in [0, 1] {
                    let mut store = arranged(at, &bytes(&good), &padding);
                    let chosen = store.lebs[0].clone();
                    assert_eq!(
                        txn::repair_trial(&mut store, &running_trial(slot, boot_seq)),
                        Ok(RepairReport::Repaired {
                            lnum: 1,
                            seq: good.seq
                        })
                    );
                    assert_eq!(store.lebs, [chosen.clone(), chosen]);
                }
                let mut other_build = good;
                other_build.build_id[index(slot.other())] = build(9);
                for (name, peer) in [
                    (
                        "commit time",
                        bytes(&Record {
                            commit_time: good.commit_time + 1,
                            ..good
                        }),
                    ),
                    (
                        "active",
                        bytes(&Record {
                            active: good.active.other(),
                            ..good
                        }),
                    ),
                    (
                        "max fail",
                        bytes(&Record {
                            max_fail: good.max_fail + 1,
                            ..good
                        }),
                    ),
                    (
                        "flags",
                        bytes(&Record {
                            flags: good.flags ^ FLAG_FALLBACK_ALLOWED,
                            ..good
                        }),
                    ),
                    ("other build", bytes(&other_build)),
                ] {
                    assert_pair_refused(
                        &bytes(&good),
                        &peer,
                        &running_trial(slot, boot_seq),
                        &format!("{name} {good:?}"),
                    );
                }
            }
        }
    }
}

#[test]
fn a_transition_that_is_not_a_trial_commit_is_refused() {
    for slot in Slot::ALL {
        for boot_seq in BOOT_SEQS {
            let old = before(slot, boot_seq);
            let mut running_build = old;
            running_build.build_id[index(slot)] = build(9);
            let mut other_build = old;
            other_build.build_id[index(slot.other())] = build(9);
            for (name, peer) in [
                (
                    "max fail",
                    Record {
                        max_fail: old.max_fail - 1,
                        ..old
                    },
                ),
                (
                    "fallback flag",
                    Record {
                        flags: old.flags ^ FLAG_FALLBACK_ALLOWED,
                        ..old
                    },
                ),
                (
                    "bootable flag",
                    Record {
                        flags: old.flags & !slot.bootable_flag(),
                        ..old
                    },
                ),
                (
                    "active already running",
                    Record {
                        active: slot,
                        ..old
                    },
                ),
                ("running build", running_build),
                ("other build", other_build),
            ] {
                assert_pair_refused(
                    &bytes(&committed(slot, boot_seq)),
                    &bytes(&peer),
                    &running_trial(slot, boot_seq),
                    &format!("{name} boot {boot_seq:#x} slot {slot}"),
                );
            }
        }
    }
}

#[test]
fn a_fault_from_the_write_on_is_reported_and_never_harms_the_chosen_copy() {
    let change_faults = [
        Fault::PowerCutBefore,
        Fault::PowerCutTorn(0),
        Fault::PowerCutTorn(12),
        Fault::PowerCutTorn(32),
        Fault::PowerCutTorn(RECORD_LEN - 1),
        Fault::PowerCutTorn(RECORD_LEN),
        Fault::PowerCutAfter,
        Fault::WriteFails,
        Fault::WriteFailsLanded,
        Fault::WriteLandsCorrupt { offset: 0, xor: 1 },
        Fault::WriteLandsCorrupt { offset: 20, xor: 1 },
    ];
    let read_faults = [
        Fault::PowerCutBefore,
        Fault::ReadFails,
        Fault::ReadShort(RECORD_LEN),
        Fault::ReadCorrupt { offset: 20, xor: 1 },
        Fault::ReadCorrupt {
            offset: LEB_SIZE - 1,
            xor: 1,
        },
    ];
    for slot in Slot::ALL {
        for boot_seq in [BOOT_SEQ, SEQ_LAST] {
            let running = running_trial(slot, boot_seq);
            let old = before(slot, boot_seq);
            let new = committed(slot, boot_seq);
            for (good, peer) in [
                (old, erased()),
                (old, bytes(&older(slot, boot_seq))),
                (new, erased()),
                (new, bytes(&old)),
            ] {
                let raw = bytes(&good);
                for at in [0, 1] {
                    let stale = 1 - at;
                    let mut clean = arranged(at, &raw, &peer);
                    txn::repair_trial(&mut clean, &running).unwrap();
                    let first = clean
                        .log
                        .iter()
                        .position(|op| op.kind == OpKind::Change)
                        .unwrap();
                    let from_write = &clean.log[first..];
                    assert!(
                        from_write
                            .iter()
                            .any(|op| op.kind == OpKind::Read && op.lnum == stale),
                        "the written copy is never read back"
                    );
                    assert_eq!(from_write.len(), 4);
                    assert_eq!(from_write[1].lnum, stale);
                    for (lnum, op) in from_write[2..].iter().enumerate() {
                        assert_eq!((op.kind, op.lnum), (OpKind::Read, lnum));
                    }
                    for op in from_write {
                        let faults: &[Fault] = match op.kind {
                            OpKind::Change => &change_faults,
                            OpKind::Read => &read_faults,
                        };
                        for fault in faults {
                            let case = format!("{good:?} copy {at} {op:?} {fault:?}");
                            let mut store = arranged(at, &raw, &peer);
                            store.inject(op.index, *fault);
                            let error = txn::repair_trial(&mut store, &running).unwrap_err();
                            assert_eq!(store.fired, 1, "{case}");
                            assert!(error.outcome_uncertain(), "{case}: {error:?}");
                            assert_eq!(changes(&store), [stale], "{case}");
                            assert_eq!(store.lebs[at], raw, "{case}");
                            store.power_on();
                            store.clear_faults();
                            let again = txn::repair_trial(&mut store, &running);
                            assert!(again.is_ok(), "{case}: {again:?}");
                            assert_eq!(store.lebs, [raw.clone(), raw.clone()], "{case}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_transient_read_cannot_discard_the_only_committed_copy() {
    for slot in Slot::ALL {
        let running = running_trial(slot, BOOT_SEQ);
        let new = bytes(&committed(slot, BOOT_SEQ));
        let old = bytes(&before(slot, BOOT_SEQ));
        for at in [0, 1] {
            for op in 0..4 {
                for fault in [
                    Fault::ReadFails,
                    Fault::ReadShort(RECORD_LEN),
                    Fault::ReadCorrupt { offset: 9, xor: 1 },
                ] {
                    for with_build in [true, false] {
                        let mut store = arranged(at, &new, &old);
                        let original = store.lebs.clone();
                        store.inject(op, fault);
                        let result = if with_build {
                            txn::repair_trial(&mut store, &running)
                        } else {
                            txn::repair(&mut store, running.boot())
                        };
                        assert_eq!(store.fired, 1);
                        assert!(matches!(result, Err(TxnError::Refused(_))), "{result:?}");
                        assert_eq!(store.lebs, original);
                        assert!(changes(&store).is_empty());
                        txn::repair_trial(&mut store, &running).unwrap();
                        assert_eq!(changes(&store), [1 - at]);
                        assert_eq!(store.lebs, [new.clone(), new.clone()]);
                    }
                }
            }
        }
    }
}

#[test]
fn a_half_range_sequence_difference_cannot_authorize_trial_repair() {
    for slot in Slot::ALL {
        let running = running_trial(slot, BOOT_SEQ);
        let old = before(slot, BOOT_SEQ);
        let peer = Record {
            seq: old.seq ^ (1 << 31),
            ..old
        };
        assert_pair_refused(&bytes(&old), &bytes(&peer), &running, "ambiguous order");
    }
}

#[test]
fn an_older_copy_with_unknown_flags_is_not_written_over_in_a_trial() {
    let refusal = Err(TxnError::Refused(Refusal::Record(
        RecordError::UnknownFlags,
    )));
    for slot in Slot::ALL {
        let good = bytes(&before(slot, BOOT_SEQ));
        let peer = with_unknown_flag(bytes(&older(slot, BOOT_SEQ)));
        for at in [0, 1] {
            let mut store = arranged(at, &good, &peer);
            let lebs = store.lebs.clone();
            assert_eq!(
                txn::repair(&mut store, &trial(slot, BOOT_SEQ)),
                refusal.clone()
            );
            assert_eq!(
                txn::repair_trial(&mut store, &running_trial(slot, BOOT_SEQ)),
                refusal.clone()
            );
            assert!(changes(&store).is_empty());
            assert_eq!(store.lebs, lebs);
        }
    }
}

#[test]
fn matching_copies_with_unknown_flags_need_no_repair() {
    for slot in Slot::ALL {
        for rec in [before(slot, BOOT_SEQ), committed(slot, BOOT_SEQ)] {
            let raw = with_unknown_flag(bytes(&rec));
            let mut store = arranged(0, &raw, &raw);
            assert_eq!(
                txn::repair_trial(&mut store, &running_trial(slot, BOOT_SEQ)),
                Ok(RepairReport::Consistent { seq: rec.seq })
            );
            assert!(changes(&store).is_empty());
        }
    }
}

#[test]
fn a_record_with_unknown_flags_is_not_copied_in_a_trial() {
    let slot = Slot::B;
    let running = running_trial(slot, BOOT_SEQ);
    for rec in [before(slot, BOOT_SEQ), committed(slot, BOOT_SEQ)] {
        let good = with_unknown_flag(bytes(&rec));
        assert_pair_refused(
            &good,
            &erased(),
            &running,
            "unknown flags over an erased copy",
        );
    }
}
