#[path = "clock.rs"]
mod clock;
pub use clock::weekly_store::{weekly_reset, weekly_write};
use std::collections::BTreeMap;
use std::fs;
use std::io::Seek;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::identity::hex;
use bootctl::slot::Slot;
use otactl::approved::{MAX_FIT_BYTES, MAX_SYSTEM_BYTES, Package};
use otactl::measure::digest;

use crate::lab::{
    BUILDS, Flash, Held, LAYOUT, Outcome, Rig, cache_copies, marker, outage, real, records,
    running, small, trial,
};
use crate::nand;
use crate::spec::{Shape, Spec};
use crate::trust::{bench, keys, signed};
use crate::volumes::{Part, announce, measure, open_volume, start_update};
use crate::wire::{Fault, Stage, Wire};
use bootctl_ubi::maintenance::{Plan, TimeSample, poll};
use bootctl_ubi::scrub::{WEEK, read_pair};
use bootctl_ubi::{UbiError, UbiStore};

type Group = (&'static str, fn() -> String);

pub const GROUPS: [Group; 19] = [
    ("refusal", crate::ha_update::refusal),
    ("haupdate", crate::ha_update::run),
    ("watch", watch),
    ("compare", compare),
    ("bounds", bounds),
    ("errors", errors),
    ("active", active_pair),
    ("install", crate::install::run),
    ("hassh", crate::ssh_install::core),
    ("hasshrounds", crate::ssh_install::rounds),
    ("sshinstall", crate::ssh_install::run),
    ("lease", lease),
    ("kill", kill),
    ("cuts", cuts),
    ("real", both_ways),
    ("points", points),
    ("rounds", rounds),
    ("scrub", scrub),
    ("clock", clock::run),
];

pub const ONLY_BY_NAME: [&str; 9] = [
    "hassh",
    "hasshrounds",
    "sshinstall",
    "install",
    "refusal",
    "haupdate",
    "rounds",
    "scrub",
    "clock",
];
const INSTALLS: u32 = 50;
const FLIPS: u32 = 20;

pub const TORN: [&str; 4] = ["none", "part", "parity", "full"];
pub const PAGE: u32 = 4096;
pub const LEB: u32 = VOLUME_LEB_BYTES as u32;

pub fn smalls() -> [Package; 3] {
    [
        small(1, 2 * PAGE, 700, Shape::Dense),
        small(2, 2 * LEB + 3 * PAGE, LEB + 5, Shape::Sparse),
        small(3, LEB + PAGE, 5000, Shape::Sparse),
    ]
}

pub fn tally(counts: &mut BTreeMap<String, u32>, outcome: &Outcome) {
    *counts.entry(outcome.name()).or_default() += 1;
    if outcome.diverged {
        *counts.entry("repaired".into()).or_default() += 1;
    }
    if outcome.copies_lost > 0 {
        *counts.entry("one_copy_unreadable".into()).or_default() += 1;
    }
}

fn unmarked_target(target: Slot) {
    let all = records();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], all[1]);
    assert!(!all[0].is_bootable(target));
    assert!(all[0].is_bootable(target.other()));
}

fn watched(rig: &mut Rig, new: Package) {
    let target = rig.target;
    let ids = Part::ALL.map(|p| i64::from(p.id(target)));
    let layout = i64::from(LAYOUT);
    let mut dev = rig.power_on();
    nand::settle();
    nand::ctl("logreset");
    let mut seen = [false; 4];
    let mut probe = |stage: Stage| match stage {
        Stage::Ready => {
            unmarked_target(target);
            assert!(Part::ALL.iter().all(|p| !marker(target, *p)));
            let touched = nand::log()
                .iter()
                .any(|op| op.class != "read" && (ids.contains(&op.volume) || op.volume == layout));
            assert!(!touched, "the target changed before both copies");
            seen[0] = true;
        }
        Stage::At(name, _) => {
            let (part, other) = match name {
                "system" => (Part::System, Part::Fit),
                _ => (Part::Fit, Part::System),
            };
            assert!(marker(target, part) && !marker(target, other));
            for write in [false, true] {
                let e = open_volume(target, part, write).unwrap_err();
                assert_eq!(e.raw_os_error(), Some(libc::EBUSY));
            }
            unmarked_target(target);
            seen[if part == Part::System { 1 } else { 2 }] = true;
        }
        Stage::Written => {
            assert!(Part::ALL.iter().all(|p| !marker(target, *p)));
            unmarked_target(target);
            seen[3] = true;
        }
    };
    rig.install_with(&mut dev, &new, Fault::None, &mut probe)
        .unwrap();
    assert_eq!(seen, [true; 4]);
    nand::settle();
    let log = nand::log();
    let cache = i64::from(nand::CACHE);
    let headers: Vec<(usize, i64)> = log
        .iter()
        .enumerate()
        .filter(|(_, op)| op.class == "vid")
        .map(|(i, op)| (i, op.volume))
        .collect();
    let of = |wanted: &dyn Fn(i64) -> bool| {
        headers
            .iter()
            .filter(|(_, v)| wanted(*v))
            .map(|(i, _)| *i)
            .collect::<Vec<_>>()
    };
    let copies = of(&|v| v == cache);
    let table = of(&|v| v == layout);
    let data = of(&|v| ids.contains(&v));
    assert_eq!((copies.len(), table.len()), (4, 12));
    let first = data.iter().chain(&table).min().unwrap();
    let last = data.iter().chain(&table).max().unwrap();
    assert!(copies[1] < *first && *last < copies[2]);
    let lebs: u32 = Part::ALL.map(|p| p.bytes(&new).div_ceil(LEB)).iter().sum();
    assert_eq!(data.len(), lebs as usize);
    drop(dev);
    let done = rig.check(&new);
    assert_eq!(done.name(), "New/New/bootable");
    rig.old = new;
}

fn watch() -> String {
    let [active, x, y] = smalls();
    let mut runs = 0;
    for target in Slot::ALL {
        let mut rig = Rig::new(active, x, target);
        for new in [y, x] {
            watched(&mut rig, new);
            runs += 1;
        }
        rig.finish();
    }
    format!("installs={runs} cache_changes=4 marker_changes=12 each")
}

type Answer = (Result<u32, String>, Vec<bootctl::record::Record>, bool);

fn faults(p: &Package) -> Vec<Fault> {
    let total = u64::from(p.identity.system.bytes) + u64::from(p.fit_bytes);
    let system = u64::from(p.identity.system.bytes);
    vec![
        Fault::NotReady,
        Fault::Interrupted("system", 0),
        Fault::Interrupted("system", 70_000),
        Fault::Interrupted("fit", 0),
        Fault::Interrupted("fit", 100),
        Fault::Damaged("system", 5),
        Fault::Damaged("system", system - 1),
        Fault::Damaged("fit", 0),
        Fault::SourceFlip(9),
        Fault::SourceFlip(total - 1),
        Fault::Short(1),
        Fault::Short(u64::from(p.fit_bytes) + 1),
        Fault::Long,
        Fault::Swapped,
        Fault::None,
    ]
}

