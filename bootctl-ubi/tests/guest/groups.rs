use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, symlink};

use bootctl::chosen::BootReason;
use bootctl::file::{VOLUME_LEB_BYTES, VOLUME_LEBS};
use bootctl::record::{self, LEB_SIZE, PAD_BYTE};
use bootctl::slot::Slot;
use bootctl::store::{IoError, RecordStore};
use bootctl::txn::{self, Phase, RepairReport, TxnError};
use bootctl::uboot::Key;
use bootctl_ubi::{UbiError, UbiStore};
use sha2::{Digest, Sha256};

use crate::common::steps::{STEPS, Step, apply, case};
use crate::common::updater::{Interrupted, Outcome, assert_final, drive, plan};
use crate::common::{Content, Device, SimStore, build, hex, info, record};
use crate::nand::{self, NODE};
use crate::process::{self, Traced};
use crate::volume::{
    ReadFault, Volume, boot_copies, healthy, raw_copies, raw_copy, start, try_copies, try_copy,
};

type Group = (&'static str, fn() -> String);

pub const GROUPS: [Group; 15] = [
    ("data", data),
    ("identity", identity),
    ("nodes", nodes),
    ("ioctl", ioctl),
    ("store", store),
    ("reference", reference),
    ("concurrency", concurrency),
    ("errors", errors),
    ("cuts", cuts),
    ("unreadable", unreadable),
    ("updates", updates),
    ("pairs", pairs),
    ("rollback", rollback),
    ("kill", kill),
    ("parked", parked),
];

pub const FLASH_FAULTS: [(&str, &str); 15] = [
    ("vid", "none"),
    ("vid", "part"),
    ("vid", "parity"),
    ("vid", "full"),
    ("data", "none"),
    ("data", "part"),
    ("data", "parity"),
    ("data", "full"),
    ("erase", "none"),
    ("erase", "part"),
    ("erase", "full"),
    ("ec", "none"),
    ("ec", "part"),
    ("ec", "parity"),
    ("ec", "full"),
];

pub fn landed(class: &str, torn: &str) -> bool {
    matches!((class, torn), ("data", "full") | ("erase" | "ec", _))
}

pub fn expected(nth: usize, class: &str, torn: &str) -> [Option<bool>; 2] {
    let hit = if (class, torn) == ("data", "parity") {
        None
    } else {
        Some(landed(class, torn))
    };
    if nth == 1 {
        [Some(false), hit]
    } else {
        [hit, Some(true)]
    }
}

fn data() -> String {
    Volume::fresh().finish();
    nand::reattach();
    "reattached=1".into()
}

fn identity() -> String {
    let good = "cache 11 20 1 0 1 0 -1 2048";
    let mut refused = 0;
    let mut check =
        |what: &str, format: &str, reg: &str, ubi: i32, vid: i32, ok: fn(&UbiError) -> bool| {
            nand::ctl(&format!("format {format}"));
            nand::ctl(&format!("reg {reg}"));
            let name = reg.split(' ').next().unwrap();
            nand::attach_as(ubi, name, vid).unwrap_or_else(|e| panic!("{what}: attach: {e}"));
            nand::settle();
            nand::ctl("logreset");
            let error = UbiStore::open().expect_err(what);
            assert!(ok(&error), "{what}: {error:?}");
            println!("LAB refused {what}: {error}");
            nand::settle();
            assert_eq!(nand::status("log"), 0, "{what}: the flash changed");
            nand::detach_from(ubi).unwrap();
            refused += 1;
        };
    let foreign: fn(&UbiError) -> bool = |e| matches!(e, UbiError::Foreign { .. });
    let absent: fn(&UbiError) -> bool = |e| matches!(e, UbiError::Unreadable { .. });
    let locked: fn(&UbiError) -> bool = |e| matches!(e, UbiError::ReadOnly);
    nand::detach();
    let plain = "ubi0 2027 0";
    check(
        "another volume name",
        "cachX 11 20 1 0 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "cache under another ID",
        "cache 10 20 1 0 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "19 LEBs",
        "cache 11 19 1 0 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "21 LEBs",
        "cache 11 21 1 0 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "a static volume",
        "cache 11 20 2 0 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "an interrupted volume update",
        "cache 11 20 1 1 1 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "another alignment",
        "cache 11 20 1 0 4096 0 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "an 18th volume",
        "cache 11 20 1 0 1 1 -1 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "a missing volume",
        "cache 11 20 1 0 1 0 12 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "no cache",
        "cache 11 20 1 0 1 0 11 2048",
        plain,
        0,
        0,
        foreign,
    );
    check(
        "another LEB size",
        "cache 11 20 1 0 1 0 -1 4096",
        plain,
        0,
        4096,
        foreign,
    );
    check("another partition name", good, "ubi1 2027 0", 0, 0, foreign);
    check("a smaller partition", good, "ubi0 2026 0", 0, 0, foreign);
    check("a read-only partition", good, "ubi0 2027 1", 0, 0, locked);
    check("another UBI number", good, plain, 1, 0, absent);
    let error = UbiStore::open().expect_err("no UBI device");
    assert!(absent(&error));
    nand::ctl(&format!("format {good}"));
    nand::ctl(&format!("reg {plain}"));
    nand::attach();
    Volume::attached().finish();
    format!("refused={}", refused + 1)
}

fn nodes() -> String {
    let vol = Volume::fresh();
    drop(vol.store);
    let aside = "/dev/aside";
    fs::rename(NODE, aside).unwrap();
    let missing = UbiStore::open().expect_err("missing node");
    assert!(matches!(missing, UbiError::Io(_)), "{missing:?}");
    let wrong = |what: &str| {
        let e = UbiStore::open().expect_err(what);
        assert!(matches!(e, UbiError::WrongNode(_)), "{what}: {e:?}");
        fs::remove_file(NODE).unwrap();
    };
    let node = std::ffi::CString::new(NODE).unwrap();
    for other in [
        "/dev/ubi0_10",
        "/dev/ubi0_12",
        "/dev/ubi0",
        "/dev/mtd7",
        "/dev/null",
    ] {
        let rdev = fs::metadata(other).unwrap().rdev();
        let r = unsafe { libc::mknod(node.as_ptr(), libc::S_IFCHR | 0o600, rdev) };
        assert_eq!(r, 0);
        wrong(other);
    }
    let rdev = fs::metadata(aside).unwrap().rdev();
    let r = unsafe { libc::mknod(node.as_ptr(), libc::S_IFBLK | 0o600, rdev) };
    assert_eq!(r, 0);
    wrong("block node");
    symlink(aside, NODE).unwrap();
    wrong("symlink");
    fs::write(NODE, [0; 4096]).unwrap();
    wrong("regular file");
    fs::rename(aside, NODE).unwrap();
    drop(UbiStore::open().unwrap());
    assert_eq!(nand::status("log"), 0);
    "refused=9".into()
}

fn ops() -> Vec<(String, usize, usize, usize)> {
    nand::log()
        .into_iter()
        .map(|o| (o.class, o.peb, o.page, o.len))
        .collect()
}

fn ioctl() -> String {
    let mut vol = Volume::fresh();
    let rec = |seq| {
        record(seq, Slot::A, [build(1), build(2)])
            .encode()
            .unwrap()
            .to_vec()
    };
    let (one, two) = (rec(1), rec(2));
    assert!(!nand::mapped(0) && !nand::mapped(1));
    vol.change(0, &one).unwrap();
    assert!(ops().iter().all(|o| o.0 != "erase"));
    vol.change(1, &one).unwrap();
    let old = nand::peb_of(0);
    nand::ctl("logreset");
    vol.change(0, &two).unwrap();
    let new = nand::peb_of(0);
    assert_ne!(old, new);
    assert_eq!(
        ops(),
        [
            ("vid".into(), new, 0, 2048),
            ("data".into(), new, 1, 4096),
            ("erase".into(), old, 0, 262_144),
            ("ec".into(), old, 0, 2048),
        ]
    );
    println!(
        "LAB one LEB change: vid peb {new}, data peb {new} 4096 B, erase peb {old}, ec peb {old}"
    );
    let header = nand::vid(&nand::raw_mtd(), new).unwrap();
    assert_eq!((header.copy_flag, header.data_size), (1, 4096));
    assert_eq!(header.data_crc, !bootctl::crc::crc32(&two));
    assert_eq!(raw_copies(), [two.clone(), one.clone()]);

    vol.close();
    nand::ctl("logreset");
    let file = nand::open_volume(true).unwrap();
    nand::start_change(&file, 0, 4096).unwrap();
    let busy = nand::open_volume(false).unwrap_err();
    assert_eq!(busy.raw_os_error(), Some(libc::EBUSY));
    drop(file);
    let file = nand::open_volume(true).unwrap();
    nand::start_change(&file, 0, 4096).unwrap();
    assert_eq!((&file).write(&one[..2048]).unwrap(), 2048);
    drop(file);
    let file = nand::open_volume(true).unwrap();
    for (lnum, bytes) in [(-1, 4096), (20, 4096), (0, -1), (0, 258_049)] {
        let e = nand::start_change(&file, lnum, bytes).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(libc::EINVAL), "{lnum} {bytes}");
    }
    drop(file);
    let file = nand::open_volume(false).unwrap();
    let e = nand::start_change(&file, 0, 4096).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::EROFS));
    drop(file);
    nand::settle();
    assert_eq!(nand::status("log"), 0);
    assert_eq!(raw_copies(), [two.clone(), one.clone()]);

    let old = nand::peb_of(0);
    nand::ctl("arm park vid 1 none 1");
    let file = nand::open_volume(true).unwrap();
    nand::start_change(&file, 0, 4096).unwrap();
    let writer = std::thread::spawn(move || (&file).write(&[PAD_BYTE; LEB_SIZE]).unwrap());
    nand::wait_for("the parked VID header", || nand::status("parked") == 1);
    nand::wait_for("the erase of the old copy", || {
        ops().contains(&("erase".into(), old, 0, 262_144))
    });
    let raw = nand::raw_mtd();
    let copies = (0..nand::PEBS)
        .filter_map(|peb| nand::vid(&raw, peb))
        .filter(|v| (v.volume, v.lnum) == (11, 0))
        .count();
    assert_eq!(copies, 0, "a copy survived");
    println!("LAB all-0xff data: old PEB {old} erased before the new VID header was written");
    nand::ctl("release");
    assert_eq!(writer.join().unwrap(), LEB_SIZE);
    nand::settle();
    vol.reopen();
    vol.set([&one, &one]);
    nand::ctl("logreset");
    assert_eq!(vol.change(0, &[PAD_BYTE; LEB_SIZE]), Err(IoError::Write));
    assert_eq!(nand::status("log"), 0);
    vol.finish();
    "sequence=vid,data,erase,ec blank_write_not_atomic=true".into()
}

