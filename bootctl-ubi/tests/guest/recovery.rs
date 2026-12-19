use crate::{
    checkpoint, common, finish, health, prepare, require_synthetic_guest, selection, volume,
};
use bootctl::control::{Item, Recovery};
use bootctl::record::{FLAG_FALLBACK_ALLOWED, LEB_SIZE};
use bootctl::txn::{self, HealthCheck, OperatorApproval, Proof, Refusal, TxnError};
use bootctl::uboot::{self, Action, Decision, Kind, Reason};
use bootctl::{
    BootReason, Confirmer, ControlError, Controller, DeviceLink, Ledger, RunningSystem, Slot,
    Snapshot,
};
use std::path::Path;
use std::time::Instant;

fn decision(
    reg: u32,
    copies: &[Vec<u8>; 2],
    active: Slot,
    reason: BootReason,
    seq: u32,
    count: u8,
    copy: i32,
) -> u32 {
    let c = selection::boot(reg, copies);
    let fallback =
        matches!(reason, BootReason::Fallback | BootReason::BothFailing) && seq == 2 && count != 6;
    let slot = if fallback { active.other() } else { active };
    let state = uboot::state(
        slot,
        if fallback {
            Kind::Fallback
        } else {
            Kind::Committed
        },
    );
    let flags = match seq {
        0 => 1,
        2 => 7,
        _ => active.bootable_flag() | FLAG_FALLBACK_ALLOWED,
    };
    let expected = Decision {
        action: if reason == BootReason::BothFailing {
            Action::BothFailing
        } else {
            Action::Boot
        },
        reason: Reason::Boot(reason),
        slot,
        committed: active,
        trial: false,
        record_valid: seq != 0,
        flags,
        tried: 0,
        state,
        fail_count: count,
        seq,
        reg: uboot::reg_compose(reg, state, count),
    };
    assert_eq!(c.copy, copy);
    assert_eq!(c.decision, common::oracle::fmt_decision(&expected));
    c.reg
}

fn handoff(running: &RunningSystem, copies: &[Vec<u8>; 2]) -> u32 {
    let boot = running.boot();
    let slot = boot.slot;
    assert!(!boot.trial);
    if boot.reason == BootReason::NoRecord {
        assert_eq!(*boot, common::info(Slot::A, BootReason::NoRecord, 0));
        return decision(0, copies, Slot::A, boot.reason, 0, 0, -1);
    }
    let count = match boot.reason {
        BootReason::Fallback => 3,
        BootReason::BothFailing => 7,
        _ => panic!(),
    };
    assert_eq!((boot.record_seq, boot.fail_count), (2, count));
    let mut reg = decision(0, copies, slot.other(), BootReason::Normal, 2, 0, 0);
    for n in 1..=count {
        let reason = match n {
            1 | 2 => BootReason::Normal,
            3..=5 => BootReason::Fallback,
            _ => BootReason::BothFailing,
        };
        reg = decision(
            selection::warm_reset(reg),
            copies,
            slot.other(),
            reason,
            2,
            n as u8,
            0,
        );
    }
    reg
}