fn on_files(active: &Package, old: &Package, new: &Package, fault: Fault, n: usize) -> Answer {
    let dir = format!("/model-{n}");
    let dir = Path::new(&dir);
    let mut behaviours = String::new();
    for p in [active, old, new] {
        behaviours += &format!("{} good\n", hex(&p.identity.fit_sha256));
    }
    let keys = keys();
    let list = signed(&[*active, *old, *new]);
    let trust = otasim::device::Trust {
        controller: &keys.0,
        approver: &keys.1,
        approved: &list,
    };
    let builds = Path::new(BUILDS);
    otasim::device::Device::create(dir, &trust, &behaviours, builds, active).unwrap();
    let mut dev = otasim::device::Device::power_on(dir, model_bench()).unwrap();
    let from = dev.boot_id();
    let mut quiet = |_| {};
    let mut wire = Wire::files(builds, *old, &mut quiet);
    dev.install(&from, Slot::B, old, &mut wire).unwrap();
    drop(wire);
    let mut wire = match fault {
        Fault::Swapped => Wire::swapped(builds, *new, &mut quiet),
        _ => Wire::files(builds, *new, &mut quiet),
    };
    wire.fault = fault;
    let result = dev
        .install(&from, Slot::B, new, &mut wire)
        .map_err(|e| e.to_string());
    drop(wire);
    drop(dev);
    let mut store = <real_store::FileStore>::open(&dir.join("cache")).unwrap();
    let all = [0, 1]
        .iter()
        .filter_map(|l| real_store::read(&mut store, *l))
        .collect();
    drop(store);
    let mut dev = otasim::device::Device::power_on(dir, model_bench()).unwrap();
    assert_eq!(dev.running().unwrap().boot().slot, Slot::A);
    let from = dev.boot_id();
    let kept = dev.retained(&from, Slot::B, &new.identity).is_ok();
    drop(dev);
    fs::remove_dir_all(dir).unwrap();
    (result, all, kept)
}

mod real_store {
    pub use otasim::FileStore;
    use otasim::RecordStore;

    pub fn read(store: &mut FileStore, lnum: usize) -> Option<bootctl::record::Record> {
        bootctl::record::parse(&store.read(lnum).unwrap()).ok()
    }
}

fn compare() -> String {
    let [active, x, y] = smalls();
    let mut runs = 0;
    for new in [y, small(4, 3 * LEB, 2 * LEB, Shape::Dense)] {
        for fault in faults(&new) {
            let files = on_files(&active, &x, &new, fault, runs);
            let mut rig = Rig::new(active, x, Slot::B);
            let mut dev = rig.power_on();
            let result = rig.install_with(&mut dev, &new, fault, &mut |_| {});
            drop(dev);
            outage();
            let outcome = rig.check(&new);
            let all = records();
            let mut dev = rig.power_on();
            let from = dev.boot_id();
            let kept = dev.retained(&from, Slot::B, &new.identity).is_ok();
            drop(dev);
            let flash: Answer = (result.clone(), all, kept);
            assert_eq!(files, flash, "{fault:?}");
            assert_eq!(result.is_ok(), fault == Fault::None);
            if new == y {
                println!(
                    "LAB {fault:?}: {} leaves {}",
                    result.as_ref().err().map_or("installed", |e| e),
                    outcome.name()
                );
            }
            rig.recover(&outcome, new);
            rig.finish();
            runs += 1;
        }
    }
    let rig = Rig::new(active, x, Slot::B);
    let before = records();
    let mut dev = rig.power_on();
    let from = dev.boot_id();
    let mut probe = |_| panic!("a refused install asked for data");
    announce(&y, true);
    let mut wire = Wire::files(Path::new(BUILDS), y, &mut probe);
    let error = dev.install(&from, Slot::B, &y, &mut wire).unwrap_err();
    assert_eq!(error.to_string(), "not-approved");
    drop(wire);
    let mut wire = Wire::files(Path::new(BUILDS), x, &mut probe);
    let error = dev.install(&[9; 16], Slot::B, &x, &mut wire).unwrap_err();
    assert_eq!(error.to_string(), "another-boot");
    let error = dev.install(&from, Slot::A, &x, &mut wire).unwrap_err();
    println!("LAB install into the running slot: {error}");
    drop(wire);
    drop(dev);
    assert_eq!(records(), before);
    assert_eq!(rig.check(&y).name(), "Old/Old/bootable");
    format!("same_result_as_files={runs} refused_before_any_change=3")
}

fn generated(rig: &mut Rig, spec: Spec) {
    let new = spec.package();
    let mut dev = rig.power_on();
    let mut quiet = |_| {};
    let wire = Wire::generated(spec, &new, &mut quiet);
    rig.carry(&mut dev, rig.target, &new, wire).unwrap();
    drop(dev);
    outage();
    assert_eq!(rig.check(&new).name(), "New/New/bootable", "{spec:?}");
    rig.old = new;
}

fn bounds() -> String {
    let [active, x, _] = smalls();
    let mut rig = Rig::new(active, x, Slot::B);
    let systems = [
        PAGE,
        LEB - PAGE,
        LEB,
        LEB + PAGE,
        2 * LEB - PAGE,
        2 * LEB,
        2 * LEB + PAGE,
    ];
    let fits = [1, 4095, 4096, 4097, LEB - 1, LEB, LEB + 1];
    let mut seed = 10;
    let mut runs = 0;
    for shape in [Shape::Dense, Shape::Sparse, Shape::BlankEnd] {
        for i in 0..systems.len() {
            for (system, fit) in [
                (2 * LEB + 5 * PAGE, 2 * LEB + 9),
                (systems[i], fits[systems.len() - 1 - i]),
            ] {
                seed += 1;
                generated(
                    &mut rig,
                    Spec {
                        seed,
                        system,
                        fit,
                        shape,
                    },
                );
                runs += 1;
            }
        }
    }
    rig.finish();
    let mut file = open_volume(Slot::B, Part::System, false).unwrap();
    let naive = digest(&mut file, rig.old.identity.system.bytes.into()).unwrap_err();
    drop(file);
    println!("LAB the files' way of measuring, with the manifest's length as the limit: {naive}");
    let mut file = open_volume(Slot::B, Part::Fit, false).unwrap();
    let (length, sha) = digest(&mut file, u64::MAX).unwrap();
    assert_eq!(length, 53 * u64::from(LEB));
    assert_ne!(sha, rig.old.identity.fit_sha256);
    println!(
        "LAB read to its end the boot volume has {length} bytes, the manifest {}",
        rig.old.fit_bytes
    );
    drop(file);
    let start = Instant::now();
    let largest = Spec {
        seed: 99,
        system: MAX_SYSTEM_BYTES,
        fit: MAX_FIT_BYTES,
        shape: Shape::Sparse,
    };
    assert_eq!(MAX_SYSTEM_BYTES, 508 * LEB);
    generated(&mut rig, largest);
    let seconds = start.elapsed().as_secs();
    println!("LAB largest pair {MAX_SYSTEM_BYTES} + {MAX_FIT_BYTES} B: {seconds} s");
    generated(
        &mut rig,
        Spec {
            seed: 100,
            system: PAGE,
            fit: 1,
            shape: Shape::Dense,
        },
    );
    let pages = rig.finish();
    format!("pairs={} other_pages={pages}", runs + 2)
}

pub(crate) fn flash_peb(volume: u32, lnum: u32) -> usize {
    let raw = nand::raw_mtd();
    (0..nand::PEBS)
        .filter_map(|p| nand::vid(&raw, p).map(|v| (p, v)))
        .filter(|(_, v)| (v.volume, v.lnum) == (volume, lnum))
        .max_by_key(|(_, v)| v.sqnum)
        .unwrap()
        .0
}

pub(crate) fn ubi_ro() -> bool {
    fs::read_to_string("/sys/class/ubi/ubi0/ro_mode").unwrap() == "1\n"
}

