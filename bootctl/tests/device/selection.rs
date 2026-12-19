use bootctl::chosen::BootReason;
use bootctl::mem::MemStore;
use bootctl::uboot::{self, Action, Decision, Key, Kind, Reason};
use bootctl::{RunningSystem, Slot};

use crate::common::oracle::{self, CBoot};
use crate::common::{build, info, record};

const WARM_RESET_BITS: u32 = 0x2003;

fn boot(reg: u32, copies: &[Vec<u8>; 2]) -> CBoot {
    let copies = [0, 1].map(|l| Some(&copies[l][..bootctl::record::RECORD_LEN]));
    let c = oracle::c_boot(reg, Key::None, copies, [true; 2]);
    assert!(!c.stopped, "{c:?}");
    c
}

fn warm_reset(reg: u32) -> u32 {
    assert_eq!(reg & uboot::REG_MODE_MASK, 0);
    reg | WARM_RESET_BITS
}

fn reboot(reg: u32, state: u8) -> u32 {
    warm_reset((reg & !uboot::REG_STATE_MASK) | (u32::from(state) << uboot::REG_STATE_SHIFT))
}

fn expect(c: &CBoot, slot: Slot, reason: BootReason, seq: u32, fail_count: u8) {
    let trial = reason == BootReason::Trial;
    let state = uboot::state(slot, if trial { Kind::Trial } else { Kind::Committed });
    let expected = Decision {
        action: Action::Boot,
        reason: Reason::Boot(reason),
        slot,
        committed: if trial { slot.other() } else { slot },
        trial,
        record_valid: true,
        flags: 7,
        tried: 0,
        state,
        fail_count,
        seq,
        reg: uboot::reg_compose(c.reg, state, fail_count),
    };
    assert_eq!(c.decision, oracle::fmt_decision(&expected));
}

pub fn initial(running: &RunningSystem) -> Vec<u8> {
    let slot = running.boot().slot;
    assert_eq!(*running.boot(), info(slot, BootReason::Trial, 2));
    let mut builds = [build(2); 2];
    builds[usize::from(slot.index())] = running.build().system.build_id();
    record(2, slot.other(), builds).encode().unwrap()
}

pub fn verify(store: &MemStore, running: &RunningSystem, committed: bool) {
    let slot = running.boot().slot;
    let initial = initial(running);
    let initial = [initial.clone(), initial];
    let old = boot(0, &initial);
    expect(&old, slot.other(), BootReason::Normal, 2, 0);
    let request = uboot::state(slot, Kind::TrialRequest);
    let trial = boot(reboot(old.reg, request), &initial);
    expect(&trial, slot, BootReason::Trial, 2, 0);

    let watchdog = boot(warm_reset(trial.reg), &store.lebs);
    if committed {
        expect(&watchdog, slot, BootReason::Normal, 3, 1);
        let orderly = boot(reboot(trial.reg, uboot::STATE_ORDERLY), &store.lebs);
        expect(&orderly, slot, BootReason::Normal, 3, 0);
    } else {
        assert_eq!(store.lebs, initial);
        expect(&watchdog, slot.other(), BootReason::TrialFailed, 2, 0);
    }
}

#[test]
fn the_watchdog_follows_the_record_in_both_trial_directions() {
    for slot in [Slot::A, Slot::B] {
        let running = crate::common::running(
            &info(slot, BootReason::Trial, 2),
            &crate::common::boot_id(1),
            build(1),
        );
        let before = initial(&running);
        verify(
            &MemStore::with_copies(before.clone(), before),
            &running,
            false,
        );
        let mut builds = [build(2); 2];
        builds[usize::from(slot.index())] = build(1);
        let after = record(3, slot, builds).encode().unwrap();
        verify(&MemStore::with_copies(after.clone(), after), &running, true);
    }
}
