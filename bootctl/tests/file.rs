mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::file::{FileError, FileStore, MIN_IO_BYTES, VOLUME_LEB_BYTES, VOLUME_LEBS, leb_path};
use bootctl::mem::Fault;
use bootctl::record::{self, LEB_SIZE, Record};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::store::{IoError, RecordStore};
use bootctl::txn::{self, Phase, RepairReport, TxnError};
use bootctl::uboot::Key;
use common::oracle::{CBoot, c_boot};
use common::updater::{Interrupted, Outcome, assert_final, drive, idx, plan};
use common::{Content, Device, SimStore, boot_id, build, evidence, info, proof, record};

struct Volume {
    dir: PathBuf,
    store: Option<FileStore>,
    others: Vec<(u64, Vec<u8>)>,
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("file-{name}"));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn other_lebs(dir: &Path) -> Vec<(u64, Vec<u8>)> {
    (2..VOLUME_LEBS)
        .map(|l| {
            let path = leb_path(dir, l);
            (fs::metadata(&path).unwrap().ino(), fs::read(&path).unwrap())
        })
        .collect()
}

impl Volume {
    fn create(name: &str) -> Volume {
        let dir = scratch(name);
        drop(FileStore::create(&dir).unwrap());
        for lnum in 2..VOLUME_LEBS {
            let data: Vec<u8> = (0..VOLUME_LEB_BYTES)
                .map(|i| (i * 31 + i / 4096 + lnum * 7) as u8)
                .collect();
            fs::write(leb_path(&dir, lnum), data).unwrap();
        }
        Volume {
            others: other_lebs(&dir),
            store: Some(FileStore::open(&dir).unwrap()),
            dir,
        }
    }

    fn store(&mut self) -> &mut FileStore {
        self.store.as_mut().unwrap()
    }

    fn reopen(&mut self) {
        self.store = None;
        self.store = Some(FileStore::open(&self.dir).unwrap());
    }

    fn set(&mut self, copies: [&[u8]; 2]) {
        for (lnum, data) in copies.into_iter().enumerate() {
            let mut leb = vec![0xff; VOLUME_LEB_BYTES];
            leb[..data.len()].copy_from_slice(data);
            fs::write(leb_path(&self.dir, lnum), leb).unwrap();
        }
        self.reopen();
    }

    fn assert_others_untouched(&self) {
        assert!(other_lebs(&self.dir) == self.others, "LEB 2-19 changed");
    }
}

impl RecordStore for Volume {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        self.store().read(lnum)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        self.store().change(lnum, data)
    }
}

impl SimStore for Volume {
    fn raw(&self, lnum: usize) -> Vec<u8> {
        let leb = fs::read(leb_path(&self.dir, lnum)).unwrap();
        assert_eq!(leb.len(), VOLUME_LEB_BYTES);
        leb[..LEB_SIZE].to_vec()
    }

    fn powered(&self) -> bool {
        self.store.as_ref().unwrap().powered()
    }

    fn ops(&self) -> u64 {
        self.store.as_ref().unwrap().ops()
    }

    fn cut_power(&mut self) {
        self.store().cut_power();
    }

    fn restart(&mut self) {
        self.reopen();
    }

    fn needs_restart(&self) -> bool {
        self.store.as_ref().unwrap().read_only()
    }
}

fn healthy(n: u8) -> Content {
    Content::Image {
        build: build(n),
        healthy: true,
    }
}

fn start(mut vol: Volume, seq: u32, active: Slot) -> Device<Volume> {
    let enc = record(seq, active, [build(1), build(2)]).encode().unwrap();
    vol.set([&enc, &enc]);
    let mut dev = Device::with_store(vol, [healthy(1), healthy(2)]);
    dev.boot(Key::None);
    dev
}

