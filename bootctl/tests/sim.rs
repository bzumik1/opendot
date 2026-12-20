mod common;

use std::sync::atomic::Ordering;

use bootctl::chosen::BootReason;
use bootctl::mem::Fault;
use bootctl::record::{self, LEB_SIZE};
use bootctl::slot::Slot;
use bootctl::txn::{self, RepairReport};
use bootctl::uboot::{self, Key};
use common::updater::{Interrupted, NEWER_THAN_BOOT, Outcome, assert_final, drive, idx, plan};
use common::{Content, Device, build, evidence, record};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interruption {
    PowerCut,
    Crash,
}

fn fresh(seq: u32, active: Slot) -> Device {
    let builds = [build(1), build(2)];
    let mut dev = Device::new(
        &record(seq, active, builds),
        [
            Content::Image {
                build: builds[0],
                healthy: true,
            },
            Content::Image {
                build: builds[1],
                healthy: true,
            },
        ],
    );
    dev.boot(Key::None);
    dev
}

fn ops_of_clean_run(seq: u32, active: Slot) -> u64 {
    let mut dev = fresh(seq, active);
    let start = dev.store.ops();
    assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
    assert_final(&mut dev, build(9));
    dev.store.ops() - start
}

fn faults() -> Vec<Fault> {
    let mut f = vec![
        Fault::PowerCutBefore,
        Fault::PowerCutAfter,
        Fault::WriteFails,
        Fault::WriteFailsLanded,
        Fault::WriteLandsCorrupt {
            offset: 8,
            xor: 0x01,
        },
        Fault::WriteLandsCorrupt {
            offset: 12,
            xor: 0x01,
        },
        Fault::WriteLandsCorrupt {
            offset: 3000,
            xor: 0xff,
        },
        Fault::ReadFails,
        Fault::ReadCorrupt {
            offset: 12,
            xor: 0x01,
        },
        Fault::ReadCorrupt {
            offset: 61,
            xor: 0x80,
        },
        Fault::ReadCorrupt {
            offset: 4000,
            xor: 0x01,
        },
        Fault::ReadShort(64),
    ];
    for n in [
        0usize, 1, 4, 8, 12, 13, 14, 16, 40, 60, 62, 64, 2048, LEB_SIZE,
    ] {
        f.push(Fault::PowerCutTorn(n));
    }
    f
}

#[derive(Default)]
struct Tally {
    runs: u64,
    fired: u64,
    uboot_read_error_boots: u64,
    interrupted: u64,
    resumed_on_old: u64,
    resumed_on_new: u64,
}

fn recover(mut dev: Device, how: Interruption, uboot_unreadable: Option<usize>, tally: &mut Tally) {
    match how {
        Interruption::PowerCut => dev.power_cut(),
        Interruption::Crash => dev.crash(),
    }
    if let Some(k) = uboot_unreadable {
        if dev.uboot_copy(1 - k).is_none() {
            return;
        }
        tally.uboot_read_error_boots += 1;
    }
    dev.uboot_unreadable = uboot_unreadable;
    let d = dev.boot(Key::None);
    match dev.slots[idx(d.slot)] {
        Content::Image { build: b, .. } if b == build(9) => tally.resumed_on_new += 1,
        Content::Image { .. } => tally.resumed_on_old += 1,
        Content::Partial => panic!("booted a partial slot"),
    }
    let mut retry = plan(true);
    retry.retry_failed_trial = true;
    let again =
        drive(&mut dev, &mut retry).unwrap_or_else(|_| panic!("interrupted without a fault"));
    assert_eq!(again, Outcome::Updated);
    assert_final(&mut dev, build(9));
}

