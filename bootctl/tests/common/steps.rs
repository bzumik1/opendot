use bootctl::chosen::{BootInfo, BootReason};
use bootctl::record::Record;
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, TxnError};

use super::updater::idx;
use super::{boot_id, build, evidence, info, proof_before, record};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Disable,
    Install,
    Commit,
    Adopt,
    Disarm,
}

pub const STEPS: [Step; 5] = [
    Step::Disable,
    Step::Install,
    Step::Commit,
    Step::Adopt,
    Step::Disarm,
];

pub struct Case {
    pub boot: BootInfo,
    pub before: Record,
    pub after: Record,
}

pub fn case(step: Step, seq: u32, x: Slot) -> Case {
    let y = x.other();
    let mut before = record(seq, x, [build(1), build(2)]);
    let mut after = before;
    after.seq = seq::next(seq);
    let boot = match step {
        Step::Disable => info(x, BootReason::Normal, seq),
        Step::Disarm => info(x, BootReason::TrialFailed, seq),
        Step::Install => {
            before.flags &= !y.bootable_flag();
            before.build_id[idx(y)] = [0; 8];
            info(x, BootReason::Normal, seq)
        }
        Step::Commit => info(y, BootReason::Trial, seq),
        Step::Adopt => info(y, BootReason::Fallback, seq),
    };
    match step {
        Step::Disable | Step::Disarm => {
            after.flags &= !y.bootable_flag();
            after.build_id[idx(y)] = [0; 8];
        }
        Step::Install => after.build_id[idx(y)] = build(9),
        Step::Commit => after.active = y,
        Step::Adopt => {
            after.active = y;
            after.flags &= !x.bootable_flag();
        }
    }
    Case {
        boot,
        before,
        after,
    }
}

pub fn apply(step: Step, vol: &mut dyn RecordStore, c: &Case) -> Result<(), TxnError> {
    let id = boot_id(3);
    let running = c.before.build_id[idx(c.boot.slot)];
    let p = proof_before(&c.boot, &id, &c.before);
    let target = c.boot.slot.other();
    match step {
        Step::Disable | Step::Disarm => txn::begin_update(vol, &c.boot, target).map(drop),
        Step::Install => {
            let lease = txn::begin_update(vol, &c.boot, target)?;
            txn::mark_installed(vol, &c.boot, lease, &evidence(build(9))).map(drop)
        }
        Step::Commit => super::commit_trial(vol, &c.boot, &id, &p, running, 0).map(drop),
        Step::Adopt => {
            let approval = txn::OperatorApproval { boot_id: id };
            super::adopt_running(vol, &c.boot, &id, &approval, &p, running, 0).map(drop)
        }
    }
}