#[test]
fn volume_has_the_geometry_of_cache_and_changes_one_leb() {
    let mut vol = Volume::create("geometry");
    assert_eq!(VOLUME_LEBS * VOLUME_LEB_BYTES, 5_160_960);
    assert_eq!(VOLUME_LEB_BYTES, 262_144 - MIN_IO_BYTES);
    assert_eq!(LEB_SIZE, MIN_IO_BYTES);
    fs::write(leb_path(&vol.dir, 0), vec![0x5a; VOLUME_LEB_BYTES]).unwrap();
    let before = fs::read(leb_path(&vol.dir, 1)).unwrap();
    let enc = record(1, Slot::A, [build(1), build(2)]).encode().unwrap();
    vol.change(0, &enc).unwrap();
    let leb = fs::read(leb_path(&vol.dir, 0)).unwrap();
    assert_eq!(leb.len(), VOLUME_LEB_BYTES);
    assert_eq!(leb[..LEB_SIZE], enc[..]);
    assert!(leb[LEB_SIZE..].iter().all(|b| *b == 0xff));
    assert_eq!(fs::read(leb_path(&vol.dir, 1)).unwrap(), before);
    for lnum in [2, 3, 19, 20, usize::MAX] {
        assert_eq!(vol.change(lnum, &enc), Err(IoError::Write));
        assert_eq!(vol.read(lnum), Err(IoError::Read));
    }
    for len in [0, 64, LEB_SIZE - 1, LEB_SIZE + 1, VOLUME_LEB_BYTES] {
        assert_eq!(vol.change(0, &vec![0; len]), Err(IoError::Write));
    }
    assert_eq!(vol.read(0).unwrap(), enc);
    vol.reopen();
    assert_eq!(vol.read(0).unwrap(), enc);
    vol.assert_others_untouched();
}

#[test]
fn only_regular_files_outside_device_trees_open() {
    let vol = Volume::create("refusals");
    let dir = vol.dir.clone();
    assert!(matches!(FileStore::open(&dir), Err(FileError::Busy)));
    drop(vol);
    drop(FileStore::open(&dir).unwrap());
    assert!(matches!(FileStore::create(&dir), Err(FileError::Io(_))));

    for tree in ["/dev", "/sys", "/proc"] {
        assert!(matches!(
            FileStore::open(Path::new(tree)),
            Err(FileError::DeviceTree(_))
        ));
    }
    assert!(matches!(
        FileStore::create(Path::new("/dev/opendot-bootctl-test")),
        Err(FileError::DeviceTree(_))
    ));
    assert!(matches!(
        FileStore::open(Path::new("/dev/null")),
        Err(FileError::NotADirectory(_))
    ));
    let link = scratch("refusals-link");
    let _ = fs::remove_file(&link);
    symlink(&dir, &link).unwrap();
    assert!(matches!(
        FileStore::open(&link),
        Err(FileError::NotADirectory(_))
    ));
    fs::remove_file(&link).unwrap();

    let leb = leb_path(&dir, 1);
    let keep = fs::read(&leb).unwrap();
    fs::remove_file(&leb).unwrap();
    symlink("/dev/null", &leb).unwrap();
    assert!(matches!(
        FileStore::open(&dir),
        Err(FileError::NotARegularFile(_))
    ));
    fs::remove_file(&leb).unwrap();
    let here = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let socket = UnixListener::bind("leb-01").unwrap();
    std::env::set_current_dir(here).unwrap();
    assert!(matches!(
        FileStore::open(&dir),
        Err(FileError::NotARegularFile(_))
    ));
    drop(socket);
    fs::remove_file(&leb).unwrap();
    fs::write(&leb, &keep[1..]).unwrap();
    assert!(matches!(
        FileStore::open(&dir),
        Err(FileError::WrongSize { .. })
    ));
}

#[test]
fn a_failed_change_switches_the_volume_to_read_only_until_reopened() {
    for (fault, landed) in [(Fault::WriteFails, false), (Fault::WriteFailsLanded, true)] {
        let mut dev = start(Volume::create("read-only"), 4, Slot::A);
        let boot = dev.boot.unwrap();
        let old = dev.store.raw(1);
        let at = dev.store.ops() + 2;
        dev.store.store().inject(at, fault);
        assert_eq!(
            txn::begin_update(&mut dev.store, &boot, Slot::B),
            Err(TxnError::Io {
                step: 0,
                lnum: 1,
                phase: Phase::Change,
                error: IoError::Write
            })
        );
        assert_eq!(dev.store.raw(1) != old, landed);
        assert_eq!(dev.store.raw(0), old);
        assert_eq!(dev.store.change(0, &old), Err(IoError::ReadOnly));
        assert_eq!(dev.store.raw(0), old);
        assert!(dev.store.read(0).is_ok());
        dev.store.restart();
        dev.boot(Key::None);
        let boot = dev.boot.unwrap();
        let report = txn::repair(&mut dev.store, &boot).unwrap();
        assert_eq!(matches!(report, RepairReport::Repaired { .. }), landed);
        txn::begin_update(&mut dev.store, &boot, Slot::B).unwrap();
        assert_eq!(dev.store.raw(0), dev.store.raw(1));
    }
}