fn retained_trials(rig: &Rig, new: Package) -> usize {
    let target = rig.target;
    let before = cache_copies();
    let seq = records()[0].seq;
    let mut trials = 0;
    for part in Part::ALL {
        let mut dev = rig.power_on();
        let boot = dev.boot_id();
        let damaged = flash_peb(part.id(target), 0) + 13;
        nand::settle();
        nand::ctl("logreset");
        nand::ctl(&format!("mark {damaged} 1 127"));
        let error = dev
            .try_retained(&boot, target, seq, &new.identity)
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .and_then(|e| e.raw_os_error()),
            Some(libc::EBADMSG)
        );
        nand::ctl(&format!("mark {damaged} 1 0"));
        nand::settle();
        assert_eq!(dev.boot_id(), boot);
        assert!(cache_copies() == before);
        assert!(nand::log().iter().all(|op| op.class == "read"));

        let running = target.other();
        let peb = flash_peb(part.id(running), 0) + 13;
        nand::ctl(&format!("mark {peb} 1 127"));
        let unreadable = || {
            assert_eq!(
                measure(running, part, &[part.bytes(&rig.active)])
                    .unwrap_err()
                    .raw_os_error(),
                Some(libc::EBADMSG)
            );
        };
        unreadable();
        dev.try_retained(&boot, target, seq, &new.identity).unwrap();
        let system = dev.running().unwrap();
        assert_ne!(system.boot_id(), &boot);
        assert!(system.boot().trial);
        assert_eq!(system.boot().slot, target);
        assert_eq!(system.build(), &new.identity);
        unreadable();
        nand::ctl(&format!("mark {peb} 1 0"));
        drop(dev);
        nand::settle();
        assert!(cache_copies() == before);
        assert!(nand::log().iter().all(|op| op.class == "read"));
        trials += 1;
    }
    trials
}

fn active_pair() -> String {
    let [active, old, new] = smalls();
    let mut refused = 0;
    let mut trial_refusals = 0;
    let mut rollback_refusals = 0;
    let mut rollback_allowed = 0;
    let mut retained_trials_started = 0;
    for target in Slot::ALL {
        let mut rig = Rig::new(active, old, target);
        for part in Part::ALL {
            let mut dev = rig.power_on();
            let slot = running(&dev);
            assert_eq!(slot, target.other());
            let before = cache_copies();
            let bytes = part.bytes(&active);
            let last = bytes - 1;
            let peb = flash_peb(part.id(slot), last / LEB) + 13;
            let page = 1 + (last % LEB) / PAGE;
            nand::settle();
            nand::ctl("logreset");
            nand::ctl(&format!("mark {peb} {page} 127"));
            let error = rig
                .install_with(&mut dev, &new, Fault::None, &mut |stage| {
                    panic!("transfer reached {stage:?} with unreadable {slot} {part:?}")
                })
                .unwrap_err();
            assert_eq!(error, "running-pair-unverified");
            assert_eq!(
                measure(slot, part, &[bytes]).unwrap_err().raw_os_error(),
                Some(libc::EBADMSG)
            );
            nand::ctl(&format!("mark {peb} {page} 0"));
            drop(dev);
            nand::settle();
            assert!(nand::log().iter().all(|op| op.class == "read"));
            outage();
            assert!(cache_copies() == before);
            assert_eq!(rig.check(&new).name(), "Old/Old/bootable");
            refused += 1;
        }
        watched(&mut rig, new);
        let mut dev = rig.power_on();
        let boot = dev.boot_id();
        let seq = records()[0].seq;
        let before = cache_copies();
        for (slot, package) in [(target, new), (target.other(), active)] {
            for part in Part::ALL {
                let bytes = part.bytes(&package);
                let peb = flash_peb(part.id(slot), 0) + 13;
                nand::settle();
                nand::ctl("logreset");
                nand::ctl(&format!("mark {peb} 1 127"));
                let error = dev.try_slot(&boot, target, seq, &new.identity).unwrap_err();
                assert_eq!(
                    error
                        .downcast_ref::<std::io::Error>()
                        .and_then(|e| e.raw_os_error()),
                    Some(libc::EBADMSG),
                    "{slot} {part:?}: {error}"
                );
                assert_eq!(
                    measure(slot, part, &[bytes]).unwrap_err().raw_os_error(),
                    Some(libc::EBADMSG)
                );
                nand::ctl(&format!("mark {peb} 1 0"));
                nand::settle();
                assert_eq!(dev.boot_id(), boot);
                assert_eq!(cache_copies(), before);
                assert!(nand::log().iter().all(|op| op.class == "read"));
                trial_refusals += 1;
            }
        }
        let running = dev.running().unwrap();
        drop(dev);
        let mut store = UbiStore::open().unwrap();
        let device =
            bootctl::identity::unhex(&fs::read_to_string(rig.dir.join("device.pub")).unwrap())
                .unwrap();
        let order = bootctl::Order {
            device,
            from_boot: boot,
            slot: target,
            seq,
            build: new.identity,
        };
        let approvals = bootctl_ubi::maintenance::Approvals {
            approver: &keys().1,
            list: &rig.dir.join("approved"),
        };
        for slot in Slot::ALL {
            for part in Part::ALL {
                let peb = flash_peb(part.id(slot), 0) + 13;
                nand::settle();
                nand::ctl("logreset");
                nand::ctl(&format!("mark {peb} 1 127"));
                assert_eq!(
                    store
                        .authorize_trial(&device, &running, &order, approvals)
                        .unwrap_err()
                        .raw_os_error(),
                    Some(libc::EBADMSG)
                );
                let rollback = store.authorize_rollback(&device, &running, &order, approvals);
                if slot == target {
                    assert_eq!(rollback.unwrap_err().raw_os_error(), Some(libc::EBADMSG));
                    rollback_refusals += 1;
                } else {
                    let request = rollback.unwrap();
                    rollback_allowed += 1;
                    assert_eq!(
                        (request.slot(), request.seq(), request.build()),
                        (target, seq, &new.identity)
                    );
                }
                nand::ctl(&format!("mark {peb} 1 0"));
                nand::settle();
                assert_eq!(cache_copies(), before);
                assert!(nand::log().iter().all(|op| op.class == "read"));
            }
        }
        drop(store);
        retained_trials_started += retained_trials(&rig, new);
        rig.finish();
    }
    assert_eq!(refused, 4);
    assert_eq!(retained_trials_started, 4);
    assert_eq!(
        (trial_refusals, rollback_refusals, rollback_allowed),
        (8, 4, 4)
    );
    format!(
        "refused={refused} trial_refusals={trial_refusals} rollback_refusals={rollback_refusals} rollback_allowed={rollback_allowed} retained_trials={retained_trials_started} writes=0 retries=2"
    )
}

fn lease() -> String {
    let [active, old, next] = smalls();
    let mut refused = 0;
    for target in Slot::ALL {
        let mut rig = Rig::new(active, old, target);
        let mut new = next;
        for copy in 0..2 {
            for (at, after_clear, system, fit) in [
                (Stage::Ready, false, Held::Old, Held::Old),
                (Stage::Ready, true, Held::Old, Held::Empty),
                (Stage::At("system", 0), false, Held::New, Held::Empty),
                (Stage::Written, false, Held::New, Held::New),
            ] {
                let mut dev = rig.power_on();
                let mut marked = None;
                let error = rig
                    .install_with(&mut dev, &new, Fault::None, &mut |stage| {
                        if stage == at {
                            assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
                            unmarked_target(target);
                            let peb = flash_peb(nand::CACHE, copy) + 13;
                            assert!(marked.replace(peb).is_none());
                            if after_clear {
                                crate::volumes::fail_read_after_clear(peb);
                            } else {
                                nand::ctl(&format!("mark {peb} 1 127"));
                            }
                        }
                    })
                    .unwrap_err();
                assert!(error.contains("Unreadable"), "{at:?}: {error}");
                assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
                drop(dev);
                let peb = marked.unwrap();
                assert!(cache_copies()[copy as usize].is_none());
                nand::ctl(&format!("mark {peb} 1 0"));
                unmarked_target(target);
                drop(UbiStore::open().unwrap());
                outage();
                let outcome = rig.check(&new);
                assert_eq!((outcome.system, outcome.fit), (system, fit));
                assert!(!outcome.marked && !outcome.diverged);
                let last = rig.old;
                rig.recover(&outcome, new);
                new = last;
                refused += 1;
            }
        }
        rig.finish();
    }
    assert_eq!(refused, 16);
    format!("refused={refused} retries={refused}")
}