fn store() -> String {
    let mut vol = Volume::fresh();
    let enc = record(1, Slot::A, [build(1), build(2)]).encode().unwrap();
    vol.set([&enc, &enc]);
    nand::ctl("logreset");
    for lnum in [2, 3, 5, 19, 20, usize::MAX] {
        assert_eq!(
            vol.store.as_mut().unwrap().change(lnum, &enc),
            Err(IoError::Write)
        );
        assert_eq!(vol.store.as_mut().unwrap().read(lnum), Err(IoError::Read));
    }
    for len in [0, 64, LEB_SIZE - 1, LEB_SIZE + 1, VOLUME_LEB_BYTES] {
        assert_eq!(vol.change(0, &vec![0; len]), Err(IoError::Write));
    }
    nand::settle();
    assert_eq!(nand::status("log"), 0);
    assert!(!vol.needs_restart());
    assert_eq!(vol.read(0).unwrap(), enc);
    let e = nand::detach_from(0).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::EBUSY));
    vol.audit();

    let data_page = nand::peb_of(0);
    nand::ctl(&format!("mark {} 1 127", data_page + 13));
    vol.reattach();
    assert_eq!(vol.read(0), Err(IoError::Read));
    let boot = info(Slot::A, BootReason::Normal, 1);
    let report = txn::repair(&mut vol, &boot).unwrap();
    assert!(
        matches!(report, RepairReport::Repaired { lnum: 0, .. }),
        "{report:?}"
    );
    vol.reattach();
    assert_eq!(raw_copies(), [enc.to_vec(), enc.to_vec()]);

    let weak = nand::peb_of(1);
    nand::ctl(&format!("mark {} 1 20", weak + 13));
    assert_eq!(vol.read(1).unwrap(), enc);
    nand::wait_for("the scrub", || nand::peb_of(1) != weak);
    nand::settle();
    vol.reattach();
    assert_eq!(raw_copies(), [enc.to_vec(), enc.to_vec()]);
    vol.finish();
    format!("lebs={VOLUME_LEBS} uncorrectable_copy_repaired=1 weak_copy_scrubbed=1")
}

