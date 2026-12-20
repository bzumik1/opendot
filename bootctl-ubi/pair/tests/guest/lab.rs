#[path = "commit_reset.rs"]
mod commit_reset;
pub use commit_reset::commit_reset;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::control::Outcome as LedgerOutcome;
use bootctl::file::{FileStore, VOLUME_LEB_BYTES};
use bootctl::identity::{hex, unhex};
use bootctl::record::{self, Record};
use bootctl::slot::Slot;
use bootctl::txn::{self, Refusal, TxnError};
use bootctl::uboot::{self, Key, Kind};
use bootctl::{Controller, Ledger, Order, Reply};
use otactl::approved::Package;

use crate::common::controller_key;
use crate::common::oracle::c_boot;
use crate::device::Device;
use crate::nand;
use crate::spec::{Shape, Spec};
use crate::trust::{bench, keys, listed, signed, trust};
use crate::volumes::{Part, announce, attribute, mapped, measure, open_volume, tail_is_blank};
use crate::wire::{Fault, Stage, Wire};

pub const BUILDS: &str = "/inputs/builds";
pub const LAYOUT: u32 = 0x7fff_efff;
const ROW: usize = 172;
const TABLE: usize = 128 * ROW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Torn,
    Empty,
    Old,
    New,
    Other,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub system: Held,
    pub fit: Held,
    pub marked: bool,
    pub copies_lost: usize,
    pub diverged: bool,
}

impl Outcome {
    pub fn name(&self) -> String {
        let marked = if self.marked { "bootable" } else { "not" };
        format!("{:?}/{:?}/{marked}", self.system, self.fit)
    }
}

type Map = BTreeMap<usize, (u32, u32, u64)>;

pub struct Flash {
    pub map: Map,
    pub rows: [Vec<u8>; 2],
}

impl Flash {
    pub fn scan() -> Flash {
        let raw = nand::raw_mtd();
        let map: Map = (0..nand::PEBS)
            .filter_map(|p| nand::vid(&raw, p).map(|v| (p, (v.volume, v.lnum, v.sqnum))))
            .collect();
        let rows = [0, 1].map(|copy| {
            let (peb, _) = map
                .iter()
                .filter(|(_, (v, l, _))| (*v, *l) == (LAYOUT, copy))
                .max_by_key(|(_, (_, _, s))| *s)
                .unwrap();
            let mut table = vec![0; TABLE];
            let at = *peb as u64 * nand::PEB_BYTES + nand::PAGE as u64;
            raw.read_exact_at(&mut table, at).unwrap();
            table
        });
        Flash { map, rows }
    }

    pub fn marker(&self, id: u32) -> [u8; 2] {
        [0, 1].map(|c: usize| self.rows[c][id as usize * ROW + 13])
    }

    pub(crate) fn frozen(&self, target: Slot) -> (Map, Vec<u8>) {
        let ids = Part::ALL.map(|p| p.id(target));
        let moves = |v: u32, l: u32| v == LAYOUT || ids.contains(&v) || (v == nand::CACHE && l < 2);
        let map = self
            .map
            .iter()
            .filter(|(_, (v, l, _))| !moves(*v, *l))
            .map(|(p, v)| (*p, *v))
            .collect();
        let rows = (0..128)
            .filter(|i| !ids.contains(i))
            .flat_map(|i| self.rows[0][i as usize * ROW..][..ROW].to_vec())
            .collect();
        (map, rows)
    }

    pub fn fingerprint(&self, target: Slot) -> u32 {
        let (map, rows) = self.frozen(target);
        nand::fingerprint(&map) ^ bootctl::crc::crc32(&rows).rotate_left(1)
    }
}

pub fn real(version: &str) -> Package {
    listed(Path::new("/inputs/approved"))
        .version(version)
        .unwrap()
        .package
}

pub fn small(seed: u32, system: u32, fit: u32, shape: Shape) -> Package {
    let spec = Spec {
        seed,
        system,
        fit,
        shape,
    };
    let package = spec.package();
    spec.write_files(Path::new(BUILDS), &package);
    package
}

