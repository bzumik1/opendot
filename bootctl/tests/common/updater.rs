use std::sync::atomic::{AtomicU64, Ordering};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::record::BuildId;
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::txn;
use bootctl::uboot::Key;

use super::{Content, Device, SimStore, boot_id, build, evidence, identity};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    TrialFailed,
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub new: BuildId,
    pub healthy: bool,
    pub cut_in_image: bool,
    pub retry_failed_trial: bool,
}

#[derive(Debug)]
pub struct Interrupted;

pub const MAX_STEPS: u32 = 60;

pub fn idx(slot: Slot) -> usize {
    usize::from(slot.index())
}

pub static NEWER_THAN_BOOT: AtomicU64 = AtomicU64::new(0);

fn tally_newer_than_boot() {
    NEWER_THAN_BOOT.fetch_add(1, Ordering::Relaxed);
}

fn lost<S: SimStore>(dev: &Device<S>) -> Result<(), Interrupted> {
    if dev.store.powered() {
        Ok(())
    } else {
        Err(Interrupted)
    }
}

fn try_slot<S: SimStore>(
    dev: &mut Device<S>,
    boot: &BootInfo,
    target: Slot,
    build: BuildId,
) -> Result<(), Interrupted> {
    let request = txn::authorize_trial(&mut dev.store, boot, target, &identity(build));
    lost(dev)?;
    if let Ok(request) = request {
        assert_eq!(request.slot(), target);
        assert_eq!(dev.store.raw(0), dev.store.raw(1));
        dev.reboot_try(&request);
        dev.boot(Key::None);
    }
    Ok(())
}

pub fn drive<S: SimStore>(dev: &mut Device<S>, plan: &mut Plan) -> Result<Outcome, Interrupted> {
    for _ in 0..MAX_STEPS {
        if dev.store.needs_restart() {
            dev.store.restart();
            dev.reboot_orderly();
            dev.boot(Key::None);
        }
        let boot = dev.boot.expect("running");
        let repaired = txn::repair(&mut dev.store, &boot);
        lost(dev)?;
        if repaired.is_err() {
            continue;
        }
        if matches!(dev.running_content(), Content::Image { healthy: true, .. }) {
            dev.clear_fail_count();
        }
        let rec = dev.newest().expect("valid record after repair");
        let running = boot.slot;

        if boot.trial {
            assert_eq!(boot.reason, BootReason::Trial, "sim never presses Vol+");
            if rec.active == running {
                dev.reboot_orderly();
                dev.boot(Key::None);
                continue;
            }
            let healthy = matches!(dev.running_content(), Content::Image { healthy: true, .. });
            if !healthy {
                dev.crash();
                dev.boot(Key::None);
                continue;
            }
            let proof = dev.proof();
            let id = boot_id(dev.boots);
            let running_build = dev.running_build();
            let r = super::commit_trial(&mut dev.store, &boot, &id, &proof, running_build, 1);
            lost(dev)?;
            if r.is_ok() {
                dev.reboot_orderly();
                dev.boot(Key::None);
            }
            continue;
        }

        if rec.active != running {
            assert!(
                bootctl::seq::is_newer(rec.seq, boot.record_seq),
                "running slot is not the committed one, and U-Boot booted the newest record: {boot:?} {rec:?}"
            );
            let lease = txn::begin_update(&mut dev.store, &boot, running.other());
            assert!(matches!(
                lease,
                Err(txn::TxnError::Refused(
                    txn::Refusal::NotRunningCommitted { .. }
                ))
            ));
            tally_newer_than_boot();
            dev.reboot_orderly();
            dev.boot(Key::None);
            continue;
        }
        let y = running.other();
        if dev.running_build() == plan.new {
            return Ok(Outcome::Updated);
        }
        let y_ready = rec.is_bootable(y)
            && rec.build_id[idx(y)] == plan.new
            && dev.slots[idx(y)]
                == (Content::Image {
                    build: plan.new,
                    healthy: plan.healthy,
                });
        if boot.reason == BootReason::TrialFailed
            && rec.build_id[idx(y)] == plan.new
            && !plan.retry_failed_trial
        {
            if rec.is_bootable(y) {
                let r = txn::begin_update(&mut dev.store, &boot, y);
                lost(dev)?;
                if r.is_err() {
                    continue;
                }
            }
            return Ok(Outcome::TrialFailed);
        }
        if y_ready {
            try_slot(dev, &boot, y, plan.new)?;
            continue;
        }
        let lease = match txn::begin_update(&mut dev.store, &boot, y) {
            Ok(l) => l,
            Err(_) => {
                lost(dev)?;
                continue;
            }
        };
        dev.slots[idx(y)] = Content::Partial;
        dev.check_w1();
        if plan.cut_in_image {
            plan.cut_in_image = false;
            dev.store.cut_power();
            return Err(Interrupted);
        }
        dev.slots[idx(y)] = Content::Image {
            build: plan.new,
            healthy: plan.healthy,
        };
        let r = txn::mark_installed(&mut dev.store, &boot, lease, &evidence(plan.new));
        lost(dev)?;
        dev.check_w1();
        dev.check_committed_image();
        if r.is_ok() {
            try_slot(dev, &boot, y, plan.new)?;
        }
    }
    panic!("no progress after {MAX_STEPS} steps: {:?}", dev.boot);
}

pub fn plan(healthy: bool) -> Plan {
    Plan {
        new: build(9),
        healthy,
        cut_in_image: false,
        retry_failed_trial: false,
    }
}

pub fn assert_final<S: SimStore>(dev: &mut Device<S>, new: BuildId) {
    dev.store.restart();
    let snap = Snapshot::load(&mut dev.store);
    assert!(snap.consistent(), "copies differ at the end: {:?}", snap);
    let rec = *snap.newest().unwrap();
    assert_eq!(rec.active, dev.running());
    assert_eq!(dev.running_build(), new);
    assert_eq!(rec.build_id[idx(rec.active)], new);
    assert!(!dev.boot.unwrap().trial);
}