fn reference() -> String {
    let mut vol = Volume::fresh();
    let unsigned = Content::Image {
        build: [0; 8],
        healthy: true,
    };
    for (seq, slot, want) in [
        (
            7u32,
            Slot::A,
            "4b7f75dc91ac15f2c35fd24acbe35925f47b1843abb55f39ad628b391ec724c2",
        ),
        (
            6,
            Slot::B,
            "20445d861f94ebf751177125fd1e3dcb896bb2e9062c975c8c8ff31503aaaf88",
        ),
    ] {
        let mut leb = vec![0u8; 60];
        leb[..4].copy_from_slice(&0x5242_444fu32.to_le_bytes());
        leb[4..6].copy_from_slice(&1u16.to_le_bytes());
        leb[6..8].copy_from_slice(&64u16.to_le_bytes());
        leb[8..12].copy_from_slice(&seq.to_le_bytes());
        leb[12..15].copy_from_slice(&[slot.index(), 7, 3]);
        let crc = bootctl::crc::crc32(&leb);
        leb.extend_from_slice(&crc.to_le_bytes());
        leb.resize(LEB_SIZE, PAD_BYTE);
        vol.set([&leb, &leb]);
        vol.reattach();
        let mut hash = Sha256::new();
        hash.update(nand::read_leb(0));
        hash.update(nand::read_leb(1));
        assert_eq!(hex(&hash.finalize()), want);
        let b = boot_copies(0);
        assert_eq!((b.slot, b.seq, b.stopped), (slot.index(), seq, false));
        let mut dev = Device::with_store(vol, [unsigned, unsigned]);
        dev.boot(Key::None);
        assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
        assert_final(&mut dev, build(9));
        assert_ne!(dev.running(), slot);
        vol = dev.store;
        vol.audit();
    }
    vol.finish();
    "images=2 updated_from_them=2".into()
}