fn errors() -> String {
    let [active, x, y] = smalls();
    let mut absorbed = 0;
    let mut reported = 0;
    for target in Slot::ALL {
        let mut rig = Rig::new(active, x, target);
        let mut new = y;
        let system = Part::System.id(target);
        let fit = Part::Fit.id(target);
        for (class, nth, volume) in [
            ("data", 1, system),
            ("data", 2, system),
            ("vid", 1, system),
            ("data", 2, fit),
            ("vid", 1, fit),
            ("data", 3, LAYOUT),
            ("vid", 2, LAYOUT),
        ] {
            for lasting in [false, true] {
                let mut dev = rig.power_on();
                nand::settle();
                let count = if lasting { 1000 } else { 1 };
                nand::ctl(&format!("arm fail {class} {nth} part {count} {volume}"));
                let result = rig.install(&mut dev, &new);
                assert!(nand::status("fired") > 0);
                drop(dev);
                if lasting {
                    let error = result.unwrap_err();
                    assert!(ubi_ro());
                    if target == Slot::B {
                        println!("LAB lasting {class} error in volume {volume}: {error}");
                    }
                    reported += 1;
                } else {
                    result.unwrap();
                    assert!(!ubi_ro());
                    absorbed += 1;
                }
                outage();
                let outcome = rig.check(&new);
                assert_eq!(outcome.marked, !lasting);
                let last = rig.old;
                rig.recover(&outcome, new);
                new = last;
            }
        }
        for (bits, good) in [(0x7f, false), (20, true)] {
            for (volume, lnum, page) in [(system, 0, 1), (fit, 0, 1)] {
                let mut dev = rig.power_on();
                let result = rig.install_with(&mut dev, &new, Fault::None, &mut |stage| {
                    if stage == Stage::Written {
                        let peb = flash_peb(volume, lnum);
                        nand::ctl(&format!("mark {} {page} {bits}", peb + 13));
                    }
                });
                if let Err(e) = &result {
                    println!("LAB {bits:#x} read error in volume {volume}: {e}");
                }
                assert_eq!(result.is_ok(), good);
                drop(dev);
                if !good {
                    assert!(records().iter().all(|r| !r.is_bootable(target)));
                    let dev = rig.power_on();
                    assert_eq!(running(&dev), target.other());
                    drop(dev);
                    nand::ctl(&format!("mark {} {page} 0", flash_peb(volume, lnum) + 13));
                }
                outage();
                let outcome = rig.check(&new);
                assert_eq!((outcome.system, outcome.fit), (Held::New, Held::New));
                assert_eq!(outcome.marked, good);
                let last = rig.old;
                rig.recover(&outcome, new);
                new = last;
            }
        }
        for part in Part::ALL {
            let mut dev = rig.power_on();
            let mut holder = None;
            let error = rig
                .install_with(&mut dev, &new, Fault::None, &mut |stage| {
                    if stage == Stage::Ready {
                        holder = Some(open_volume(target, part, false).unwrap());
                    }
                })
                .unwrap_err();
            assert!(error.contains("os error 16"), "{error}");
            drop(holder);
            drop(dev);
            outage();
            let outcome = rig.check(&new);
            assert!(!outcome.marked);
            assert_eq!(outcome.system, Held::Old);
            let last = rig.old;
            rig.recover(&outcome, new);
            new = last;
        }
        let file = open_volume(target, Part::System, true).unwrap();
        let error = start_update(&file, i64::from(MAX_SYSTEM_BYTES) + 1).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        drop(file);
        assert_eq!(rig.check(&new).name(), "Old/Old/bootable");
        rig.finish();
    }
    format!("absorbed_by_ubi={absorbed} reported={reported} read_errors=8 busy=4 too_long=2")
}

pub fn child(args: &[String]) -> ! {
    let [dir, target, active, old, new, part, at] = args else {
        panic!("{args:?}");
    };
    let package = |text: &str| Package::from_fields(&text.split(' ').collect::<Vec<_>>()).unwrap();
    let rig = Rig::opened(
        package(active),
        package(old),
        Slot::from_letter(target).unwrap(),
        dir,
    );
    let at: u64 = at.parse().unwrap();
    let mut dev = rig.power_on();
    let result = rig.install_with(&mut dev, &package(new), Fault::None, &mut |stage| {
        let hit = match stage {
            Stage::Ready => part == "ready",
            Stage::At(name, n) => name == part && n >= at,
            Stage::Written => part == "written",
        };
        if hit {
            unsafe { libc::raise(libc::SIGKILL) };
        }
    });
    panic!("not killed: {result:?}");
}

fn kill() -> String {
    let [active, x, y] = smalls();
    let mut counts = BTreeMap::new();
    for target in Slot::ALL {
        let mut rig = Rig::new(active, x, target);
        let mut new = y;
        for (part, at) in [
            ("ready", 0),
            ("system", 0),
            ("system", 1),
            ("system", u64::from(LEB)),
            ("fit", 0),
            ("fit", 1),
            ("written", 0),
        ] {
            let status = Command::new("/proc/self/exe")
                .arg("install")
                .arg(&rig.dir)
                .arg(target.to_string())
                .args([rig.active, rig.old, new].map(|p| p.to_string()))
                .arg(part)
                .arg(at.to_string())
                .status()
                .unwrap();
            assert_eq!(status.signal(), Some(libc::SIGKILL), "{part} {at}");
            nand::settle();
            let outcome = rig.check(&new);
            assert!(!outcome.marked);
            tally(&mut counts, &outcome);
            let last = rig.old;
            rig.recover(&outcome, new);
            new = last;
        }
        rig.finish();
    }
    format!("{counts:?}")
}

fn cut(rig: &mut Rig, new: Package, arm: &str) -> Option<Outcome> {
    let mut dev = rig.power_on();
    nand::settle();
    nand::ctl("logreset");
    nand::ctl(&format!("arm cut {arm}"));
    let result = rig.install(&mut dev, &new);
    nand::settle();
    let fired = nand::status("fired") > 0;
    assert_eq!(fired, nand::dead());
    drop(dev);
    outage();
    let outcome = rig.check(&new);
    if result.is_ok() {
        assert_eq!(outcome.name(), "New/New/bootable", "{arm}");
    }
    rig.recover(&outcome, new);
    fired.then_some(outcome)
}

fn cuts() -> String {
    let [active, x, y] = smalls();
    let mut counts = BTreeMap::new();
    let mut total = 0;
    for target in Slot::ALL {
        let mut rig = Rig::new(active, x, target);
        for torn in TORN {
            let mut n = 1;
            loop {
                let new = if rig.old == x { y } else { x };
                let Some(outcome) = cut(&mut rig, new, &format!("any {n} {torn} 1")) else {
                    break;
                };
                tally(&mut counts, &outcome);
                n += 1;
            }
            println!("LAB cuts target {target} {torn}: {} operations", n - 1);
            total += n - 1;
        }
        rig.finish();
    }
    format!("emulated_cuts={total} {counts:?}")
}