fn run_case(seq: u32, active: Slot, at: u64, fault: Fault, tally: &mut Tally) {
    let mut dev = fresh(seq, active);
    let base = dev.store.ops();
    dev.store.inject(base + at, fault);
    let mut p = plan(true);
    tally.runs += 1;
    let result = drive(&mut dev, &mut p);
    if dev.store.fired > 0 {
        tally.fired += 1;
    }
    match result {
        Ok(Outcome::Updated) => assert_final(&mut dev, build(9)),
        Ok(Outcome::TrialFailed) => panic!("healthy image failed its trial: {fault:?} at {at}"),
        Err(Interrupted) => {
            tally.interrupted += 1;
            for how in [Interruption::PowerCut, Interruption::Crash] {
                for unreadable in [None, Some(0), Some(1)] {
                    recover(dev.clone(), how, unreadable, tally);
                }
            }
        }
    }
}

#[test]
fn every_fault_at_every_store_operation_of_an_update() {
    let mut tally = Tally::default();
    for seq in [1u32, 0x7fff_ffff, 0xffff_fffc, 0xffff_fffd, 0xffff_fffe] {
        for active in Slot::ALL {
            let n = ops_of_clean_run(seq, active);
            for at in 0..n + 2 {
                for fault in faults() {
                    run_case(seq, active, at, fault, &mut tally);
                }
            }
        }
    }
    eprintln!(
        "runs {}, fault took effect {}, interrupted {} (each recovered after a power-on reset and after a crash, with U-Boot reading both copies or failing to read one: {} boots with a read error), resumed on the old image {}, on the new image {}",
        tally.runs,
        tally.fired,
        tally.interrupted,
        tally.uboot_read_error_boots,
        tally.resumed_on_old,
        tally.resumed_on_new
    );
    assert!(tally.interrupted > 0 && tally.resumed_on_new > 0 && tally.resumed_on_old > 0);
    assert!(tally.uboot_read_error_boots > 0);
    eprintln!(
        "boots where U-Boot booted an older record than Linux then read: {}",
        NEWER_THAN_BOOT.load(Ordering::Relaxed)
    );
}

#[test]
fn power_cut_while_writing_the_inactive_slot() {
    for how in [Interruption::PowerCut, Interruption::Crash] {
        for active in Slot::ALL {
            let mut dev = fresh(5, active);
            let mut p = plan(true);
            p.cut_in_image = true;
            assert!(drive(&mut dev, &mut p).is_err());
            match how {
                Interruption::PowerCut => dev.power_cut(),
                Interruption::Crash => dev.crash(),
            }
            let d = dev.boot(Key::None);
            assert_eq!(d.slot, active);
            assert_eq!(dev.slots[idx(active.other())], Content::Partial);
            let rec = dev.newest().unwrap();
            assert!(!rec.is_bootable(active.other()));
            assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
            assert_final(&mut dev, build(9));
        }
    }
}

#[test]
fn committed_slot_crashing_while_inactive_slot_is_partial_never_falls_back() {
    let mut dev = fresh(5, Slot::A);
    let boot = dev.boot.unwrap();
    txn::begin_update(&mut dev.store, &boot, Slot::B).unwrap();
    dev.slots[1] = Content::Partial;
    for _ in 0..20 {
        dev.crash();
        let d = dev.boot(Key::None);
        assert_eq!(d.slot, Slot::A, "{d:?}");
    }
    assert_eq!(uboot::reg_fail_count(dev.reg), 15);
    dev.reg = (dev.reg & !0xff00) | 0xb100;
    let d = dev.boot(Key::None);
    assert_eq!(
        d.slot,
        Slot::A,
        "a requested trial skips the partial slot entirely"
    );
    assert_eq!(d.boot_info().unwrap().reason, BootReason::Normal);
}

#[test]
fn volume_up_selects_the_other_slot_once_only_on_a_short_press() {
    for active in Slot::ALL {
        let mut dev = fresh(7, active);
        let before = dev.store.lebs.clone();
        dev.power_cut();
        let short = dev.boot(Key::Short);
        assert_eq!(short.slot, active.other());
        assert!(short.trial);
        assert_eq!(short.boot_info().unwrap().reason, BootReason::Key);
        dev.crash();
        let back = dev.boot(Key::None);
        assert_eq!(back.slot, active);
        assert!(!back.trial);
        assert_eq!(back.boot_info().unwrap().reason, BootReason::TrialFailed);
        dev.power_cut();
        let long = dev.boot(Key::Long);
        assert_eq!(long.action, uboot::Action::Manual);
        assert_eq!(long.slot, active);
        assert!(!long.trial);
        assert_eq!(dev.store.lebs, before);
    }
}