fn concurrency() -> String {
    let mut vol = Volume::fresh();
    let enc = record(1, Slot::A, [build(1), build(2)]).encode().unwrap();
    let two = record(2, Slot::A, [build(1), build(2)]).encode().unwrap();
    vol.set([&enc, &enc]);
    nand::ctl("logreset");
    assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
    let reader = nand::open_volume(false).unwrap();
    assert_eq!(vol.change(0, &two), Err(IoError::Write));
    assert_eq!(vol.change(0, &two), Err(IoError::ReadOnly));
    assert_eq!(vol.read(0).unwrap(), enc);
    assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
    drop(reader);
    assert_eq!(vol.change(0, &two), Err(IoError::ReadOnly));
    nand::settle();
    assert_eq!(nand::status("log"), 0);
    vol.reopen();
    vol.change(0, &two).unwrap();
    vol.set([&enc, &enc]);
    vol.close();
    let rounds = 30;
    let mut codes = [0; 5];
    for round in 0..rounds {
        let x = Slot::ALL[round % 2];
        let c = case(Step::Commit, 1, x);
        let old = c.before.encode().unwrap();
        vol.reopen();
        vol.set([&old, &old]);
        vol.close();
        let children = [(); 2].map(|()| process::spawn(2, 1, x));
        for mut child in children {
            let code = child.wait().unwrap().code().unwrap();
            codes[code as usize] += 1;
        }
        nand::settle();
        let new = c.after.encode().unwrap().to_vec();
        assert_eq!(raw_copies(), [new.clone(), new]);
    }
    assert!(codes[0] >= rounds);
    vol.reattach();
    vol.finish();
    format!(
        "races={rounds} committed={} busy={} refused={}",
        codes[0],
        codes[process::BUSY as usize],
        codes[process::REFUSED as usize]
    )
}