fn both_ways() -> String {
    let [old, new] = ["old", "new"].map(real);
    let mut installs = 0;
    for (active, other) in [(old, new), (new, old)] {
        for target in Slot::ALL {
            let mut rig = Rig::new(active, small(5, 30 * LEB, 2 * LEB, Shape::Dense), target);
            let start = Instant::now();
            for package in [other, active, other] {
                watched(&mut rig, package);
                outage();
                assert_eq!(rig.check(&package).name(), "Old/Old/bootable");
                rig.finish();
                installs += 1;
            }
            println!(
                "LAB real pair into {target}: {} B then {} B then {} B, {} s",
                other.identity.system.bytes,
                active.identity.system.bytes,
                other.identity.system.bytes,
                start.elapsed().as_secs()
            );
            let mut dev = rig.power_on();
            let seq = records()[0].seq;
            trial(&rig, &mut dev, target, seq, &other);
            drop(dev);
            outage();
            let dev = Rig::power_on(&rig);
            assert_eq!(running(&dev), target);
            assert_eq!(*dev.running().unwrap().build(), other.identity);
        }
    }
    format!("installs={installs} trials_confirmed=4")
}

fn outside_the_records() -> BTreeMap<usize, (u32, u32, u64)> {
    let mut map = Flash::scan().map;
    map.retain(|_, (volume, lnum, _)| *volume != nand::CACHE || *lnum >= 2);
    map
}

pub(crate) fn bad_blocks() -> u32 {
    let text = fs::read_to_string("/sys/class/ubi/ubi0/bad_peb_count").unwrap();
    text.trim().parse().unwrap()
}

fn rewrite(rig: &mut Rig, new: Package) -> bool {
    let target = rig.target;
    let same = rig.old == new;
    let mut dev = rig.power_on();
    nand::settle();
    let before = records()[0].seq;
    let last = Flash::scan().map.values().map(|v| v.2).max().unwrap();
    let mut seen = [false; 2];
    let seq = rig
        .install_with(&mut dev, &new, Fault::None, &mut |stage| match stage {
            Stage::Ready => {
                unmarked_target(target);
                seen[0] = true;
            }
            Stage::Written => {
                unmarked_target(target);
                seen[1] = true;
            }
            Stage::At(..) => {}
        })
        .unwrap();
    assert_eq!(seen, [true; 2]);
    assert_eq!(seq, before + 2);
    drop(dev);
    outage();
    let outcome = rig.check(&new);
    let held = if same { "Old/Old" } else { "New/New" };
    assert_eq!(outcome.name(), format!("{held}/bootable"));
    assert!(!outcome.diverged);
    let map = outside_the_records();
    for part in Part::ALL {
        let id = part.id(target);
        let lebs: Vec<u64> = map.values().filter(|v| v.0 == id).map(|v| v.2).collect();
        assert_eq!(lebs.len(), part.bytes(&new).div_ceil(LEB) as usize);
        assert!(
            lebs.iter().all(|sqnum| *sqnum > last),
            "{part:?} of slot {target} was not written again"
        );
    }
    rig.old = new;
    same
}

fn switch(rig: &mut Rig) {
    switch_using(rig, trial);
}

pub(super) fn switch_using(
    rig: &mut Rig,
    start: fn(&Rig, &mut crate::device::Device, Slot, u32, &Package),
) {
    let (from, target) = (rig.target.other(), rig.target);
    let (previous, next) = (rig.active, rig.old);
    let trials = || fs::read_to_string(rig.dir.join("trials")).unwrap_or_default();
    let before = outside_the_records();
    let tried = trials();
    let mut dev = rig.power_on();
    assert_eq!(running(&dev), from);
    assert_eq!(*dev.running().unwrap().build(), previous.identity);
    let boot = dev.boot_id();
    let seq = dev.retained(&boot, target, &next.identity).unwrap();
    assert_eq!(records()[0].seq, seq);
    start(rig, &mut dev, target, seq, &next);
    drop(dev);
    outage();
    let now = trials();
    let added: Vec<&str> = now.strip_prefix(&tried).unwrap().lines().collect();
    assert!(
        added.len() == 1 && added[0].ends_with(" committed yes"),
        "{added:?}"
    );
    assert!(
        outside_the_records() == before,
        "a trial wrote outside the records"
    );
    let all = records();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], all[1]);
    assert_eq!((all[0].seq, all[0].active), (seq + 1, target));
    for (slot, package) in [(from, previous), (target, next)] {
        assert!(all[0].is_bootable(slot));
        assert_eq!(
            all[0].build_id[usize::from(slot.index())],
            package.identity.system.build_id()
        );
    }
    rig.target = from;
    rig.active = next;
    rig.old = previous;
    rig.freeze();
    let outcome = rig.check(&previous);
    assert_eq!(outcome.name(), "Old/Old/bootable");
    assert!(!outcome.diverged);
    rig.finish();
    let dev = rig.power_on();
    assert_eq!(running(&dev), target);
    assert_eq!(*dev.running().unwrap().build(), next.identity);
}

fn rounds() -> String {
    let [old, new] = ["old", "new"].map(real);
    assert_ne!(old.identity.system.sha256, new.identity.system.sha256);
    assert_ne!(old.identity.fit_sha256, new.identity.fit_sha256);
    let filler = small(7, LEB + PAGE, 5000, Shape::Sparse);
    let mut rig = Rig::new(old, filler, Slot::B);
    let bad = bad_blocks();
    let first = records()[0].seq;
    let mut installs = [0; 2];
    let mut rollbacks = 0;
    let mut identical = 0;
    let start = Instant::now();
    for number in 1..=INSTALLS {
        let package = if rig.active == old { new } else { old };
        installs[usize::from(rig.target.index())] += 1;
        identical += u32::from(rewrite(&mut rig, package));
        switch(&mut rig);
        assert!(rig.active == package);
        if number % 2 == 0 {
            let previous = rig.old;
            switch(&mut rig);
            assert!(rig.active == previous);
            rollbacks += 1;
        }
        assert!(!ubi_ro());
        assert_eq!(bad_blocks(), bad, "a block went bad");
        println!(
            "LAB rounds install {number} rollbacks {rollbacks}: runs {} from slot {}, seq {}, {} s",
            if rig.active == old { "old" } else { "new" },
            rig.target.other(),
            records()[0].seq,
            start.elapsed().as_secs()
        );
    }
    assert_eq!(installs, [INSTALLS / 2; 2]);
    assert_eq!(rollbacks, INSTALLS / 2);
    assert_eq!(records()[0].seq - first, 3 * INSTALLS + rollbacks);
    format!(
        "installs={INSTALLS} rollbacks={rollbacks} trials_confirmed={} identical_rewrites={identical} bad_blocks={bad}",
        INSTALLS + rollbacks
    )
}

type Blocks = BTreeMap<(u32, u32), Vec<(usize, u64)>>;

fn fit_ids() -> [u32; 2] {
    Slot::ALL.map(|slot| Part::Fit.id(slot))
}

fn fit_blocks(flash: &Flash) -> Blocks {
    let mut blocks = Blocks::new();
    for (peb, (volume, lnum, sqnum)) in &flash.map {
        if fit_ids().contains(volume) {
            let found = blocks.entry((*volume, *lnum)).or_default();
            found.push((*peb, *sqnum));
        }
    }
    blocks
}

fn outside_the_fits(flash: &Flash) -> BTreeMap<usize, (u32, u32, u64)> {
    let mut map = flash.map.clone();
    map.retain(|_, (volume, _, _)| !fit_ids().contains(volume));
    map
}

fn relocated(before: &Blocks, now: &Blocks) -> bool {
    before.len() == now.len()
        && before.iter().all(|(leb, old)| {
            now.get(leb)
                .is_some_and(|new| new.len() == 1 && new[0].0 != old[0].0)
        })
}

fn writes(class: &str) -> usize {
    nand::log().iter().filter(|op| op.class == class).count()
}

fn untouched(flash: &Flash, what: &str) {
    nand::settle();
    assert!(nand::log().iter().all(|op| op.class == "read"), "{what}");
    let now = Flash::scan();
    assert!(now.map == flash.map && now.rows == flash.rows, "{what}");
}