#[test]
fn repeated_short_volume_up_after_a_key_trial_crash_selects_the_other_slot_again() {
    for active in Slot::ALL {
        let mut dev = fresh(7, active);
        let before = dev.store.lebs.clone();
        dev.power_cut();
        for _ in 0..3 {
            let short = dev.boot(Key::Short);
            assert_eq!(short.slot, active.other());
            assert!(short.trial);
            assert_eq!(short.boot_info().unwrap().reason, BootReason::Key);
            assert_eq!(uboot::reg_fail_count(dev.reg), 0);
            dev.crash();
        }
        let back = dev.boot(Key::None);
        assert_eq!(back.slot, active);
        assert!(!back.trial);
        assert_eq!(back.boot_info().unwrap().reason, BootReason::TrialFailed);
        assert_eq!(uboot::reg_fail_count(dev.reg), 0);
        let again = dev.boot(Key::Short);
        assert_eq!(again.slot, active.other());
        assert!(again.trial);
        dev.crash();
        let long = dev.boot(Key::Long);
        assert_eq!(long.action, uboot::Action::Manual);
        assert_eq!(long.slot, active);
        assert!(!long.trial);
        assert_eq!(dev.store.lebs, before);
    }
}

#[test]
fn an_unmarked_slot_is_skipped_even_with_a_loadable_fit() {
    for active in Slot::ALL {
        let target = active.other();
        let request = uboot::state(target, uboot::Kind::TrialRequest);
        for (state, key) in [(request, Key::None), (0, Key::Short), (request, Key::Short)] {
            let mut dev = fresh(5, active);
            let boot = dev.boot.unwrap();
            txn::begin_update(&mut dev.store, &boot, target).unwrap();
            dev.reg = uboot::reg_compose(0, state, 0);
            let d = dev.boot(key);
            assert_eq!(d.slot, active);
            assert!(!d.trial);
            assert_eq!(d.boot_info().unwrap().reason, BootReason::Normal);
        }
    }
}

#[test]
fn unhealthy_new_image_rolls_back_and_is_disarmed() {
    for active in Slot::ALL {
        let mut dev = fresh(9, active);
        assert_eq!(
            drive(&mut dev, &mut plan(false)).unwrap(),
            Outcome::TrialFailed
        );
        assert_eq!(dev.running(), active);
        let rec = dev.newest().unwrap();
        assert_eq!(rec.active, active);
        assert!(!rec.is_bootable(active.other()));
        assert_eq!(uboot::reg_fail_count(dev.reg), 0);
    }
}

#[test]
fn crash_after_commit_before_reboot_boots_the_new_slot() {
    let mut dev = fresh(3, Slot::A);
    let boot = dev.boot.unwrap();
    let lease = txn::begin_update(&mut dev.store, &boot, Slot::B).unwrap();
    dev.slots[1] = Content::Image {
        build: build(9),
        healthy: true,
    };
    txn::mark_installed(&mut dev.store, &boot, lease, &evidence(build(9))).unwrap();
    let request =
        txn::authorize_trial(&mut dev.store, &boot, Slot::B, &common::identity(build(9))).unwrap();
    dev.reboot_try(&request);
    let d = dev.boot(Key::None);
    assert!(d.trial);
    let trial = dev.boot.unwrap();
    let id = common::boot_id(dev.boots);
    let c = dev.proof();
    common::commit_trial(&mut dev.store, &trial, &id, &c, build(9), 1).unwrap();
    dev.crash();
    let d = dev.boot(Key::None);
    assert_eq!(d.slot, Slot::B);
    assert!(!d.trial);
    assert_eq!(uboot::reg_fail_count(dev.reg), 1);
}

