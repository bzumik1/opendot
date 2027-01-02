#![allow(dead_code)]

pub mod board;
pub mod oracle;
pub mod steps;
pub mod updater;

use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::confirm::{Confirmer, RemoteConfirmation, STATEMENT_BYTES, SigningKey};
use bootctl::file::{FileError, FileStore};
use bootctl::identity::{BootId, BuildIdentity, RunningSystem, Sha256, SystemId};
use bootctl::mem::MemStore;
use bootctl::record::{self, BuildId, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::RecordStore;
use bootctl::supervisor::{Moment, SupervisorCheck, SupervisorLink, SupervisorReport};
use bootctl::txn::{
    self, CommitReport, ImageEvidence, LocalHealth, OperatorApproval, Proof, TrialRequest, TxnError,
};
use bootctl::uboot::{self, Action, Decision, Inputs, Key, RawRecord};
use ed25519_dalek::Signer;

pub fn open_again(dir: &Path) -> FileStore {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match FileStore::open(dir) {
            Err(FileError::Busy) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5));
            }
            store => return store.unwrap(),
        }
    }
}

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

pub fn identity(build: BuildId) -> BuildIdentity {
    BuildIdentity {
        fit_sha256: sha(build).map(|b| b ^ 0xa5),
        system: SystemId {
            bytes: 73728,
            sha256: sha(build),
        },
    }
}

pub fn evidence(build: BuildId) -> ImageEvidence {
    ImageEvidence {
        manifest: identity(build),
        readback: identity(build),
        fit_system: identity(build).system,
    }
}

pub fn boot_id(n: u32) -> BootId {
    let mut id = [0x42u8; 16];
    id[..4].copy_from_slice(&n.to_le_bytes());
    id
}

pub fn hex(bytes: &[u8]) -> String {
    oracle::hex(bytes)
}

pub fn uuid(id: &BootId) -> String {
    let h = hex(id);
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

pub fn chosen(boot: &BootInfo, fit: &Sha256) -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("opendot,slot", format!("{}\0", boot.slot).into_bytes()),
        (
            "opendot,boot-reason",
            format!("{}\0", boot.reason.name()).into_bytes(),
        ),
        (
            "opendot,trial",
            u32::from(boot.trial).to_be_bytes().to_vec(),
        ),
        ("opendot,fail-count", boot.fail_count.to_be_bytes().to_vec()),
        ("opendot,record-seq", boot.record_seq.to_be_bytes().to_vec()),
        ("opendot,fit-sha256", fit.to_vec()),
    ]
}

pub fn stage1(slot: Slot, id: &BootId, system: &SystemId) -> String {
    format!(
        "format 1\nboot-id {}\nslot {slot}\nslot-policy uboot\nbytes {}\nsha256 {}\n",
        uuid(id),
        system.bytes,
        hex(&system.sha256)
    )
}

pub fn running_as(boot: &BootInfo, id: &BootId, build: &BuildIdentity) -> RunningSystem {
    let props = chosen(boot, &build.fit_sha256);
    RunningSystem::from_parts(
        |name| {
            props
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.as_slice())
        },
        &format!("{}\n", uuid(id)),
        &stage1(boot.slot, id, &build.system),
    )
    .unwrap()
}

pub fn running(boot: &BootInfo, id: &BootId, build: BuildId) -> RunningSystem {
    let mut identity = identity(build);
    if build == [0; 8] {
        identity.fit_sha256 = [1; 32];
    }
    running_as(boot, id, &identity)
}

pub fn device_key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub fn controller_key() -> SigningKey {
    SigningKey::from_bytes(&[0xc0; 32])
}

pub fn confirm_by_hand(key: &SigningKey, signed_statement: &[u8]) -> [u8; 64] {
    let mut message = b"opendot trial confirmation 2\0".to_vec();
    message.extend_from_slice(&signed_statement[..STATEMENT_BYTES]);
    key.sign(&message).to_bytes()
}

pub fn with_unknown_flag(mut raw: Vec<u8>) -> Vec<u8> {
    raw[13] |= 8;
    let crc = bootctl::crc::crc32(&raw[..60]);
    raw[60..64].copy_from_slice(&crc.to_le_bytes());
    raw
}

pub fn supervisor_text(running: &RunningSystem) -> String {
    let boot = running.boot();
    format!(
        "format 2\nboot-id {}\nslot {}\ntrial {}\nchecked 200.00\nalive 1\nnetwork 1\nfeed 1\n\
         keepalive ok\nkeepalive-failures 0\nfed 200.01\ndeadline 300\nconfirmed {}\n\
         commit-deadline {}\ncommitted never\nexpired 0\nend\n",
        uuid(running.boot_id()),
        boot.slot,
        u8::from(boot.trial),
        if boot.trial { "26.10" } else { "never" },
        if boot.reason == BootReason::Trial {
            "900"
        } else {
            "none"
        }
    )
}

