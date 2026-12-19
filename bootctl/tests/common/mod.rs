#![allow(dead_code)]

pub mod oracle;
pub mod updater;

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::mem::MemStore;
use bootctl::record::{self, BuildId, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::store::RecordStore;
use bootctl::txn::{
    BootId, BootIdentity, ImageEvidence, LocalHealth, Proof, RemoteConfirmation, Sha256,
    TrialRequest,
};
use bootctl::uboot::{self, Action, Decision, Inputs, Key, RawRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Image { build: BuildId, healthy: bool },
    Partial,
}

pub trait SimStore: RecordStore {
    fn raw(&self, lnum: usize) -> Vec<u8>;
    fn powered(&self) -> bool;
    fn ops(&self) -> u64;
    fn cut_power(&mut self);
    fn restart(&mut self);

    fn needs_restart(&self) -> bool {
        false
    }
}

impl SimStore for MemStore {
    fn raw(&self, lnum: usize) -> Vec<u8> {
        self.lebs[lnum].clone()
    }

    fn powered(&self) -> bool {
        self.powered
    }

    fn ops(&self) -> u64 {
        MemStore::ops(self)
    }

    fn cut_power(&mut self) {
        self.powered = false;
    }

    fn restart(&mut self) {
        self.power_on();
        self.clear_faults();
    }
}

#[derive(Clone, Debug)]
pub struct Device<S = MemStore> {
    pub store: S,
    pub reg: u32,
    pub slots: [Content; 2],
    pub boots: u32,
    pub boot: Option<BootInfo>,
    pub uboot_unreadable: Option<usize>,
}

pub fn build(n: u8) -> BuildId {
    [n, 0x0d, 0x0e, 0x0a, 0x0d, 0xb0, 0x07, n]
}

pub fn sha(build: BuildId) -> Sha256 {
    let mut s = [0u8; 32];
    for (i, b) in s.iter_mut().enumerate() {
        *b = build[i % 8];
    }
    s
}

pub fn evidence(build: BuildId) -> ImageEvidence {
    ImageEvidence {
        manifest_fit_sha256: sha(build),
        manifest_rootfs_sha256: sha(build),
        readback_fit_sha256: sha(build),
        readback_rootfs_sha256: sha(build),
        fit_rootfs_id: build,
    }
}

pub fn boot_id(n: u32) -> BootId {
    let mut id = [0x42u8; 16];
    id[..4].copy_from_slice(&n.to_le_bytes());
    id
}

pub fn proof(boot: &BootInfo, id: &BootId, build: BuildId) -> Proof {
    Proof {
        health: LocalHealth {
            boot_id: *id,
            boot_completed: true,
            network: true,
            sshd: true,
            agent: true,
        },
        remote: RemoteConfirmation {
            seen: BootIdentity::new(boot, id, build),
        },
    }
}

pub fn record(seq: u32, active: Slot, builds: [BuildId; 2]) -> Record {
    Record {
        seq,
        active,
        flags: 0x03 | FLAG_FALLBACK_ALLOWED,
        max_fail: 3,
        commit_time: 0,
        build_id: builds,
    }
}

pub fn info(slot: Slot, reason: BootReason, seq: u32) -> BootInfo {
    BootInfo {
        slot,
        reason,
        trial: reason.is_trial(),
        fail_count: 0,
        record_seq: seq,
    }
}

impl Device {
    pub fn new(rec: &Record, slots: [Content; 2]) -> Device {
        let enc = rec.encode().unwrap();
        Device::with_store(MemStore::with_copies(enc.clone(), enc), slots)
    }
}

impl<S: SimStore> Device<S> {
    pub fn with_store(store: S, slots: [Content; 2]) -> Device<S> {
        Device {
            store,
            reg: 0,
            slots,
            boots: 0,
            boot: None,
            uboot_unreadable: None,
        }
    }

    pub fn uboot_copy(&self, lnum: usize) -> Option<Record> {
        if self.uboot_unreadable == Some(lnum) {
            return None;
        }
        record::parse(&self.store.raw(lnum)[..64]).ok()
    }

    pub fn uboot_record(&self) -> (bool, RawRecord) {
        let p0 = self.uboot_copy(0);
        let p1 = self.uboot_copy(1);
        match seq::select(p0.map(|r| r.seq), p1.map(|r| r.seq)) {
            None => (false, RawRecord::default()),
            Some(i) => {
                let r = if i == 0 { p0.unwrap() } else { p1.unwrap() };
                (
                    true,
                    RawRecord {
                        seq: r.seq,
                        active_slot: r.active.index(),
                        flags: r.flags,
                        max_fail: r.max_fail,
                    },
                )
            }
        }
    }

    pub fn newest(&self) -> Option<Record> {
        let p0 = record::parse(&self.store.raw(0)).ok();
        let p1 = record::parse(&self.store.raw(1)).ok();
        seq::select(p0.map(|r| r.seq), p1.map(|r| r.seq))
            .map(|i| if i == 0 { p0.unwrap() } else { p1.unwrap() })
    }

    pub fn valid_copies(&self) -> Vec<Record> {
        (0..2)
            .filter_map(|l| record::parse(&self.store.raw(l)).ok())
            .collect()
    }

    pub fn check_w1(&self) {
        for slot in Slot::ALL {
            if self.slots[usize::from(slot.index())] == Content::Partial {
                for r in self.valid_copies() {
                    assert!(
                        !r.is_bootable(slot),
                        "W1 violated: slot {slot} partial but a valid copy marks it bootable: {r:?}"
                    );
                }
            }
        }
    }

    pub fn check_committed_image(&self) {
        for r in self.valid_copies() {
            for slot in Slot::ALL {
                if !r.is_bootable(slot) {
                    continue;
                }
                let want = r.build_id[usize::from(slot.index())];
                match self.slots[usize::from(slot.index())] {
                    Content::Image { build, .. } => assert_eq!(
                        build, want,
                        "slot {slot} bootable in {r:?} but holds another build"
                    ),
                    Content::Partial => panic!("slot {slot} bootable in {r:?} but partial"),
                }
            }
        }
    }

    pub fn boot(&mut self, key: Key) -> Decision {
        self.check_w1();
        self.check_committed_image();
        let (record_valid, rec) = self.uboot_record();
        assert!(
            record_valid,
            "no valid record copy left: {:?}",
            [0, 1].map(|l| self.store.raw(l)[..16].to_vec())
        );
        let input = Inputs {
            el: 2,
            reg: self.reg,
            key,
            record_valid,
            record: rec,
        };
        let first = uboot::decide(&input);
        if !first.trial && first.slot != first.committed {
            let y = usize::from(first.slot.index());
            assert!(
                matches!(self.slots[y], Content::Image { .. }),
                "U-Boot chose fallback into a partial slot {:?}",
                first
            );
        }
        let slots = self.slots;
        let d = uboot::boot(&input, |s| {
            matches!(slots[usize::from(s.index())], Content::Image { .. })
        });
        assert_ne!(d.action, Action::Stop, "U-Boot stopped: {d:?}");
        let c = self.c_boot(key);
        assert_eq!(
            c.decision,
            oracle::fmt_decision(&d),
            "the U-Boot C code and the model boot differently from the stored copies"
        );
        self.reg = c.reg;
        self.boots += 1;
        self.uboot_unreadable = None;
        self.boot = d.boot_info();
        d
    }

    pub fn c_boot(&self, key: Key) -> oracle::CBoot {
        let raw = [0, 1].map(|l| self.store.raw(l));
        let copies = [0, 1].map(|l| (self.uboot_unreadable != Some(l)).then(|| &raw[l][..64]));
        let loads = self.slots.map(|s| matches!(s, Content::Image { .. }));
        oracle::c_boot(self.reg, key, copies, loads)
    }

    pub fn proof(&self) -> Proof {
        let boot = self.boot.unwrap();
        proof(&boot, &boot_id(self.boots), self.running_build())
    }

    pub fn running(&self) -> Slot {
        self.boot.unwrap().slot
    }

    pub fn running_content(&self) -> Content {
        self.slots[usize::from(self.running().index())]
    }

    pub fn running_build(&self) -> BuildId {
        match self.running_content() {
            Content::Image { build, .. } => build,
            Content::Partial => panic!("running a partial slot"),
        }
    }

    pub fn power_cut(&mut self) {
        self.store.restart();
        self.reg = 0;
    }

    pub fn crash(&mut self) {
        self.store.restart();
    }

    pub fn reboot_orderly(&mut self) {
        self.reg = (self.reg & !0xff00) | (u32::from(uboot::STATE_ORDERLY) << 8);
    }

    pub fn reboot_try(&mut self, request: &TrialRequest) {
        let st = uboot::state(request.slot(), uboot::Kind::TrialRequest);
        self.reg = (self.reg & !0xff00) | (u32::from(st) << 8);
    }

    pub fn clear_fail_count(&mut self) {
        self.reg &= !uboot::REG_FAIL_MASK;
    }
}