#[test]
fn torn_or_corrupt_copy_at_rest_is_repaired_without_changing_the_record() {
    for lnum in 0..2 {
        for n in [0usize, 1, 13, 60, 63] {
            let mut dev = fresh(11, Slot::B);
            let before = dev.newest().unwrap();
            for b in dev.store.lebs[lnum].iter_mut().skip(n).take(4) {
                *b ^= 0x5a;
            }
            let d = dev.boot(Key::None);
            assert_eq!(d.slot, Slot::B);
            assert_eq!(d.seq, 11);
            assert_eq!(
                txn::repair(&mut dev.store, &dev.boot.unwrap()).unwrap(),
                RepairReport::Repaired { lnum, seq: 11 }
            );
            assert_eq!(dev.newest().unwrap(), before);
            assert_eq!(dev.store.lebs[0], dev.store.lebs[1]);
        }
    }
}

#[test]
fn stale_older_copy_is_brought_forward() {
    let mut dev = fresh(0xffff_fffe, Slot::A);
    let old = record(0xffff_fffd, Slot::B, [build(1), build(2)])
        .encode()
        .unwrap();
    dev.store.lebs[1] = old;
    let d = dev.boot(Key::None);
    assert_eq!(d.slot, Slot::A);
    assert_eq!(
        txn::repair(&mut dev.store, &dev.boot.unwrap()).unwrap(),
        RepairReport::Repaired {
            lnum: 1,
            seq: 0xffff_fffe
        }
    );
    assert_eq!(record::parse(&dev.store.lebs[1]).unwrap().seq, 0xffff_fffe);
}

#[test]
fn any_fault_during_recovery_from_a_power_cut() {
    let mut runs = 0u64;
    let mut fired = 0u64;
    for seq in [1u32, 0xffff_fffe] {
        let n = ops_of_clean_run(seq, Slot::A);
        for first in 0..n {
            for f1 in [Fault::PowerCutTorn(13), Fault::PowerCutAfter] {
                let mut probe = fresh(seq, Slot::A);
                let base = probe.store.ops();
                probe.store.inject(base + first, f1);
                if drive(&mut probe, &mut plan(true)).is_ok() {
                    continue;
                }
                probe.power_cut();
                probe.boot(Key::None);
                probe.store.fired = 0;
                let mut retry = plan(true);
                retry.retry_failed_trial = true;
                let start = probe.store.ops();
                let mut clean = probe.clone();
                drive(&mut clean, &mut retry).unwrap();
                let m = clean.store.ops() - start;
                for second in 0..m {
                    for f2 in faults() {
                        runs += 1;
                        let mut dev = probe.clone();
                        dev.store.inject(start + second, f2);
                        let mut r = retry;
                        let result = drive(&mut dev, &mut r);
                        if dev.store.fired > 0 {
                            fired += 1;
                        }
                        if result.is_err() {
                            dev.power_cut();
                            dev.boot(Key::None);
                            let mut r2 = retry;
                            assert_eq!(drive(&mut dev, &mut r2).unwrap(), Outcome::Updated);
                        }
                        assert_final(&mut dev, build(9));
                    }
                }
            }
        }
    }
    eprintln!("second-fault runs {runs}, fault took effect {fired}");
    assert!(fired > 0);
}

fn fallback_device() -> (Device, bootctl::chosen::BootInfo) {
    let mut dev = fresh(20, Slot::A);
    dev.reg = (dev.reg & !0x000f_ff00) | 0x0002_a200;
    let d = dev.boot(Key::None);
    assert_eq!(d.slot, Slot::B);
    let boot = dev.boot.unwrap();
    assert_eq!(boot.reason, BootReason::Fallback);
    (dev, boot)
}