fn update_faults() -> Vec<Fault> {
    vec![
        Fault::PowerCutBefore,
        Fault::PowerCutTorn(0),
        Fault::PowerCutTorn(13),
        Fault::PowerCutTorn(LEB_SIZE),
        Fault::PowerCutTorn(VOLUME_LEB_BYTES),
        Fault::PowerCutAfter,
        Fault::WriteFails,
        Fault::WriteFailsLanded,
        Fault::WriteLandsCorrupt { offset: 12, xor: 1 },
        Fault::ReadFails,
        Fault::ReadCorrupt { offset: 61, xor: 8 },
    ]
}

#[test]
fn every_fault_of_an_update_recovers_from_the_files_alone() {
    let mut vol = Some(Volume::create("update"));
    let (mut runs, mut fired, mut interrupted) = (0, 0, 0);
    for (seq, active) in [
        (1, Slot::A),
        (1, Slot::B),
        (0xffff_fffd, Slot::A),
        (0xffff_fffd, Slot::B),
    ] {
        let mut dev = start(vol.take().unwrap(), seq, active);
        let first = dev.store.ops();
        assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
        let ops = dev.store.ops() - first;
        assert_final(&mut dev, build(9));
        vol = Some(dev.store);
        for at in 0..ops {
            for fault in update_faults() {
                for crash in [false, true] {
                    if crash && !fault.is_power_cut() {
                        continue;
                    }
                    let mut dev = start(vol.take().unwrap(), seq, active);
                    let op = dev.store.ops() + at;
                    dev.store.store().inject(op, fault);
                    runs += 1;
                    let result = drive(&mut dev, &mut plan(true));
                    fired += dev.store.store().fired();
                    match result {
                        Ok(outcome) => assert_eq!(outcome, Outcome::Updated),
                        Err(Interrupted) => {
                            interrupted += 1;
                            if crash {
                                dev.crash();
                            } else {
                                dev.power_cut();
                            }
                            dev.boot(Key::None);
                            let mut retry = plan(true);
                            retry.retry_failed_trial = true;
                            assert_eq!(drive(&mut dev, &mut retry).unwrap(), Outcome::Updated);
                        }
                    }
                    assert_final(&mut dev, build(9));
                    vol = Some(dev.store);
                }
            }
        }
        vol.as_ref().unwrap().assert_others_untouched();
    }
    eprintln!("file update runs {runs}, faults seen {fired}, interrupted {interrupted}");
    assert!(interrupted > 0);
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Disable,
    Install,
    Commit,
    Adopt,
    Disarm,
}

struct Case {
    boot: BootInfo,
    before: Record,
    after: Record,
}

