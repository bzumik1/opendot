#![allow(dead_code)]

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::mem::MemStore;
use bootctl::record::{self, BuildId, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::txn::{BootId, Confirmation, ImageEvidence, Sha256};
use bootctl::uboot::{self, Action, Decision, Inputs, Key, RawRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Image { build: BuildId, healthy: bool },
    Partial,
}

#[derive(Clone, Debug)]
pub struct Device {
    pub store: MemStore,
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

pub fn confirmation(dev: &Device) -> Confirmation {
    Confirmation {
        boot_id: boot_id(dev.boots),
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
        Device {
            store: MemStore::with_copies(enc.clone(), enc),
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
        record::parse(&self.store.lebs[lnum][..64]).ok()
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
        let p0 = record::parse(&self.store.lebs[0]).ok();
        let p1 = record::parse(&self.store.lebs[1]).ok();
        seq::select(p0.map(|r| r.seq), p1.map(|r| r.seq))
            .map(|i| if i == 0 { p0.unwrap() } else { p1.unwrap() })
    }

    pub fn valid_copies(&self) -> Vec<Record> {
        self.store
            .lebs
            .iter()
            .filter_map(|l| record::parse(l).ok())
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
            self.store.lebs.each_ref().map(|l| &l[..16])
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
        self.reg = d.reg;
        self.boots += 1;
        self.uboot_unreadable = None;
        self.boot = d.boot_info();
        d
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
        self.store.power_on();
        self.store.clear_faults();
        self.reg = 0;
    }

    pub fn crash(&mut self) {
        self.store.power_on();
        self.store.clear_faults();
    }

    pub fn reboot_orderly(&mut self) {
        self.reg = (self.reg & !0xff00) | (u32::from(uboot::STATE_ORDERLY) << 8);
    }

    pub fn reboot_try(&mut self, slot: Slot) {
        let st = uboot::state(slot, uboot::Kind::TrialRequest);
        self.reg = (self.reg & !0xff00) | (u32::from(st) << 8);
    }

    pub fn clear_fail_count(&mut self) {
        self.reg &= !uboot::REG_FAIL_MASK;
    }
}
