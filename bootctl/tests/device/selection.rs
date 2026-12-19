use bootctl::chosen::BootReason;
use bootctl::mem::MemStore;
use bootctl::uboot::{self, Key, Kind};
use bootctl::{RunningSystem, Slot};

use crate::common::oracle::{self, CBoot};
use crate::common::{build, info, record};

const WARM_RESET_BITS: u32 = 0x2003;

fn boot(reg: u32, copies: &[Vec<u8>; 2]) -> CBoot {
    let copies = [0, 1].map(|l| Some(&copies[l][..64]));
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

fn expect(c: &CBoot, decision: &str) {
    assert_eq!(c.decision, format!("{decision} {}", c.reg));
}

pub fn verify(store: &MemStore, running: &RunningSystem, committed: bool) {
    assert_eq!(*running.boot(), info(Slot::A, BootReason::Trial, 2));
    let builds = [running.build().system.build_id(), build(2)];
    let initial = record(2, Slot::B, builds).encode().unwrap();
    let initial = [initial.clone(), initial];

    let old = boot(0, &initial);
    expect(&old, "3 0 1 1 0 1 7 0 178 0 2");
    let request = uboot::state(Slot::A, Kind::TrialRequest);
    let trial = boot(reboot(old.reg, request), &initial);
    expect(&trial, "3 1 0 1 1 1 7 0 163 0 2");

    let watchdog = boot(warm_reset(trial.reg), &store.lebs);
    if committed {
        expect(&watchdog, "3 0 0 0 0 1 7 0 162 1 3");
        let orderly = boot(reboot(trial.reg, uboot::STATE_ORDERLY), &store.lebs);
        expect(&orderly, "3 0 0 0 0 1 7 0 162 0 3");
    } else {
        assert_eq!(store.lebs, initial);
        expect(&watchdog, "3 3 1 1 0 1 7 0 178 0 2");
    }
}