#[test]
fn interrupted_adopt_running_leaves_old_or_new() {
    let (mut clean, boot) = fallback_device();
    let id = common::boot_id(clean.boots);
    let approval = txn::OperatorApproval { boot_id: id };
    let start = clean.store.ops();
    let c = clean.proof();
    common::adopt_running(&mut clean.store, &boot, &id, &approval, &c, build(2), 0).unwrap();
    let n = clean.store.ops() - start;
    let mut effective = 0;
    for at in 0..n {
        for fault in faults() {
            let (mut dev, boot) = fallback_device();
            let base = dev.store.ops();
            dev.store.inject(base + at, fault);
            let c = dev.proof();
            let r = common::adopt_running(&mut dev.store, &boot, &id, &approval, &c, build(2), 0);
            if dev.store.fired > 0 {
                effective += 1;
            }
            dev.power_cut();
            let d = dev.boot(Key::None);
            let rec = dev.newest().unwrap();
            if r.is_ok() {
                assert_eq!(rec.active, Slot::B);
            }
            match rec.active {
                Slot::A => assert_eq!(rec.seq, 20),
                Slot::B => {
                    assert_eq!(rec.seq, 21);
                    assert!(!rec.is_bootable(Slot::A));
                    assert_eq!(d.slot, Slot::B);
                }
            }
            let after = dev.boot.unwrap();
            txn::repair(&mut dev.store, &after).unwrap();
            assert_eq!(dev.store.lebs[0], dev.store.lebs[1]);
        }
    }
    assert!(effective > 0);
}

#[test]
fn interrupted_recreate_leaves_no_record_or_the_new_one() {
    let fresh_no_record = || {
        let mut dev = fresh(5, Slot::A);
        dev.store.lebs = [vec![0xff; LEB_SIZE], vec![0u8; LEB_SIZE]];
        dev.reg = 0;
        let (valid, _) = dev.uboot_record();
        assert!(!valid);
        let enc = record(1, Slot::A, [build(1), [0; 8]]);
        (dev, enc)
    };
    let (mut clean, _) = fresh_no_record();
    let no_record = bootctl::chosen::BootInfo {
        slot: Slot::A,
        reason: BootReason::NoRecord,
        trial: false,
        fail_count: 0,
        record_seq: 0,
    };
    let id = common::boot_id(7);
    let c = common::proof(&no_record, &id, build(1));
    let start = clean.store.ops();
    common::recreate(&mut clean.store, &no_record, &id, &c, build(1), 0).unwrap();
    let n = clean.store.ops() - start;
    for at in 0..n {
        for fault in faults() {
            let (mut dev, _) = fresh_no_record();
            let base = dev.store.ops();
            dev.store.inject(base + at, fault);
            let r = common::recreate(&mut dev.store, &no_record, &id, &c, build(1), 0);
            dev.store.power_on();
            dev.store.clear_faults();
            let rec = dev.newest();
            if r.is_ok() {
                assert_eq!(dev.store.lebs[0], dev.store.lebs[1]);
            }
            match rec {
                None => {
                    common::recreate(&mut dev.store, &no_record, &id, &c, build(1), 0).unwrap();
                }
                Some(rec) => {
                    assert_eq!(rec.seq, 1);
                    assert_eq!(rec.active, Slot::A);
                    assert!(!rec.is_bootable(Slot::B));
                    txn::repair(&mut dev.store, &no_record).unwrap();
                }
            }
            assert_eq!(dev.store.lebs[0], dev.store.lebs[1]);
            dev.reg = 0;
            let d = dev.boot(Key::None);
            assert_eq!(d.slot, Slot::A);
            assert_eq!(d.seq, 1);
        }
    }
}

