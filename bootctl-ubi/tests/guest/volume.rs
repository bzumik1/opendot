use std::collections::BTreeMap;
use std::os::unix::fs::FileExt;

use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::record::{LEB_SIZE, PAD_BYTE};
use bootctl::slot::Slot;
use bootctl::store::{IoError, RecordStore};
use bootctl::uboot::Key;
use bootctl_ubi::UbiStore;

use crate::common::oracle::{CBoot, c_boot};
use crate::common::{Content, Device, SimStore, build, record};
use crate::nand;

#[derive(Clone, Copy, Debug)]
pub struct ReadFault {
    pub at: u64,
    pub mode: &'static str,
    pub count: u32,
}

pub struct Volume {
    pub store: Option<UbiStore>,
    pub ops: u64,
    pub changes: u64,
    pub reads: Vec<u64>,
    pub quiet: bool,
    pub read_fault: Option<ReadFault>,
    pub read_faults_fired: u64,
    pub reattached: u64,
    foreign: BTreeMap<usize, (u32, u32, u64)>,
}

pub fn try_copy(lnum: usize) -> Option<Vec<u8>> {
    let mut data = vec![0; LEB_SIZE];
    match nand::open_volume(false)
        .unwrap()
        .read_exact_at(&mut data, (lnum * VOLUME_LEB_BYTES) as u64)
    {
        Ok(()) => Some(data),
        Err(e) if e.raw_os_error() == Some(libc::EBADMSG) => None,
        Err(e) => panic!("LEB {lnum}: {e}"),
    }
}

pub fn try_copies() -> [Option<Vec<u8>>; 2] {
    [0, 1].map(try_copy)
}

pub fn raw_copy(lnum: usize) -> Vec<u8> {
    try_copy(lnum).unwrap_or_else(|| panic!("LEB {lnum} is unreadable"))
}

pub fn raw_copies() -> [Vec<u8>; 2] {
    [0, 1].map(raw_copy)
}

pub fn boot_copies(reg: u32) -> CBoot {
    let raw = try_copies();
    let [c0, c1] = [0, 1].map(|l: usize| raw[l].as_ref().map(|r| &r[..64]));
    c_boot(reg, Key::None, [c0, c1], [true; 2])
}

impl Volume {
    pub fn fresh() -> Volume {
        nand::detach();
        nand::ctl("revive");
        nand::format_good();
        nand::attach();
        Volume::attached()
    }

    pub fn attached() -> Volume {
        nand::settle();
        nand::ctl("logreset");
        Volume {
            store: Some(UbiStore::open().unwrap()),
            ops: 0,
            changes: 0,
            reads: Vec::new(),
            quiet: false,
            read_fault: None,
            read_faults_fired: 0,
            reattached: 0,
            foreign: nand::foreign_pebs(),
        }
    }

    pub fn close(&mut self) {
        self.store = None;
    }

    pub fn reopen(&mut self) {
        self.store = None;
        self.store = Some(UbiStore::open().unwrap());
    }

    pub fn reattach(&mut self) {
        self.store = None;
        self.read_fault = None;
        nand::settle_if(self.quiet);
        nand::reattach();
        self.reattached += 1;
        self.store = Some(UbiStore::open().unwrap());
    }

    pub fn set(&mut self, copies: [&[u8]; 2]) {
        if self.store.as_ref().is_none_or(UbiStore::read_only) {
            self.reattach();
        }
        for (lnum, data) in copies.into_iter().enumerate() {
            if data.iter().all(|b| *b == PAD_BYTE) {
                self.store = None;
                nand::unmap(lnum as i32);
                nand::settle();
                self.reopen();
            } else {
                self.change(lnum, data).unwrap();
            }
        }
        self.ops = 0;
        self.changes = 0;
        self.reads.clear();
    }

    pub fn audit(&self) {
        for op in nand::log() {
            assert!(
                !self.foreign.contains_key(&op.peb),
                "{op:?} touched a PEB of {:?}",
                self.foreign[&op.peb]
            );
        }
        assert_eq!(nand::status("overwrites"), 0);
        for lnum in 0..2 {
            let mut tail = vec![0; VOLUME_LEB_BYTES - LEB_SIZE];
            nand::open_volume(false)
                .unwrap()
                .read_exact_at(&mut tail, (lnum * VOLUME_LEB_BYTES + LEB_SIZE) as u64)
                .unwrap();
            assert!(tail.iter().all(|b| *b == PAD_BYTE));
        }
        nand::ctl("logreset");
    }

    pub fn finish(self) {
        self.audit();
        assert!(nand::foreign_pebs() == self.foreign, "a foreign PEB moved");
    }

    fn wait_for_old_peb(&self, returned: i64, replaced: bool) {
        if self.quiet {
            nand::settle();
            return;
        }
        let want = returned + i64::from(replaced);
        nand::wait_for("the old PEB", || nand::dead() || nand::status("ec") >= want);
    }
}

impl RecordStore for Volume {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        let at = self.ops;
        self.ops += 1;
        self.reads.push(at);
        let fault = self.read_fault.filter(|f| f.at == at);
        if let Some(f) = fault {
            nand::ctl(&format!("arm {} read 1 none {}", f.mode, f.count));
        }
        let result = self.store.as_mut().unwrap().read(lnum);
        if fault.is_some() {
            self.read_faults_fired += nand::status("fired") as u64;
            nand::ctl("arm none read 1 none 1");
            self.read_fault = None;
        }
        result
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        self.ops += 1;
        self.changes += 1;
        let replaced = lnum < 2 && nand::mapped(lnum as i32);
        let returned = nand::status("ec");
        let result = self.store.as_mut().unwrap().change(lnum, data);
        if result.is_ok() {
            self.wait_for_old_peb(returned, replaced);
        }
        result
    }
}

impl SimStore for Volume {
    fn raw(&self, lnum: usize) -> Vec<u8> {
        try_copy(lnum).unwrap_or_else(|| vec![0; LEB_SIZE])
    }

    fn powered(&self) -> bool {
        !nand::dead()
    }

    fn ops(&self) -> u64 {
        self.ops
    }

    fn cut_power(&mut self) {
        nand::ctl("arm cut read 1 none 1");
        let _ = self.store.as_mut().unwrap().read(0);
        assert!(nand::dead());
    }

    fn restart(&mut self) {
        self.reattach();
    }

    fn needs_restart(&self) -> bool {
        self.store.as_ref().is_none_or(UbiStore::read_only)
    }
}

pub fn healthy(n: u8) -> Content {
    Content::Image {
        build: build(n),
        healthy: true,
    }
}

pub fn start(mut vol: Volume, seq: u32, active: Slot) -> Device<Volume> {
    let enc = record(seq, active, [build(1), build(2)]).encode().unwrap();
    vol.set([&enc, &enc]);
    let mut dev = Device::with_store(vol, [healthy(1), healthy(2)]);
    dev.boot(Key::None);
    dev
}