fn read_fits(bytes: [u64; 2]) -> std::io::Result<()> {
    let mut files = Slot::ALL.map(|slot| open_volume(slot, Part::Fit, false).unwrap());
    let [a, b] = &mut files;
    read_pair(a, b, bytes)?;
    let ends = files.each_mut().map(|file| file.stream_position().unwrap());
    assert_eq!(ends, bytes, "the read did not end with the payloads");
    Ok(())
}

fn flip_every_fit_block(blocks: &Blocks, bytes: [u64; 2]) {
    let limit = |name: &str| -> u32 {
        let path = format!("/sys/class/mtd/mtd{}/{name}", nand::mtd("ubi0"));
        fs::read_to_string(path).unwrap().trim().parse().unwrap()
    };
    assert!((limit("bitflip_threshold")..=limit("ecc_strength")).contains(&FLIPS));
    let mut wanted = 0;
    for (volume, bytes) in fit_ids().into_iter().zip(bytes) {
        let bytes = u32::try_from(bytes).unwrap();
        let lebs = bytes.div_ceil(LEB);
        for lnum in 0..lebs {
            let pages = (bytes - lnum * LEB).min(LEB).div_ceil(PAGE);
            let page = match lnum % 3 {
                _ if lnum + 1 == lebs => pages - 1,
                0 => 0,
                1 => pages / 2,
                _ => pages - 1,
            };
            let found = &blocks[&(volume, lnum)];
            assert_eq!(found.len(), 1);
            nand::ctl(&format!("mark {} {} {FLIPS}", found[0].0 + 13, page + 1));
        }
        wanted += lebs as usize;
    }
    assert_eq!(blocks.len(), wanted);
}

fn payloads(packages: &[Package; 2]) {
    for (slot, package) in Slot::ALL.into_iter().zip(packages) {
        let identity = package.identity;
        for (part, sha) in [
            (Part::System, identity.system.sha256),
            (Part::Fit, identity.fit_sha256),
        ] {
            let bytes = part.bytes(package);
            assert_eq!(measure(slot, part, &[bytes]).unwrap(), [(bytes, sha)]);
        }
    }
}

fn schedule_dir(slot: Slot) -> std::path::PathBuf {
    Path::new("/dev/shm").join(format!("weekly-{slot}"))
}

fn checkpoint(dir: &Path) -> Option<(u64, Vec<u8>)> {
    let path = dir.join("weekly");
    let inode = match fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        meta => meta.unwrap().ino(),
    };
    Some((inode, fs::read(path).unwrap()))
}

fn sample(current: &bootctl::RunningSystem) -> TimeSample {
    TimeSample {
        boot_id: *current.boot_id(),
        epoch_seconds: 1_797_638_400,
        uptime: Duration::ZERO,
    }
}

fn interruption_time() -> Duration {
    WEEK * 3 + Duration::from_secs(3600)
}

pub fn interrupt_scrub(list: &Path) -> ! {
    let record = records()[0];
    let slot = record.active;
    let fits = Plan {
        packages: ["old", "new"].map(real),
        approver: &keys().1,
        list,
    };
    let boot = crate::common::info(slot, bootctl::BootReason::Normal, record.seq);
    let current = crate::common::running_as(
        &boot,
        &crate::common::boot_id(1),
        &fits.packages[usize::from(slot.index())].identity,
    );
    let result = poll(
        &schedule_dir(slot),
        Some(sample(&current)),
        interruption_time(),
        &current,
        fits,
        || -> std::io::Result<()> {
            let mut file = open_volume(slot, Part::Fit, false)?;
            std::io::Read::read_exact(&mut file, &mut [0; 4096])?;
            unsafe { libc::raise(libc::SIGKILL) };
            panic!("maintenance child survived")
        },
    );
    panic!("expected an interrupted read, got {result:?}");
}