fn errors() -> String {
    let mut vol = Volume::fresh();
    vol.quiet = true;
    let mut absorbed = 0;
    let mut reported = 0;
    let mut lost = 0;
    for x in Slot::ALL {
        for (class, torn) in [
            ("vid", "none"),
            ("vid", "part"),
            ("data", "none"),
            ("data", "part"),
            ("data", "parity"),
        ] {
            for (nth, lnum) in [(1, 1), (2, 0)] {
                let mut dev = start(vol, 4, x);
                let boot = dev.boot.unwrap();
                nand::ctl(&format!("arm fail {class} {nth} {torn} 1"));
                txn::begin_update(&mut dev.store, &boot, x.other()).unwrap();
                assert_eq!(nand::status("fired"), 1);
                dev.store.reattach();
                assert_eq!(raw_copy(0), raw_copy(1));
                assert_eq!(dev.newest().unwrap().seq, 5);
                dev.store.audit();
                absorbed += 1;

                let mut dev = start(dev.store, 4, x);
                let boot = dev.boot.unwrap();
                let old = raw_copy(0);
                nand::ctl(&format!("arm fail {class} {nth} {torn} 1000"));
                let error = txn::begin_update(&mut dev.store, &boot, x.other()).unwrap_err();
                assert_eq!(
                    error,
                    TxnError::Io {
                        step: nth - 1,
                        lnum,
                        phase: Phase::Change,
                        error: IoError::Write
                    }
                );
                assert_eq!(dev.store.change(0, &old), Err(IoError::ReadOnly));
                assert!(dev.store.read(0).is_ok() && dev.store.read(1).is_ok());
                let ro = fs::read_to_string("/sys/class/ubi/ubi0/ro_mode").unwrap();
                assert_eq!(ro, "1\n");
                dev.store.close();
                assert!(matches!(UbiStore::open(), Err(UbiError::ReadOnly)));
                dev.store.restart();
                let gone = torn == "parity";
                assert_eq!(try_copy(lnum), (!gone).then(|| old.clone()));
                assert_eq!(raw_copy(1 - lnum) == old, nth == 1);
                lost += u32::from(gone);
                dev.boot(Key::None);
                let boot = dev.boot.unwrap();
                let report = txn::repair(&mut dev.store, &boot).unwrap();
                let repaired = matches!(report, RepairReport::Repaired { .. });
                assert_eq!(repaired, nth == 2 || gone);
                txn::begin_update(&mut dev.store, &boot, x.other()).unwrap();
                assert_eq!(raw_copy(0), raw_copy(1));
                dev.store.audit();
                reported += 1;
                vol = dev.store;
            }
        }
    }
    let mut bad = 0;
    for class in ["erase", "ec"] {
        let mut dev = start(vol, 4, Slot::A);
        let boot = dev.boot.unwrap();
        nand::ctl(&format!("arm fail {class} 1 part 4"));
        txn::begin_update(&mut dev.store, &boot, Slot::B).unwrap();
        nand::settle();
        dev.store.reattach();
        assert_eq!(dev.store.raw(0), dev.store.raw(1));
        assert_eq!(dev.newest().unwrap().seq, 5);
        let count = fs::read_to_string("/sys/class/ubi/ubi0/bad_peb_count").unwrap();
        bad = count.trim().parse().unwrap();
        println!("LAB {class} errors: bad PEBs {bad}");
        dev.store.audit();
        vol = dev.store;
    }
    assert!(bad >= 1);
    vol.finish();
    format!(
        "absorbed_by_ubi={absorbed} reported={reported} one_copy_unreadable={lost} bad_pebs={bad}"
    )
}

fn cuts() -> String {
    let mut vol = Volume::fresh();
    let mut checked = 0;
    let mut new_seen = 0;
    let mut lost = 0;
    for step in STEPS {
        for (seq, x) in [
            (1, Slot::A),
            (1, Slot::B),
            (0x7fff_ffff, Slot::A),
            (0x8000_0000, Slot::B),
            (0xffff_fffe, Slot::A),
            (0xffff_fffe, Slot::B),
        ] {
            let c = case(step, seq, x);
            let old = c.before.encode().unwrap().to_vec();
            let new = c.after.encode().unwrap().to_vec();
            vol.set([&old, &old]);
            apply(step, &mut vol, &c).unwrap();
            assert_eq!(vol.changes, 2);
            vol.reattach();
            assert_eq!(raw_copies(), [new.clone(), new.clone()]);
            for nth in 1..=2 {
                for (class, torn) in FLASH_FAULTS {
                    vol.set([&old, &old]);
                    nand::ctl(&format!("arm cut {class} {nth} {torn} 1"));
                    apply(step, &mut vol, &c).unwrap_err();
                    assert!(nand::dead(), "{step:?} {nth} {class} {torn}");
                    vol.reattach();
                    let copies = expected(nth, class, torn);
                    let done1 = copies[1] == Some(true);
                    let raw = try_copies();
                    let what = format!("{step:?} {seq:#x} {x} change {nth} {class} {torn}");
                    let want = copies.map(|c| c.map(|is_new| if is_new { &new } else { &old }));
                    assert!([0, 1].map(|l: usize| raw[l].as_ref()) == want, "{what}");
                    lost += u32::from(copies.contains(&None));
                    let expect = if done1 { &c.after } else { &c.before };
                    for reg in [0, 0xc000, 0xe000] {
                        let b = boot_copies(reg);
                        assert!(!b.trial && !b.stopped);
                        assert_eq!((b.slot, b.seq), (expect.active.index(), expect.seq));
                    }
                    if matches!(step, Step::Commit) {
                        let b = boot_copies(if x == Slot::A { 0xb300 } else { 0xa300 });
                        assert_eq!(b.slot, expect.active.index());
                        assert!(!b.trial);
                    }
                    vol.audit();
                    checked += 1;
                    new_seen += u32::from(done1);
                }
            }
        }
    }
    vol.finish();
    format!("emulated_cuts={checked} booted_new={new_seen} one_copy_unreadable={lost}")
}