pub fn cache_copies() -> [Option<Vec<u8>>; 2] {
    let file = nand::open_volume(false).unwrap();
    [0, 1].map(|l| {
        let mut data = vec![0; nand::PAGE];
        match file.read_exact_at(&mut data, l * VOLUME_LEB_BYTES as u64) {
            Ok(()) => Some(data),
            Err(e) if e.raw_os_error() == Some(libc::EBADMSG) => None,
            Err(e) => panic!("cache LEB {l}: {e}"),
        }
    })
}

fn parsed(raw: &[Option<Vec<u8>>; 2]) -> [Option<Record>; 2] {
    raw.each_ref()
        .map(|copy| record::parse(copy.as_ref()?).ok())
}

pub fn records() -> Vec<Record> {
    parsed(&cache_copies()).into_iter().flatten().collect()
}

fn chosen(copies: &[Option<Record>; 2]) -> (usize, Record) {
    let [a, b] = copies.map(|copy| copy.map(|r| r.seq));
    let index = bootctl::seq::select(a, b).expect("no valid record is left");
    (index, copies[index].unwrap())
}

pub fn check_ordering() {
    for (a, b, expected) in [
        (0xffff_fffe, 1, 1),
        (1, 0xffff_fffe, 0),
        (1, 0x8000_0001, 0),
        (0x8000_0001, 1, 0),
        (9, 9, 0),
        (0, 7, 1),
        (7, 0, 0),
    ] {
        let raw = [(a, Slot::A), (b, Slot::B)].map(|(seq, slot)| {
            (seq != 0).then(|| {
                crate::common::record(seq, slot, [[1; 8], [2; 8]])
                    .encode()
                    .unwrap()
            })
        });
        let (index, selected) = chosen(&parsed(&raw));
        assert_eq!(index, expected);
        let copies = raw.each_ref().map(|copy| copy.as_ref().map(|r| &r[..64]));
        let boot = c_boot(0, Key::None, copies, [true; 2]);
        assert_eq!(boot.copy, index as i32);
        assert_eq!(boot.seq, selected.seq);
        assert_eq!(boot.slot, selected.active.index());
    }
}

pub fn marker(slot: Slot, part: Part) -> bool {
    attribute(part.id(slot), "upd_marker").unwrap() == "1"
}

pub struct Rig {
    pub dir: PathBuf,
    pub target: Slot,
    pub active: Package,
    pub old: Package,
    frozen: (Map, Vec<u8>),
}

pub(crate) fn configure(dir: &Path, packages: &[Package]) {
    configure_approved(dir, packages, &signed(packages));
}

pub(crate) fn configure_approved(dir: &Path, packages: &[Package], list: &[u8]) {
    let mut behaviours = String::new();
    let mut seen = Vec::new();
    for p in packages {
        if seen.contains(p) {
            continue;
        }
        behaviours += &format!("{} good\n", hex(&p.identity.fit_sha256));
        seen.push(*p);
    }
    fs::write(dir.join("approved"), list).unwrap();
    fs::write(dir.join("behaviours"), behaviours).unwrap();
}

impl Rig {
    pub fn new(active: Package, old: Package, target: Slot) -> Rig {
        nand::detach();
        nand::ctl("revive");
        nand::format_good();
        nand::attach();
        Self::on_formatted(active, old, target)
    }