#[test]
#[ignore = "requires isolated ARM64 synthetic NAND and agent"]
fn manual() {
    require_synthetic_guest();
    let running = RunningSystem::read().unwrap();
    let boot = running.boot();
    let slot = boot.slot;
    let reason = boot.reason.name();
    assert_eq!(std::env::var("OPENDOT_EXPECT").unwrap(), reason);
    let absent = boot.reason == BootReason::NoRecord;
    let mut builds = if absent {
        [[0; 8]; 2]
    } else {
        [common::build(2); 2]
    };
    builds[usize::from(slot.index())] = running.build().system.build_id();
    let mut expected = common::record(2, slot.other(), builds);
    let initial = if absent {
        vec![0; LEB_SIZE]
    } else {
        expected.encode().unwrap()
    };
    let mut store = prepare(&initial);
    let before = checkpoint(&mut store, 0);
    let reg = handoff(&running, &before);
    let mut link = health::Watched::start(&running, DeviceLink::default());
    let mut controller = Controller::new(
        common::controller_key(),
        Ledger::create(Path::new("/tmp/board/recovery")).unwrap(),
    );
    let key = common::device_key(1);
    let device = key.verifying_key().to_bytes();
    let mut confirmer = Confirmer::new(key, common::controller_key().verifying_key());
    let approval = OperatorApproval {
        boot_id: *running.boot_id(),
    };
    let request = Recovery {
        boot_id: approval.boot_id,
        slot,
        build: *running.build(),
    };
    let mut confirm = |snapshot: &Snapshot| {
        let nonce = controller.query(&device, Instant::now()).unwrap();
        let msg = confirmer
            .statement(&running, snapshot, nonce, Instant::now())
            .unwrap();
        let signature = controller.confirm_recovery(&device, &request, &msg, Instant::now())?;
        Ok::<_, ControlError>(confirmer.accept(&signature, Instant::now()).unwrap())
    };
    for (offset, mode) in [(0, "fail"), (1, "ecc")] {
        let fired = store.read_faults_fired;
        store.read_fault = Some(volume::ReadFault {
            at: store.ops + offset,
            mode,
            count: 1000,
        });
        let snapshot = Snapshot::load(&mut store);
        assert!(store.read_faults_fired > fired && !snapshot.fully_readable());
        assert!(matches!(
            confirm(&snapshot),
            Err(ControlError::Mismatch(Item::Record))
        ));
        assert_eq!(checkpoint(&mut store, 0), before);
    }
    let attempt = |store: &mut volume::Volume, link: &mut health::Watched, remote| {
        let proof = Proof {
            health: link.device.health(&running).unwrap(),
            remote,
        };
        if absent {
            txn::recreate(store, &running, &proof, link, 0)
        } else {
            txn::adopt_running(store, &running, &approval, &proof, link, 0)
        }
    };
    for (offset, mode) in [(0, "ecc"), (1, "fail")] {
        link.round_now().unwrap();
        let remote = confirm(&Snapshot::load(&mut store)).unwrap();
        let fired = store.read_faults_fired;
        store.read_fault = Some(volume::ReadFault {
            at: store.ops + offset,
            mode,
            count: 1000,
        });
        assert_eq!(
            attempt(&mut store, &mut link, remote),
            Err(TxnError::Refused(Refusal::Unreadable))
        );
        assert!(store.read_faults_fired > fired);
        assert_eq!(checkpoint(&mut store, 0), before);
    }
    link.round_now().unwrap();
    if !absent {
        let mut other = expected;
        other.max_fail += 1;
        let bytes = other.encode().unwrap();
        let mut fixture = bootctl::mem::MemStore::with_copies(bytes.clone(), bytes);
        let remote = confirm(&Snapshot::load(&mut fixture)).unwrap();
        assert_eq!(
            attempt(&mut store, &mut link, remote),
            Err(TxnError::Refused(Refusal::ConfirmationForAnotherRecord))
        );
        assert_eq!(checkpoint(&mut store, 0), before);
    }
    assert_eq!(link.checks, 0);
    let first = confirm(&Snapshot::load(&mut store)).unwrap();
    assert_eq!(
        attempt(&mut store, &mut link, first),
        Err(TxnError::Refused(Refusal::Unhealthy(HealthCheck::Agent)))
    );
    assert_eq!(checkpoint(&mut store, 0), before);
    health::signal_guest("resume-agent", "resumed");
    link.round_now().unwrap();
    let retry = confirm(&Snapshot::load(&mut store)).unwrap();
    let report = attempt(&mut store, &mut link, retry).unwrap();
    report.settled.unwrap();
    assert_eq!((link.checks, link.settlements), (2, 0));
    expected.active = slot;
    expected.seq = if absent { 1 } else { 3 };
    expected.flags = slot.bootable_flag() | FLAG_FALLBACK_ALLOWED;
    assert_eq!(report.record, expected);
    let saved = checkpoint(&mut store, 2);
    assert_eq!(saved, [(); 2].map(|_| expected.encode().unwrap()));
    let seq = expected.seq;
    let normal = BootReason::Normal;
    let next = if boot.fail_count == 7 {
        BootReason::BothFailing
    } else {
        normal
    };
    decision(
        selection::warm_reset(reg),
        &saved,
        slot,
        next,
        seq,
        boot.fail_count as u8 + 1,
        0,
    );
    decision(
        selection::reboot(reg, uboot::STATE_ORDERLY),
        &saved,
        slot,
        normal,
        seq,
        0,
        0,
    );
    let cleared = uboot::reg_compose(reg, uboot::reg_state(reg), 0);
    decision(
        selection::warm_reset(cleared),
        &saved,
        slot,
        normal,
        seq,
        1,
        0,
    );
    decision(0, &saved, slot, normal, seq, 0, 0);
    for i in 0..2 {
        let mut split = before.clone();
        split[i] = saved[i].clone();
        decision(0, &split, slot, normal, seq, 0, i as i32);
    }
    finish(store);
    println!(
        "LAB recovery reason={reason} slot={slot} read_errors=4 stalled_writes=0 retry_writes=2 cold={slot} seq={seq}"
    );
}