fn case(step: Step, seq: u32, x: Slot) -> Case {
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

fn apply(step: Step, vol: &mut Volume, c: &Case) -> Result<(), TxnError> {
    let id = boot_id(3);
    let running = c.before.build_id[idx(c.boot.slot)];
    let p = proof(&c.boot, &id, running);
    let target = c.boot.slot.other();
    match step {
        Step::Disable | Step::Disarm => txn::begin_update(vol, &c.boot, target).map(drop),
        Step::Install => {
            let lease = txn::begin_update(vol, &c.boot, target)?;
            txn::mark_installed(vol, &c.boot, lease, &evidence(build(9))).map(drop)
        }
        Step::Commit => common::commit_trial(vol, &c.boot, &id, &p, running, 0).map(drop),
        Step::Adopt => {
            let approval = txn::OperatorApproval { boot_id: id };
            common::adopt_running(vol, &c.boot, &id, &approval, &p, running, 0).map(drop)
        }
    }
}

fn boot_files(vol: &Volume, reg: u32) -> CBoot {
    let raw = [0, 1].map(|l| vol.raw(l));
    c_boot(
        reg,
        Key::None,
        [Some(&raw[0][..64]), Some(&raw[1][..64])],
        [true; 2],
    )
}

#[test]
fn a_cut_after_each_step_leaves_the_state_the_c_code_is_expected_to_boot() {
    let mut vol = Volume::create("steps");
    let mut checked = 0;
    for step in [
        Step::Disable,
        Step::Install,
        Step::Commit,
        Step::Adopt,
        Step::Disarm,
    ] {
        for seq in [1, 0x7fff_ffff, 0x8000_0000, 0xffff_fffd, 0xffff_fffe] {
            for x in Slot::ALL {
                let c = case(step, seq, x);
                let old = c.before.encode().unwrap();
                let new = c.after.encode().unwrap();
                vol.set([&old, &old]);
                apply(step, &mut vol, &c).unwrap();
                let ops = vol.ops();
                assert_eq!([vol.raw(0), vol.raw(1)], [new.clone(), new.clone()]);
                let writes = ops - 6;
                for op in 0..ops {
                    for fault in [
                        Fault::PowerCutBefore,
                        Fault::PowerCutTorn(LEB_SIZE),
                        Fault::PowerCutAfter,
                    ] {
                        vol.set([&old, &old]);
                        vol.store().inject(op, fault);
                        let e = apply(step, &mut vol, &c).unwrap_err();
                        assert!(
                            matches!(
                                e,
                                TxnError::Io {
                                    error: IoError::PowerLost,
                                    ..
                                }
                            ),
                            "{step:?} {op} {fault:?}: {e:?}"
                        );
                        vol.reopen();
                        let landed = fault == Fault::PowerCutAfter;
                        let done1 = op > writes || op == writes && landed;
                        let done0 = op > writes + 2 || op == writes + 2 && landed;
                        assert_eq!(vol.raw(1) == new, done1, "{step:?} {op} {fault:?}");
                        assert_eq!(vol.raw(0) == new, done0, "{step:?} {op} {fault:?}");
                        let expect = if done1 { &c.after } else { &c.before };
                        for reg in [0, 0xc000, 0xe000] {
                            let b = boot_files(&vol, reg);
                            assert!(!b.trial && !b.stopped);
                            assert_eq!(b.slot, expect.active.index());
                            assert_eq!(b.seq, expect.seq);
                        }
                        if matches!(step, Step::Commit) {
                            let state = if x == Slot::A { 0xb300 } else { 0xa300 };
                            let b = boot_files(&vol, state);
                            assert_eq!(b.slot, expect.active.index());
                            assert!(!b.trial);
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    vol.assert_others_untouched();
    eprintln!("step cuts checked against the C code: {checked}");
}

#[test]
fn repair_agrees_with_the_c_choice_for_contradictory_and_invalid_copies() {
    let mut vol = Some(Volume::create("pairs"));
    let mut copies: Vec<Vec<u8>> = vec![vec![0xff; LEB_SIZE], vec![0; LEB_SIZE]];
    for seq in [1, 2, 0x7fff_ffff, 0x8000_0000, 0x8000_0001, 0xffff_fffe] {
        for active in Slot::ALL {
            copies.push(
                record(seq, active, [build(1), build(2)])
                    .encode()
                    .unwrap()
                    .to_vec(),
            );
        }
    }
    let mut bad_crc = copies[2].clone();
    bad_crc[60] ^= 1;
    copies.push(bad_crc);
    let mut repaired = 0;
    for c0 in &copies {
        for c1 in &copies {
            let mut v = vol.take().unwrap();
            v.set([c0, c1]);
            let b = boot_files(&v, 0);
            if b.copy < 0 {
                assert!(record::parse(c0).is_err() && record::parse(c1).is_err());
                assert_eq!(b.slot, 0);
                let none = info(Slot::A, BootReason::NoRecord, 0);
                assert!(matches!(
                    txn::repair(&mut v, &none),
                    Err(TxnError::Refused(txn::Refusal::NoValidRecord))
                ));
                vol = Some(v);
                continue;
            }
            let mut dev = Device::with_store(v, [healthy(1), healthy(2)]);
            dev.boot(Key::None);
            let boot = dev.boot.unwrap();
            assert_eq!((boot.slot.index(), boot.record_seq), (b.slot, b.seq));
            let report = txn::repair(&mut dev.store, &boot).unwrap();
            repaired += u32::from(matches!(report, RepairReport::Repaired { .. }));
            let want = [c0, c1][b.copy as usize];
            assert_eq!(&dev.store.raw(0), want);
            assert_eq!(&dev.store.raw(1), want);
            dev.power_cut();
            let again = dev.c_boot(Key::None);
            assert_eq!((again.slot, again.seq), (b.slot, b.seq));
            vol = Some(dev.store);
        }
    }
    assert!(repaired > 0);
    vol.unwrap().assert_others_untouched();
}

#[test]
fn an_unhealthy_trial_rolls_back_in_both_directions() {
    let mut vol = Some(Volume::create("rollback"));
    for x in Slot::ALL {
        for seq in [5, 0xffff_fffd, 0xffff_fffe] {
            let mut dev = start(vol.take().unwrap(), seq, x);
            assert_eq!(
                drive(&mut dev, &mut plan(false)).unwrap(),
                Outcome::TrialFailed
            );
            assert_eq!(dev.boot.unwrap().reason, BootReason::TrialFailed);
            assert_eq!(dev.running(), x);
            let raw = dev.store.raw(0);
            assert_eq!(raw, dev.store.raw(1));
            let rec = record::parse(&raw).unwrap();
            assert_eq!(rec.active, x);
            assert!(!rec.is_bootable(x.other()));
            vol = Some(dev.store);
        }
    }
}