    pub fn on_formatted(active: Package, old: Package, target: Slot) -> Rig {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = PathBuf::from(format!("/device-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let first = if target == Slot::A { old } else { active };
        let second = if target == Slot::A { active } else { old };
        let keys = keys();
        announce(&first, false);
        let list = signed(&[first, second]);
        let device =
            Device::create(&dir, &trust(&keys, &list), "", Path::new(BUILDS), &first).unwrap();
        fs::write(dir.join("device.pub"), hex(&device.to_bytes())).unwrap();
        Ledger::create(&dir.join("ledger")).unwrap();
        configure(&dir, &[first, second]);
        let mut rig = Rig {
            dir,
            target,
            active,
            old,
            frozen: (Map::new(), Vec::new()),
        };
        let mut dev = rig.power_on();
        let seq = rig.put(&mut dev, Slot::B, &second).unwrap();
        if target == Slot::A {
            trial(&rig, &mut dev, Slot::B, seq, &second);
        }
        assert_eq!(running(&dev), target.other());
        drop(dev);
        rig.freeze();
        rig
    }

    pub fn opened(active: Package, old: Package, target: Slot, dir: &str) -> Rig {
        Rig {
            dir: PathBuf::from(dir),
            target,
            active,
            old,
            frozen: (Map::new(), Vec::new()),
        }
    }

    pub fn resumed([active, old, new]: [Package; 3], target: Slot, dir: &str) -> Rig {
        let mut rig = Rig::opened(active, old, target, dir);
        let dir = &rig.dir;
        fs::create_dir(dir).unwrap();
        let seed = [0x5a; 32];
        let device = bootctl::confirm::SigningKey::from_bytes(&seed).verifying_key();
        fs::write(dir.join("device.key"), hex(&seed)).unwrap();
        fs::write(dir.join("device.pub"), hex(&device.to_bytes())).unwrap();
        let key = controller_key().verifying_key();
        fs::write(dir.join("controller.pub"), hex(&key.to_bytes())).unwrap();
        fs::write(dir.join("approver.pub"), hex(&keys().1.to_bytes())).unwrap();
        crate::conditions::create(dir).unwrap();
        fs::write(dir.join("boots"), "0").unwrap();
        fs::create_dir(dir.join("volumes")).unwrap();
        configure(dir, &[active, old, new]);
        rig.frozen = Flash::scan().frozen(target);
        rig
    }

    pub fn freeze(&mut self) {
        nand::settle();
        nand::ctl("logreset");
        self.frozen = Flash::scan().frozen(self.target);
    }

    pub fn power_on(&self) -> Device {
        let dev = Device::power_on(&self.dir, bench()).unwrap();
        assert!(!dev.running().unwrap().boot().trial);
        dev
    }

    fn put(&self, dev: &mut Device, slot: Slot, new: &Package) -> Result<u32, String> {
        let mut probe = |_| {};
        let wire = Wire::files(Path::new(BUILDS), *new, &mut probe);
        self.carry(dev, slot, new, wire)
    }

    pub fn carry(
        &self,
        dev: &mut Device,
        slot: Slot,
        new: &Package,
        mut wire: Wire<'_>,
    ) -> Result<u32, String> {
        configure(&self.dir, &[self.active, self.old, *new]);
        announce(new, true);
        let from = dev.boot_id();
        dev.install(&from, slot, new, &mut wire)
            .map_err(|e| e.to_string())
    }

    pub fn install(&self, dev: &mut Device, new: &Package) -> Result<u32, String> {
        self.put(dev, self.target, new)
    }

    pub fn install_with(
        &self,
        dev: &mut Device,
        new: &Package,
        fault: Fault,
        probe: &mut dyn FnMut(Stage),
    ) -> Result<u32, String> {
        let builds = Path::new(BUILDS);
        let mut wire = match fault {
            Fault::Swapped => Wire::swapped(builds, *new, probe),
            _ => Wire::files(builds, *new, probe),
        };
        wire.fault = fault;
        self.carry(dev, self.target, new, wire)
    }

    fn held(&self, flash: &Flash, part: Part, new: &Package) -> Held {
        let id = part.id(self.target);
        let marked = marker(self.target, part);
        assert_eq!(flash.marker(id), [u8::from(marked); 2], "{part:?}");
        let file = open_volume(self.target, part, false).unwrap();
        if marked {
            let e = file.read_exact_at(&mut [0; 64], 0).unwrap_err();
            assert_eq!(e.raw_os_error(), Some(libc::EBADF));
            return Held::Torn;
        }
        if (0..part.lebs()).all(|l| !mapped(&file, l)) {
            return Held::Empty;
        }
        drop(file);
        let lengths = [self.old, *new].map(|p| part.bytes(&p));
        let found = measure(self.target, part, &lengths).unwrap();
        for (held, p) in [(Held::Old, &self.old), (Held::New, new)] {
            let sha = match part {
                Part::System => p.identity.system.sha256,
                Part::Fit => p.identity.fit_sha256,
            };
            if found.contains(&(part.bytes(p), sha)) {
                assert!(
                    tail_is_blank(self.target, part, part.bytes(p)).unwrap(),
                    "{part:?}: data of another image is left behind the {held:?} one"
                );
                return held;
            }
        }
        Held::Other
    }

    pub fn check(&self, new: &Package) -> Outcome {
        assert_eq!(nand::status("overwrites"), 0);
        for op in nand::log() {
            assert!(
                op.class == "read" || !self.frozen.0.contains_key(&op.peb),
                "{op:?} touched another volume"
            );
        }
        let flash = Flash::scan();
        assert!(flash.rows[0] == flash.rows[1], "the layout copies differ");
        assert!(
            flash.frozen(self.target) == self.frozen,
            "another volume moved"
        );
        let system = self.held(&flash, Part::System, new);
        let fit = self.held(&flash, Part::Fit, new);
        let raw = cache_copies();
        let valid = parsed(&raw);
        let (index, newest) = chosen(&valid);
        let mut marked = false;
        for r in valid.iter().flatten() {
            assert_eq!(r.active, self.target.other());
            assert!(r.is_bootable(r.active));
            if !r.is_bootable(self.target) {
                continue;
            }
            let whole = match (system, fit) {
                (Held::Old, Held::Old) => &self.old,
                (Held::New, Held::New) => new,
                other => panic!("{other:?} is marked bootable"),
            };
            let named = r.build_id[usize::from(self.target.index())];
            assert_eq!(named, whole.identity.system.build_id());
            marked = true;
        }
        let copies = [0, 1].map(|l: usize| raw[l].as_ref().map(|r| &r[..64]));
        let bootable = newest.is_bootable(self.target);
        let target = self.target.index();
        let request = uboot::reg_compose(0, uboot::state(self.target, Kind::TrialRequest), 0);
        let normal = c_boot(0, Key::None, copies, [true; 2]);
        assert_eq!(normal.copy, index as i32);
        assert_eq!(normal.seq, newest.seq);
        assert!(!normal.stopped && !normal.trial && normal.slot != target);
        let mut only_target = [false; 2];
        only_target[usize::from(target)] = true;
        let x = self.target.other();
        for state in [
            0,
            uboot::STATE_ORDERLY,
            uboot::state(x, Kind::Committed),
            uboot::state(x, Kind::Fallback),
            uboot::state(self.target, Kind::Trial),
        ] {
            for fails in 0..8 {
                for loads in [[true; 2], only_target] {
                    let reg = uboot::reg_compose(0, state, fails);
                    let boot = c_boot(reg, Key::None, copies, loads);
                    assert!(
                        boot.stopped || boot.slot != target || bootable,
                        "U-Boot starts an unmarked slot: {reg:x} {loads:?} {}",
                        boot.decision
                    );
                }
            }
        }
        let mut only_active = [true; 2];
        only_active[usize::from(target)] = false;
        for (reg, key) in [(request, Key::None), (0, Key::Short), (request, Key::Short)] {
            let trial = c_boot(reg, key, copies, [true; 2]);
            assert!(!trial.stopped);
            assert_eq!(trial.trial, bootable);
            assert_eq!(trial.slot == target, bootable);
            let back = c_boot(reg, key, copies, only_active);
            assert!(!back.trial && !back.stopped && back.slot != target);
            if !bootable {
                assert!(c_boot(reg, key, copies, only_target).stopped);
            }
        }
        Outcome {
            system,
            fit,
            marked: bootable && marked,
            copies_lost: raw.iter().filter(|c| c.is_none()).count(),
            diverged: raw[0].is_none() || raw[0] != raw[1],
        }
    }

    pub fn refuses_unmarked(&self, dev: &mut Device, new: &Package) {
        let from = dev.boot_id();
        for p in [&self.old, new] {
            assert!(dev.retained(&from, self.target, &p.identity).is_err());
            let seq = chosen(&parsed(&cache_copies())).1.seq;
            assert!(dev.try_slot(&from, self.target, seq, &p.identity).is_err());
        }
        assert_eq!(dev.boot_id(), from);
        assert_eq!(running(dev), self.target.other());
    }

    fn refuses_diverged(&self, new: &Package) -> Record {
        nand::settle();
        nand::ctl("logreset");
        let newest = chosen(&parsed(&cache_copies())).1;
        let boot = BootInfo {
            slot: self.target.other(),
            reason: BootReason::Normal,
            trial: false,
            fail_count: 0,
            record_seq: newest.seq,
        };
        let diverged = |e: TxnError| {
            matches!(
                e,
                TxnError::Refused(Refusal::RecordsDiverge | Refusal::Unreadable)
            )
        };
        let mut store = FileStore::open(&self.dir).unwrap();
        for p in [&self.old, new] {
            let error = txn::authorize_trial(&mut store, &boot, self.target, &p.identity);
            assert!(diverged(error.unwrap_err()));
        }
        let error = txn::begin_update(&mut store, &boot, self.target);
        assert!(diverged(error.unwrap_err()));
        drop(store);
        nand::settle();
        assert!(nand::log().iter().all(|op| op.class == "read"));
        assert_eq!(chosen(&parsed(&cache_copies())).1, newest);
        newest
    }

    fn repaired(&self, dev: &Device, before: &Flash, newest: Record) {
        nand::settle();
        assert_eq!(running(dev), self.target.other());
        assert_eq!(records(), [newest; 2]);
        let ids = Part::ALL.map(|p| p.id(self.target));
        let ours = |v: u32| v == LAYOUT || ids.contains(&v);
        let held = |flash: &Flash| {
            flash
                .map
                .iter()
                .filter(|(_, (v, _, _))| ours(*v))
                .map(|(p, v)| (*p, *v))
                .collect::<Vec<_>>()
        };
        let touched = nand::log()
            .iter()
            .any(|op| op.class != "read" && u32::try_from(op.volume).is_ok_and(ours));
        assert!(
            !touched,
            "the FIT, the system or the layout changed before both records agreed"
        );
        let after = Flash::scan();
        assert!(after.rows == before.rows, "the layout moved");
        assert_eq!(held(&after), held(before));
        assert!(
            after.frozen(self.target) == self.frozen,
            "another volume moved"
        );
    }

    pub fn recover(&mut self, outcome: &Outcome, new: Package) {
        let newest = outcome.diverged.then(|| self.refuses_diverged(&new));
        let before = Flash::scan();
        let mut dev = self.power_on();
        assert_eq!(running(&dev), self.target.other());
        if let Some(newest) = newest {
            self.repaired(&dev, &before, newest);
            drop(dev);
            dev = self.power_on();
            assert_eq!(records(), [newest; 2]);
        }
        if outcome.marked {
            let held = if outcome.fit == Held::Old {
                self.old
            } else {
                new
            };
            let from = dev.boot_id();
            dev.retained(&from, self.target, &held.identity).unwrap();
        } else {
            self.refuses_unmarked(&mut dev, &new);
        }
        self.install(&mut dev, &new).unwrap();
        drop(dev);
        let after = self.check(&new);
        assert_eq!(after.name(), "New/New/bootable");
        assert_eq!(after.copies_lost, 0);
        let copies = cache_copies();
        assert_eq!(copies[0], copies[1]);
        self.old = new;
        configure(&self.dir, &[self.active, self.old]);
        nand::settle();
        nand::ctl("logreset");
    }

    pub fn finish(&self) -> usize {
        let slot = self.target.other();
        for part in Part::ALL {
            let bytes = part.bytes(&self.active);
            let sha = match part {
                Part::System => self.active.identity.system.sha256,
                Part::Fit => self.active.identity.fit_sha256,
            };
            assert_eq!(measure(slot, part, &[bytes]).unwrap(), [(bytes, sha)]);
            assert!(tail_is_blank(slot, part, bytes).unwrap());
        }
        other_volumes()
    }
}

pub fn running(dev: &Device) -> Slot {
    dev.running().unwrap().boot().slot
}

pub fn trial(rig: &Rig, dev: &mut Device, slot: Slot, seq: u32, package: &Package) {
    trial_with(rig, dev, slot, seq, package, || {});
}

fn trial_with(
    rig: &Rig,
    dev: &mut Device,
    slot: Slot,
    seq: u32,
    package: &Package,
    before_commit: impl FnOnce(),
) {
    confirm_trial(
        rig,
        dev,
        slot,
        seq,
        package,
        |dev, order| dev.try_order(order).unwrap(),
        before_commit,
    );
}

pub fn rollback(rig: &Rig, dev: &mut Device, slot: Slot, seq: u32, package: &Package) {
    confirm_trial(
        rig,
        dev,
        slot,
        seq,
        package,
        |dev, order| {
            dev.try_retained(&order.from_boot, order.slot, order.seq, &order.build)
                .unwrap();
        },
        || {},
    );
}

pub(super) fn confirm_trial(
    rig: &Rig,
    dev: &mut Device,
    slot: Slot,
    seq: u32,
    package: &Package,
    start: impl FnOnce(&mut Device, &Order),
    before_commit: impl FnOnce(),
) {
    let device = unhex(&fs::read_to_string(rig.dir.join("device.pub")).unwrap()).unwrap();
    let ledger = rig.dir.join("ledger");
    let open = || Controller::new(controller_key(), Ledger::open(&ledger).unwrap());
    let ask = |control: &mut Controller, dev: &mut Device| {
        let nonce = control.query(&device, Instant::now()).unwrap();
        let signed = dev.statement(nonce).unwrap();
        control.receive(&device, &signed, Instant::now()).unwrap()
    };
    let from = dev.boot_id();
    let order = Order {
        device,
        from_boot: from,
        slot,
        seq,
        build: package.identity,
    };
    let mut control = open();
    let before = control.ledger().attempts().len();
    control.begin(&order).unwrap();
    assert_eq!(ask(&mut control, dev), Reply::NotYet);
    drop(control);
    start(dev, &order);
    let now = dev.running().unwrap();
    assert_ne!(now.boot_id(), &from);
    assert!(now.boot().trial && now.boot().slot == slot);
    assert_eq!(*now.build(), package.identity);
    let end = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < end {
        dev.tick().unwrap();
        thread::sleep(Duration::from_millis(5));
    }
    let mut control = open();
    let Reply::Confirm(answer) = ask(&mut control, dev) else {
        panic!("trial not confirmed")
    };
    before_commit();
    dev.confirm(&answer).unwrap();
    assert_eq!(
        control.ledger().attempts()[before].outcome,
        LedgerOutcome::Started
    );
    assert_eq!(ask(&mut control, dev), Reply::Committed);
    drop(control);
    let from = dev.boot_id();
    dev.reboot(&from).unwrap();
    let now = dev.running().unwrap();
    assert_ne!(now.boot_id(), &from);
    assert_eq!(now.boot().reason, BootReason::Normal);
    assert_eq!(now.boot().record_seq, bootctl::seq::next(seq));
    assert_eq!(now.boot().slot, slot);
    assert_eq!(*now.build(), package.identity);
    let mut control = open();
    let attempts = control.ledger().attempts();
    assert_eq!(attempts.len(), before + 1);
    assert_eq!(attempts[before].order, order);
    assert_eq!(attempts[before].outcome, LedgerOutcome::Committed);
    assert_eq!(ask(&mut control, dev), Reply::Committed);
    println!("LAB controller trial slot={slot} seq={seq} before={before} reboot=committed");
}

pub fn outage() {
    nand::settle();
    nand::reattach();
    nand::settle();
}

fn other_volumes() -> usize {
    let mut pages = 0;
    for (id, (name, lebs)) in nand::VOLUMES.iter().enumerate() {
        let id = id as u32;
        if (7..=10).contains(&id) {
            continue;
        }
        let cache = id == nand::CACHE;
        let volume = fs::File::open(format!("/dev/ubi0_{id}")).unwrap();
        for leb in if cache { 2 } else { 0 }..*lebs {
            let blank = cache && (leb == 5 || leb == 19);
            for page in 0..63u32 {
                let filled = !blank && (cache || page == 0 || page == 62);
                let mut data = vec![0; nand::PAGE];
                let at =
                    u64::from(leb) * VOLUME_LEB_BYTES as u64 + u64::from(page) * nand::PAGE as u64;
                volume.read_exact_at(&mut data, at).unwrap();
                let good = if filled {
                    data == nand::pattern(id, leb, page + 1)
                } else {
                    data.iter().all(|b| *b == 0xff)
                };
                assert!(good, "{name} LEB {leb} page {page} changed");
                pages += 1;
            }
        }
    }
    pages
}