fn damaged_checkpoint(dir: &Path, length: usize, due: impl Fn() -> std::io::Result<bool>) {
    let path = dir.join("weekly");
    let original = checkpoint(dir).unwrap();
    assert_eq!(original.1.len(), length);
    let mut damaged = original.clone();
    damaged.1[length - 1] ^= 1;
    for size in [length, length - 1] {
        damaged.1.truncate(size);
        fs::write(&path, &damaged.1).unwrap();
        assert_eq!(due().unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(checkpoint(dir).unwrap(), damaged);
        assert!(!dir.join("weekly.new").try_exists().unwrap());
    }
    fs::write(path, &original.1).unwrap();
    assert_eq!(checkpoint(dir).unwrap(), original);
}

fn scrub_both_fits(rig: &mut Rig) -> usize {
    let packages = match rig.target {
        Slot::A => [rig.old, rig.active],
        Slot::B => [rig.active, rig.old],
    };
    let bytes = packages.map(|p| u64::from(p.fit_bytes));
    let bad = bad_blocks();
    let dir = schedule_dir(rig.target.other());
    fs::create_dir(&dir).unwrap();
    let list = rig.dir.join("approved");
    let (other, approver) = keys();
    let fits = Plan {
        packages,
        approver: &approver,
        list: &list,
    };
    let device = rig.power_on();
    let current = device.running().unwrap();
    let no_read = || -> std::io::Result<()> { panic!("unexpected FIT open") };
    let clock = sample(&current);
    let sampled = Some(clock);
    let blocked = poll(&dir, sampled, Duration::ZERO, &current, fits, no_read).unwrap_err();
    assert_eq!(blocked.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let mut stale_clock = clock;
    stale_clock.boot_id[0] ^= 1;
    for (time, kind) in [
        (None, std::io::ErrorKind::NotConnected),
        (Some(stale_clock), std::io::ErrorKind::InvalidInput),
        (
            Some(TimeSample {
                epoch_seconds: 0,
                ..clock
            }),
            std::io::ErrorKind::InvalidInput,
        ),
    ] {
        let err = poll(&dir, time, Duration::ZERO, &current, fits, no_read).unwrap_err();
        assert_eq!(err.kind(), kind);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }
    drop(device);
    let mut trial = *current.boot();
    trial.trial = true;
    trial.reason = bootctl::BootReason::Trial;
    let mut stale = *current.boot();
    stale.record_seq += 1;
    let mut wrong = fits;
    wrong.packages[usize::from(rig.target.index())]
        .identity
        .system
        .sha256[0] ^= 1;
    for (boot, offered) in [(trial, fits), (stale, fits), (*current.boot(), wrong)] {
        let invalid = crate::common::running_as(&boot, current.boot_id(), current.build());
        let err = poll(&dir, sampled, Duration::ZERO, &invalid, offered, no_read).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }
    let original = fs::read(&list).unwrap();
    let refuse = |offered, kind| {
        let err = poll(&dir, sampled, Duration::ZERO, &current, offered, no_read).unwrap_err();
        assert_eq!(err.kind(), kind);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    };
    use std::io::ErrorKind::{InvalidData, NotFound};
    let inactive = usize::from(rig.target.index());
    let mut changed = [fits; 3];
    changed[0].packages[inactive].fit_bytes -= 1;
    changed[1].packages[inactive].identity.fit_sha256[31] ^= 1;
    changed[2].packages[inactive].identity.system.sha256[31] ^= 1;
    for offered in changed {
        refuse(offered, InvalidData);
    }
    refuse(
        Plan {
            approver: &other,
            ..fits
        },
        InvalidData,
    );
    fs::remove_file(&list).unwrap();
    refuse(fits, NotFound);
    let backup = rig.dir.join("approved-copy");
    fs::write(&backup, &original).unwrap();
    std::os::unix::fs::symlink(&backup, &list).unwrap();
    refuse(fits, InvalidData);
    fs::remove_file(&list).unwrap();
    fs::remove_file(backup).unwrap();
    let mut damaged = original.clone();
    damaged[0] ^= 1;
    for bytes in [
        damaged,
        Vec::new(),
        vec![0; bootctl::approved::MAX_LIST_BYTES + 1],
        signed(&[rig.active]),
        signed(&[rig.old]),
    ] {
        fs::write(&list, bytes).unwrap();
        refuse(fits, InvalidData);
    }
    fs::write(&list, &original).unwrap();
    let open_checked = || -> std::io::Result<()> {
        assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
        let busy =
            bootctl_ubi::scrub::poll_saved(&dir, Duration::ZERO, || panic!("overlapping poll"))
                .unwrap_err();
        assert_eq!(busy.kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    };
    let check = |system: &bootctl::RunningSystem, time: TimeSample, uptime, due| {
        let mut opened = false;
        let result = poll(&dir, Some(time), uptime, system, fits, || {
            opened = true;
            open_checked()
        });
        assert_eq!(opened, due, "FIT open at {uptime:?}: {result:?}");
        result
    };
    let scheduled = |at, due| check(&current, clock, at, due);
    rig.freeze();
    let before = Flash::scan();
    let blocks = fit_blocks(&before);
    let copies = cache_copies();
    assert!(copies[0].is_some() && copies[0] == copies[1]);
    assert!(scheduled(Duration::ZERO, true).unwrap());
    untouched(&before, "reading clean blocks changed the flash");
    let active = rig.target.other();
    let last = bytes[usize::from(active.index())] as u32 - 1;
    let peb = blocks[&(Part::Fit.id(active), last / LEB)][0].0 + 13;
    let page = (last % LEB) / PAGE + 1;
    let mark = |bits: u32| nand::ctl(&format!("mark {peb} {page} {bits}"));
    mark(17);
    read_fits(bytes).unwrap();
    untouched(&before, "a read below the threshold moved a block");
    mark(127);
    assert!(!scheduled(WEEK - Duration::from_secs(1), false).unwrap());
    let failure = scheduled(WEEK, true).unwrap_err();
    assert_eq!(failure.raw_os_error(), Some(libc::EBADMSG));
    untouched(&before, "an uncorrectable read changed the flash");
    mark(0);
    assert!(!scheduled(WEEK + Duration::from_secs(3599), false).unwrap());
    flip_every_fit_block(&blocks, bytes);
    untouched(&before, "blocks moved before they were read");
    let start = Instant::now();
    let retry = WEEK + Duration::from_secs(3600);
    assert!(scheduled(retry, true).unwrap());
    nand::wait_for("UBI to move every FIT block", || {
        relocated(&blocks, &fit_blocks(&Flash::scan()))
    });
    nand::settle();
    let millis = start.elapsed().as_millis();
    let after = Flash::scan();
    let moved = fit_blocks(&after);
    assert!(relocated(&blocks, &moved));
    let last = before.map.values().map(|v| v.2).max().unwrap();
    let raw = nand::raw_mtd();
    for (leb, found) in &moved {
        let (peb, sqnum) = found[0];
        assert!(sqnum > last, "{leb:?} has an old sequence number");
        let vid = nand::vid(&raw, peb).unwrap();
        assert_eq!(vid.copy_flag, 1, "{leb:?} was not copied by UBI");
    }
    for op in nand::log() {
        let ours = u32::try_from(op.volume).is_ok_and(|v| fit_ids().contains(&v));
        assert!(
            ours || op.class == "ec" || op.class == "read",
            "{op:?} is outside the FITs"
        );
    }
    assert_eq!(
        (writes("vid"), writes("erase")),
        (blocks.len(), blocks.len())
    );
    assert!(
        outside_the_fits(&after) == outside_the_fits(&before),
        "another volume moved"
    );
    assert!(after.rows == before.rows, "the volume table changed");
    assert!(cache_copies() == copies, "a record copy changed");
    payloads(&packages);
    assert!(!ubi_ro());
    outage();
    let attached = Flash::scan();
    assert!(
        attached.map == after.map && attached.rows == after.rows,
        "reattaching changed the flash"
    );
    assert!(cache_copies() == copies, "a record copy changed");
    assert!(!ubi_ro());
    assert_eq!(bad_blocks(), bad, "a block went bad");
    payloads(&packages);
    rig.freeze();
    let outcome = rig.check(&rig.old);
    assert_eq!(outcome.name(), "Old/Old/bootable");
    assert!(!outcome.diverged);
    rig.finish();
    assert!(!scheduled(retry + WEEK - Duration::from_secs(1), false).unwrap());
    assert!(scheduled(retry + WEEK, true).unwrap());
    let status = Command::new("/proc/self/exe")
        .arg("scrub-interrupt")
        .arg(&list)
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let interrupted = interruption_time();
    let recovered = interrupted + Duration::from_secs(3600);
    damaged_checkpoint(&dir, 72, || scheduled(recovered, false));
    assert!(!scheduled(interrupted + Duration::from_secs(3599), false).unwrap());
    assert!(scheduled(recovered, true).unwrap());
    let saved = checkpoint(&dir).unwrap();
    let next_boot =
        crate::common::running_as(current.boot(), &stale_clock.boot_id, current.build());
    let reboot_sample = |seconds, uptime| TimeSample {
        epoch_seconds: clock.epoch_seconds + seconds,
        uptime,
        ..sample(&next_boot)
    };
    let reboot_poll = |seconds, uptime, due| {
        let time = reboot_sample(seconds, uptime);
        check(&next_boot, time, uptime, due)
    };
    let seconds = u32::try_from(recovered.as_secs()).unwrap();
    let week = u32::try_from(WEEK.as_secs()).unwrap();
    let due = seconds + week;
    let first = Duration::from_secs(31);
    let scan = first + Duration::from_secs(1);
    let tick = Duration::from_nanos(1);
    assert_eq!(
        reboot_poll(seconds - 1, first - Duration::from_secs(1), false)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
    let next_trial = crate::common::running_as(&trial, next_boot.boot_id(), next_boot.build());
    let early = Some(reboot_sample(due - 1, first));
    let refused = poll(&dir, early, first, &next_trial, fits, no_read);
    let unapproved = poll(&dir, early, first, &next_boot, changed[0], no_read);
    assert_eq!(unapproved.unwrap_err().kind(), InvalidData);
    assert_eq!(checkpoint(&dir).unwrap(), saved);
    assert!(!reboot_poll(due - 1, first, false).unwrap());
    let anchored = checkpoint(&dir).unwrap();
    let jumped_at = first + Duration::from_millis(500);
    let jumped = reboot_sample(due + 100 * week, jumped_at);
    assert!(!check(&next_boot, jumped, jumped_at, false).unwrap());
    assert!(!check(&next_boot, jumped, scan - tick, false).unwrap());
    assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert_ne!(anchored, saved);
    assert_eq!(checkpoint(&dir).unwrap(), anchored);
    damaged_checkpoint(&dir, 80, || reboot_poll(due, scan, false));
    assert!(reboot_poll(due, scan, true).unwrap());
    assert_ne!(checkpoint(&dir).unwrap(), anchored);
    assert!(!reboot_poll(due, scan, false).unwrap());
    let mut mismatch = fits;
    mismatch.packages[inactive].identity.fit_sha256[31] ^= 1;
    fs::write(&list, signed(&mismatch.packages)).unwrap();
    let fresh = reboot_sample(due, scan);
    let failed = scan + WEEK;
    let error = poll(
        &dir,
        Some(fresh),
        failed,
        &next_boot,
        mismatch,
        open_checked,
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "boot payload mismatch");
    fs::write(&list, &original).unwrap();
    let retry = failed + Duration::from_secs(3600);
    assert!(!check(&next_boot, fresh, retry - Duration::from_secs(1), false).unwrap());
    assert!(check(&next_boot, fresh, retry, true).unwrap());
    let rotate = retry + WEEK;
    let replacement = crate::trust::signed_at(2, &packages);
    assert_ne!(replacement, original);
    let err = poll(&dir, Some(fresh), rotate, &next_boot, fits, || {
        open_checked()?;
        let next = rig.dir.join("approved.new");
        fs::write(&next, replacement)?;
        fs::rename(&next, &list)?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err.kind(), InvalidData);
    assert_eq!(err.to_string(), "maintenance approval changed");
    assert!(!check(&next_boot, fresh, rotate + Duration::from_secs(3599), false).unwrap());
    assert!(check(&next_boot, fresh, rotate + Duration::from_secs(3600), true).unwrap());
    fs::write(&list, &original).unwrap();
    untouched(&after, "the scrubbed blocks moved again");
    let dev = rig.power_on();
    assert_eq!(running(&dev), rig.target.other());
    assert_eq!(*dev.running().unwrap().build(), rig.active.identity);
    drop(dev);
    untouched(&after, "the next boot changed the flash");
    assert!(cache_copies() == copies, "a record copy changed");
    println!(
        "LAB scrub: slot {} runs, {} FIT blocks moved in {millis} ms",
        rig.target.other(),
        blocks.len()
    );
    blocks.len()
}

fn equal_payloads(package: Package) {
    let mut rig = Rig::new(package, package, Slot::B);
    let current = rig.power_on().running().unwrap();
    let dir = Path::new("/dev/shm/equal-fits");
    fs::create_dir(dir).unwrap();
    let plan = Plan {
        packages: [package; 2],
        approver: &keys().1,
        list: &rig.dir.join("approved"),
    };
    rig.freeze();
    let before = Flash::scan();
    let blocks = fit_blocks(&before);
    let scan = |at, opened| poll(dir, Some(sample(&current)), at, &current, plan, opened);
    let no_read = || panic!("invalid node reached the open pair");
    let mut at = Duration::ZERO;
    let hour = Duration::from_secs(3600);
    for slot in Slot::ALL {
        let id = Part::Fit.id(slot);
        let path = format!("/dev/ubi0_{id}");
        let other = format!("/dev/ubi0_{}", Part::Fit.id(slot.other()));
        let aside = "/dev/fit-original";
        let saved = checkpoint(dir);
        fs::rename(&path, aside).unwrap();
        assert_eq!(
            scan(at, no_read).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        for kind in ["alias", "link", "file"] {
            match kind {
                "alias" => fs::hard_link(&other, &path).unwrap(),
                "link" => std::os::unix::fs::symlink(aside, &path).unwrap(),
                _ => fs::write(&path, []).unwrap(),
            }
            assert_eq!(
                scan(at, no_read).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
            fs::remove_file(&path).unwrap();
        }
        assert_eq!(checkpoint(dir), saved);
        fs::rename(aside, &path).unwrap();
        let err = poll(dir, Some(sample(&current)), at, &current, plan, || {
            fs::rename(&path, aside)?;
            fs::hard_link(&other, &path)
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        fs::remove_file(&path).unwrap();
        fs::rename(aside, &path).unwrap();
        at += hour;
        assert!(!scan(at - Duration::from_secs(1), no_read).unwrap());
        let bad = blocks[&(id, 0)][0].0 + 13;
        nand::ctl(&format!("mark {bad} 1 127"));
        let err = poll(dir, Some(sample(&current)), at, &current, plan, || Ok(())).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EBADMSG));
        nand::ctl(&format!("mark {bad} 1 0"));
        at += hour;
        assert!(!scan(at - Duration::from_secs(1), no_read).unwrap());
        assert!(poll(dir, Some(sample(&current)), at, &current, plan, || Ok(())).unwrap());
        at += WEEK;
    }
    untouched(&before, "equal-payload checks changed the flash");
}

fn scrub() -> String {
    equal_payloads(real("old"));
    let [old, new] = ["old", "new"].map(real);
    assert_ne!(old.identity.system.sha256, new.identity.system.sha256);
    assert_ne!(old.identity.fit_sha256, new.identity.fit_sha256);
    let filler = small(7, LEB + PAGE, 5000, Shape::Sparse);
    let mut rig = Rig::new(old, filler, Slot::B);
    rewrite(&mut rig, new);
    let mut moved = scrub_both_fits(&mut rig);
    switch(&mut rig);
    assert!(rig.active == new && rig.old == old);
    moved += scrub_both_fits(&mut rig);
    format!(
        "passes=2 fit_blocks_moved={moved} flips={FLIPS} below_threshold=2 uncorrectable=2 retries=2 resumed=2 busy_both_ways=2 refused_before_attempt=6 child_kills=2 digest_errors=2 refused_clocks=8 reboot_due=2 reboot_skips=8 reboot_checkpoints=2 reboot_jumps=2 reboot_trials_refused=2 damaged_checkpoints_refused=8 approval_refusals=24 approval_changes=2 node_refusals=8 node_changes=2 equal_fit_errors=2"
    )
}

fn points() -> String {
    let [old, new] = ["old", "new"].map(real);
    let mut counts = BTreeMap::new();
    let mut total = 0;
    for (active, other, target) in [(old, new, Slot::B), (new, old, Slot::A)] {
        let filler = small(6, 27 * LEB, 3 * LEB + 1, Shape::Sparse);
        let mut rig = Rig::new(active, filler, target);
        let pages = |part: Part| part.bytes(&other).div_ceil(PAGE);
        let mut arms = Vec::new();
        for n in 1..=4 {
            arms.push(format!("data {n} part 1 {}", nand::CACHE));
        }
        for n in [1, 2, 5, 6, 7, 8, 9, 10, 11, 12] {
            arms.push(format!("vid {n} full 1 {LAYOUT}"));
        }
        for part in Part::ALL {
            let id = part.id(target);
            let last = pages(part);
            for (n, torn) in [
                (1, "part"),
                (63, "full"),
                (64, "none"),
                (last / 2, "parity"),
            ] {
                arms.push(format!("data {n} {torn} 1 {id}"));
            }
            arms.push(format!("data {last} part 1 {id}"));
            arms.push(format!("erase 2 part 1 {id}"));
        }
        for arm in arms {
            let package = if rig.old == other { filler } else { other };
            let package = if arm.starts_with("data") && arm.ends_with(&format!(" {}", nand::CACHE))
                || arm.ends_with(&LAYOUT.to_string())
                || package == other
            {
                package
            } else {
                let mut dev = rig.power_on();
                rig.install(&mut dev, &filler).unwrap();
                drop(dev);
                rig.old = filler;
                other
            };
            let outcome =
                cut(&mut rig, package, &arm).unwrap_or_else(|| panic!("{arm} never happened"));
            println!("LAB {target} {arm}: {}", outcome.name());
            tally(&mut counts, &outcome);
            total += 1;
        }
        for at_written in [true, false] {
            let package = if rig.old == other { filler } else { other };
            let mut dev = rig.power_on();
            let result = rig.install_with(&mut dev, &package, Fault::None, &mut |stage| {
                if at_written && stage == Stage::Written {
                    nand::ctl("die");
                }
            });
            assert_eq!(result.is_ok(), !at_written);
            nand::ctl("die");
            drop(dev);
            outage();
            let outcome = rig.check(&package);
            let want = if at_written { "not" } else { "bootable" };
            assert_eq!(outcome.name(), format!("New/New/{want}"));
            let place = if at_written { "before" } else { "after" };
            println!(
                "LAB {target} cut {place} the record changes: {}",
                outcome.name()
            );
            tally(&mut counts, &outcome);
            rig.recover(&outcome, package);
            total += 1;
        }
        rig.finish();
    }
    format!("emulated_cuts={total} {counts:?}")
}

fn model_bench() -> otasim::device::Bench {
    let crate::device::Bench { supervisor, boards } = bench();
    otasim::device::Bench { supervisor, boards }
}