pub fn health_from(supervisor: &str, now: Instant) -> LocalHealth {
    LocalHealth {
        supervisor: SupervisorReport::from_parts(supervisor, "201.00 1.00\n", now).unwrap(),
        boot_completed: true,
        agent: true,
    }
}

pub fn health(running: &RunningSystem, now: Instant) -> LocalHealth {
    health_from(&supervisor_text(running), now)
}

pub fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

pub struct HealthyLink {
    text: String,
    now: Instant,
    asked: Option<String>,
}

impl HealthyLink {
    pub fn new(running: &RunningSystem, now: Instant) -> HealthyLink {
        HealthyLink {
            text: supervisor_text(running)
                .replace("checked 200.00", "checked 201.00")
                .replace("fed 200.01", "fed 201.00"),
            now,
            asked: None,
        }
    }
}

impl txn::CommitLink for HealthyLink {
    fn check_local(&mut self, _: &RunningSystem) -> Result<(), txn::HealthCheck> {
        Ok(())
    }
}

impl SupervisorLink for HealthyLink {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Ok(Moment {
            monotonic: self.now,
            uptime: Duration::from_secs(201),
        })
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        self.asked = Some(request.to_owned());
        Ok(())
    }

    fn answer(&mut self, _timeout: Duration) -> Result<String, SupervisorCheck> {
        let request = self.asked.as_ref().ok_or(SupervisorCheck::NoReply)?;
        let (kind, nonce) = request.split_once(' ').unwrap();
        let text = match kind {
            "committed" => self.text.replace("committed never", "committed 201.00"),
            _ => self.text.clone(),
        };
        Ok(format!("reply {nonce}\n{text}"))
    }
}

pub fn remote_at(running: &RunningSystem, now: Instant) -> RemoteConfirmation {
    let boot = running.boot();
    let mut builds = [build(1), build(2)];
    builds[usize::from(boot.slot.index())] = running.build().system.build_id();
    let mut store = match record(boot.record_seq, boot.slot.other(), builds).encode() {
        Ok(raw) => MemStore::with_copies(raw.clone(), raw),
        Err(_) => MemStore::erased(),
    };
    remote_with(running, now, &mut store)
}

pub fn remote_with(
    running: &RunningSystem,
    now: Instant,
    store: &mut MemStore,
) -> RemoteConfirmation {
    let mut confirmer = Confirmer::new(device_key(1), controller_key().verifying_key());
    let record = Snapshot::load(store);
    let statement = confirmer.statement(running, &record, [7; 32], now).unwrap();
    let confirmation = confirm_by_hand(&controller_key(), &statement);
    confirmer.accept(&confirmation, now).unwrap()
}

pub fn proof_of(running: &RunningSystem) -> Proof {
    Proof {
        health: health(running, epoch()),
        remote: remote_at(running, epoch()),
    }
}

pub fn proof(boot: &BootInfo, id: &BootId, build: BuildId) -> Proof {
    proof_of(&running(boot, id, build))
}

pub fn proof_before(boot: &BootInfo, id: &BootId, before: &Record) -> Proof {
    let raw = before.encode().unwrap();
    let running = running(boot, id, before.build_id[usize::from(boot.slot.index())]);
    Proof {
        health: health(&running, epoch()),
        remote: remote_with(
            &running,
            epoch(),
            &mut MemStore::with_copies(raw.clone(), raw),
        ),
    }
}

pub fn commit_trial(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    id: &BootId,
    proof: &Proof,
    build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let running = running(boot, id, build);
    let mut link = HealthyLink::new(&running, epoch());
    txn::commit_trial(store, &running, proof, &mut link, commit_time)
}

pub fn adopt_running(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    id: &BootId,
    approval: &OperatorApproval,
    proof: &Proof,
    build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let running = running(boot, id, build);
    let mut link = HealthyLink::new(&running, epoch());
    txn::adopt_running(store, &running, approval, proof, &mut link, commit_time)
}

pub fn recreate(
    store: &mut dyn RecordStore,
    boot: &BootInfo,
    id: &BootId,
    proof: &Proof,
    build: BuildId,
    commit_time: u64,
) -> Result<CommitReport, TxnError> {
    let running = running(boot, id, build);
    let mut link = HealthyLink::new(&running, epoch());
    txn::recreate(store, &running, proof, &mut link, commit_time)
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
        let running = running(&boot, &boot_id(self.boots), self.running_build());
        let mut snapshot = MemStore::with_copies(self.store.raw(0), self.store.raw(1));
        Proof {
            health: health(&running, epoch()),
            remote: remote_with(&running, epoch(), &mut snapshot),
        }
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