fn unreadable() -> String {
    let mut vol = Volume::fresh();
    let mut runs = 0;
    let mut again = 0;
    for x in Slot::ALL {
        for nth in [1, 2] {
            for (class, torn) in FLASH_FAULTS {
                let mut dev = start(vol, 4, x);
                let boot = dev.boot.unwrap();
                nand::ctl(&format!("arm cut data {nth} parity 1"));
                txn::begin_update(&mut dev.store, &boot, x.other()).unwrap_err();
                dev.power_cut();
                let lnum = 2 - nth;
                assert_eq!(try_copy(lnum), None);
                let good = raw_copy(1 - lnum);
                dev.boot(Key::None);
                let boot = dev.boot.unwrap();
                nand::ctl(&format!("arm cut {class} 1 {torn} 1"));
                let cut = txn::repair(&mut dev.store, &boot);
                assert!(nand::dead() && cut.is_err(), "{class} {torn}");
                dev.power_cut();
                assert_eq!(raw_copy(1 - lnum), good);
                let copy = try_copy(lnum);
                assert_eq!(copy.is_some(), landed(class, torn), "{class} {torn}");
                again += u32::from(copy.is_none());
                let b = boot_copies(0);
                let rec = record::parse(&good).unwrap();
                assert_eq!((b.slot, b.seq), (rec.active.index(), rec.seq));
                dev.boot(Key::None);
                let boot = dev.boot.unwrap();
                txn::repair(&mut dev.store, &boot).unwrap();
                dev.store.reattach();
                assert_eq!(raw_copies(), [good.clone(), good]);
                dev.store.audit();
                vol = dev.store;
                runs += 1;
            }
        }
    }
    vol.finish();
    format!("cuts_during_the_repair={runs} still_unreadable={again}")
}

fn updates() -> String {
    let mut vol = Volume::fresh();
    let (mut runs, mut interrupted, mut reads, mut absorbed) = (0, 0, 0, 0);
    for (seq, active) in [(1, Slot::A), (0xffff_fffd, Slot::B)] {
        let mut dev = start(vol, seq, active);
        assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
        assert_eq!(dev.running(), active.other());
        let changes = dev.store.changes;
        let read_ops = dev.store.reads.clone();
        println!(
            "LAB update from {active} seq {seq:#x}: changes {changes}, reads {}",
            read_ops.len()
        );
        assert_final(&mut dev, build(9));
        vol = dev.store;
        for nth in 1..=changes {
            for (class, torn) in FLASH_FAULTS {
                for crash in [false, true] {
                    let mut dev = start(vol, seq, active);
                    nand::ctl(&format!("arm cut {class} {nth} {torn} 1"));
                    let result = drive(&mut dev, &mut plan(true));
                    assert!(matches!(result, Err(Interrupted)), "{nth} {class} {torn}");
                    recover(&mut dev, crash);
                    vol = dev.store;
                    runs += 1;
                    interrupted += 1;
                }
            }
            vol.quiet = true;
            for class in ["vid", "data"] {
                let mut dev = start(vol, seq, active);
                nand::ctl(&format!("arm fail {class} {nth} part 4"));
                assert_eq!(drive(&mut dev, &mut plan(true)).unwrap(), Outcome::Updated);
                assert_final(&mut dev, build(9));
                dev.store.audit();
                vol = dev.store;
                runs += 1;
            }
            vol.quiet = false;
        }
        for at in read_ops {
            for (mode, count) in [("ecc", 1), ("ecc", 1000), ("fail", 1000), ("cut", 1)] {
                let mut dev = start(vol, seq, active);
                dev.store.read_fault = Some(ReadFault { at, mode, count });
                let before = dev.store.read_faults_fired;
                match drive(&mut dev, &mut plan(true)) {
                    Ok(outcome) => {
                        assert_eq!(outcome, Outcome::Updated);
                        assert_ne!(mode, "cut");
                        assert_final(&mut dev, build(9));
                        dev.store.audit();
                    }
                    Err(Interrupted) => {
                        assert_eq!(mode, "cut");
                        interrupted += 1;
                        recover(&mut dev, false);
                    }
                }
                assert!(dev.store.read_faults_fired > before, "read {at} {mode}");
                absorbed += u32::from(count == 1 && mode == "ecc");
                vol = dev.store;
                runs += 1;
                reads += 1;
            }
        }
    }
    let reattached = vol.reattached;
    vol.finish();
    format!(
        "runs={runs} emulated_cuts={interrupted} read_faults={reads} retried_by_ubi={absorbed} reattached={reattached}"
    )
}