#[test]
fn repair_with_asymmetric_reads_respects_the_boot_sequence() {
    use bootctl::txn::{Refusal, TxnError};

    for old in Slot::ALL {
        let new = old.other();
        for seq in [1, 0xffff_fffe] {
            let next = bootctl::seq::next(seq);
            for k in [0, 1] {
                let mut dev = fresh(seq, old);
                let committed = record(next, new, [build(1), build(2)]).encode().unwrap();
                dev.store.lebs[k] = committed.clone();
                dev.power_cut();
                let mut linux_missed = dev.clone();
                dev.uboot_unreadable = Some(k);
                assert_eq!(dev.boot(Key::None).slot, old);
                let boot = dev.boot.unwrap();
                assert_eq!(boot.record_seq, seq);
                assert_eq!(
                    txn::repair(&mut dev.store, &boot),
                    Ok(RepairReport::Repaired {
                        lnum: 1 - k,
                        seq: next
                    })
                );
                assert!(dev.store.lebs.iter().all(|raw| raw == &committed));
                assert!(matches!(
                    txn::begin_update(&mut dev.store, &boot, new),
                    Err(TxnError::Refused(Refusal::NotRunningCommitted { .. }))
                ));
                dev.reboot_orderly();
                assert_eq!(dev.boot(Key::None).slot, new);
                assert_eq!(dev.boot.unwrap().record_seq, next);

                assert_eq!(linux_missed.boot(Key::None).slot, new);
                let boot = linux_missed.boot.unwrap();
                assert_eq!(boot.record_seq, next);
                let store = &mut linux_missed.store;
                let before = store.lebs.clone();
                store.inject(store.ops() + k as u64, Fault::ReadFails);
                let start = store.ops();
                assert_eq!(
                    txn::repair(store, &boot),
                    Err(TxnError::Refused(Refusal::RecordOlderThanBoot {
                        at_boot: next,
                        now: seq
                    }))
                );
                assert_eq!(store.ops(), start + 2);
                assert_eq!(store.lebs, before);
            }
        }
    }
}

#[test]
fn repair_refuses_a_sequence_incomparable_to_the_boot_sequence() {
    for old in Slot::ALL {
        for seq in [1u32, 0x8000_0001] {
            let mut dev = fresh(seq, old);
            let other = seq ^ 0x8000_0000;
            dev.store.lebs[0] = record(other, old.other(), [build(1), build(2)])
                .encode()
                .unwrap();
            dev.power_cut();
            dev.uboot_unreadable = Some(0);
            assert_eq!(dev.boot(Key::None).slot, old);
            let boot = dev.boot.unwrap();
            assert_eq!(boot.record_seq, seq);
            let before = dev.store.lebs.clone();
            let start = dev.store.ops();
            assert_eq!(
                txn::repair(&mut dev.store, &boot),
                Err(txn::TxnError::Refused(
                    txn::Refusal::RecordChangedSinceBoot {
                        at_boot: seq,
                        now: other
                    }
                ))
            );
            assert_eq!(dev.store.ops(), start + 2);
            assert_eq!(dev.store.lebs, before);
        }
    }
}

#[test]
fn recreated_policy_allows_crash_fallback_after_installing_b() {
    let mut dev = fresh(3, Slot::A);
    dev.store.lebs = [vec![0xff; LEB_SIZE], vec![0; LEB_SIZE]];
    let boot = common::info(Slot::A, BootReason::NoRecord, 0);
    let id = common::boot_id(7);
    common::recreate(
        &mut dev.store,
        &boot,
        &id,
        &common::proof(&boot, &id, build(1)),
        build(1),
        0,
    )
    .unwrap();
    assert!(!dev.newest().unwrap().is_bootable(Slot::B));
    dev.reboot_orderly();
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    let lease = txn::begin_update(&mut dev.store, &boot, Slot::B).unwrap();
    dev.slots[1] = Content::Image {
        build: build(9),
        healthy: true,
    };
    txn::mark_installed(&mut dev.store, &boot, lease, &evidence(build(9))).unwrap();
    let request =
        txn::authorize_trial(&mut dev.store, &boot, Slot::B, &common::identity(build(9))).unwrap();
    dev.reboot_try(&request);
    let d = dev.boot(Key::None);
    assert!(d.trial);
    let trial = dev.boot.unwrap();
    let id = common::boot_id(dev.boots);
    let c = dev.proof();
    common::commit_trial(&mut dev.store, &trial, &id, &c, build(9), 1).unwrap();

    for _ in 0..4 {
        dev.crash();
        dev.boot(Key::None);
    }
    let after = dev.boot.unwrap();
    assert_eq!((after.slot, after.reason), (Slot::A, BootReason::Fallback));
}