fn recover(dev: &mut Device<Volume>, crash: bool) {
    if crash {
        dev.crash();
    } else {
        dev.power_cut();
    }
    dev.boot(Key::None);
    let mut retry = plan(true);
    retry.retry_failed_trial = true;
    assert_eq!(drive(dev, &mut retry).unwrap(), Outcome::Updated);
    assert_final(dev, build(9));
    dev.store.audit();
}

fn pairs() -> String {
    let mut copies: Vec<Vec<u8>> = vec![vec![PAD_BYTE; LEB_SIZE], vec![0; LEB_SIZE]];
    for (seq, active) in [
        (1, Slot::A),
        (2, Slot::B),
        (0x8000_0000, Slot::A),
        (0x8000_0001, Slot::B),
        (0xffff_fffe, Slot::B),
        (1, Slot::B),
    ] {
        let enc = record(seq, active, [build(1), build(2)]).encode().unwrap();
        copies.push(enc.to_vec());
    }
    let mut bad_crc = copies[2].clone();
    bad_crc[60] ^= 1;
    copies.push(bad_crc);
    let mut vol = Volume::fresh();
    let (mut tried, mut repaired, mut none) = (0, 0, 0);
    for c0 in &copies {
        for c1 in &copies {
            vol.set([c0, c1]);
            vol.reattach();
            assert_eq!(raw_copies(), [c0.clone(), c1.clone()]);
            tried += 1;
            let b = boot_copies(0);
            if b.copy < 0 {
                assert!(record::parse(c0).is_err() && record::parse(c1).is_err());
                let boot = info(Slot::A, BootReason::NoRecord, 0);
                assert!(matches!(
                    txn::repair(&mut vol, &boot),
                    Err(TxnError::Refused(txn::Refusal::NoValidRecord))
                ));
                none += 1;
                continue;
            }
            let mut dev = Device::with_store(vol, [healthy(1), healthy(2)]);
            dev.boot(Key::None);
            let boot = dev.boot.unwrap();
            assert_eq!((boot.slot.index(), boot.record_seq), (b.slot, b.seq));
            let report = txn::repair(&mut dev.store, &boot).unwrap();
            repaired += u32::from(matches!(report, RepairReport::Repaired { .. }));
            dev.store.reattach();
            let want = [c0, c1][b.copy as usize].clone();
            assert_eq!(raw_copies(), [want.clone(), want]);
            let again = dev.c_boot(Key::None);
            assert_eq!((again.slot, again.seq), (b.slot, b.seq));
            vol = dev.store;
            vol.audit();
        }
    }
    vol.finish();
    format!("pairs={tried} repaired={repaired} without_a_record={none}")
}

fn rollback() -> String {
    let mut vol = Volume::fresh();
    let mut runs = 0;
    for x in Slot::ALL {
        for seq in [5, 0xffff_fffd, 0xffff_fffe] {
            let mut dev = start(vol, seq, x);
            assert_eq!(
                drive(&mut dev, &mut plan(false)).unwrap(),
                Outcome::TrialFailed
            );
            assert_eq!(dev.boot.unwrap().reason, BootReason::TrialFailed);
            assert_eq!(dev.running(), x);
            dev.store.reattach();
            let raw = raw_copies();
            assert_eq!(raw[0], raw[1]);
            let rec = record::parse(&raw[0]).unwrap();
            assert_eq!(rec.active, x);
            assert!(!rec.is_bootable(x.other()));
            vol = dev.store;
            vol.audit();
            runs += 1;
        }
    }
    vol.finish();
    format!("runs={runs}")
}

fn kill() -> String {
    let mut vol = Volume::fresh();
    let (mut kills, mut between, mut every) = (0, 0, 0);
    let mut seen = [0; 3];
    for (n, step) in STEPS.into_iter().enumerate() {
        for x in Slot::ALL {
            let c = case(step, 1, x);
            let old = c.before.encode().unwrap().to_vec();
            let new = c.after.encode().unwrap().to_vec();
            vol.reopen();
            vol.set([&old, &old]);
            vol.close();
            let Traced::Finished(0, stops) = process::trace(n, 1, x, None) else {
                panic!("{step:?} did not finish");
            };
            nand::settle();
            assert_eq!(raw_copies(), [new.clone(), new.clone()]);
            let volume_call = |nr| [process::IOCTL, process::PREAD, process::WRITE].contains(&nr);
            let count = |nr| stops.iter().filter(|s| s.entry && s.nr == nr).count();
            assert_eq!((count(process::IOCTL), count(process::WRITE)), (2, 2));
            let all = matches!(step, Step::Commit) && x == Slot::A;
            for (at, stop) in stops.iter().enumerate() {
                if !all && !volume_call(stop.nr) {
                    continue;
                }
                vol.reopen();
                vol.set([&old, &old]);
                vol.close();
                let Traced::Killed(path) = process::trace(n, 1, x, Some(at)) else {
                    panic!("{step:?} finished before stop {at}");
                };
                assert_eq!(path, stops[..=at], "another path at stop {at}");
                let done = |nr, entry| {
                    path.iter()
                        .filter(|s| s.nr == nr && s.entry == entry)
                        .count()
                };
                let written = done(process::WRITE, false);
                let want = [
                    if written == 2 { &new } else { &old },
                    if written >= 1 { &new } else { &old },
                ];
                nand::settle();
                let live = raw_copies();
                assert_eq!([&live[0], &live[1]], want, "{step:?} stop {at} {stop:?}");
                vol.reattach();
                let again = raw_copies();
                assert_eq!([&again[0], &again[1]], want, "{step:?} stop {at} {stop:?}");
                let expect = if written >= 1 { &c.after } else { &c.before };
                let b = boot_copies(0);
                assert_eq!((b.slot, b.seq), (expect.active.index(), expect.seq));
                vol.audit();
                vol.close();
                kills += 1;
                seen[written] += 1;
                every += u32::from(!volume_call(stop.nr));
                between += u32::from(done(process::IOCTL, false) > written);
            }
        }
    }
    vol.reopen();
    vol.finish();
    format!(
        "process_kills={kills} outside_volume_calls={every} between_ioctl_and_write={between} with_0_1_2_copies_written={seen:?}"
    )
}

fn parked() -> String {
    let mut vol = Volume::fresh();
    let mut kills = 0;
    for (n, step) in STEPS.into_iter().enumerate() {
        for x in Slot::ALL {
            let c = case(step, 1, x);
            let old = c.before.encode().unwrap().to_vec();
            let new = c.after.encode().unwrap().to_vec();
            for class in ["vid", "data"] {
                for nth in [1, 2] {
                    vol.reopen();
                    vol.set([&old, &old]);
                    vol.close();
                    nand::ctl(&format!("arm park {class} {nth} none 1"));
                    let mut child = process::spawn(n, 1, x);
                    nand::wait_for("the parked write", || nand::status("parked") == 1);
                    assert!(matches!(UbiStore::open(), Err(UbiError::Busy)));
                    process::kill(child.id() as i32);
                    assert!(child.try_wait().unwrap().is_none(), "died inside the write");
                    nand::ctl("release");
                    let status = child.wait().unwrap();
                    assert_eq!(
                        std::os::unix::process::ExitStatusExt::signal(&status),
                        Some(libc::SIGKILL)
                    );
                    nand::settle();
                    vol.reattach();
                    let raw = raw_copies();
                    assert_eq!(raw[1], new);
                    assert_eq!(raw[0] == new, nth == 2);
                    let b = boot_copies(0);
                    assert_eq!((b.slot, b.seq), (c.after.active.index(), c.after.seq));
                    vol.audit();
                    vol.close();
                    kills += 1;
                }
            }
        }
    }
    vol.reopen();
    vol.finish();
    format!("process_kills={kills} change_completed_by_the_kernel={kills}")
}
