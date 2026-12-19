#![cfg(target_os = "linux")]

#[path = "../../bootctl/tests/common/mod.rs"]
mod common;
#[path = "../../bootctl/tests/device/health.rs"]
mod health;
#[allow(dead_code)]
#[path = "guest/nand.rs"]
mod nand;
#[path = "../../bootctl/tests/device/selection.rs"]
mod selection;
#[allow(dead_code)]
#[path = "guest/volume.rs"]
mod volume;

use std::fs;
use std::path::Path;

use bootctl::record::LEB_SIZE;
use volume::{Volume, raw_copies};

fn require_synthetic_guest() {
    assert_ne!(std::process::id(), 1, "the guest's shell must be its init");
    let compatible = fs::read("/proc/device-tree/compatible").unwrap();
    assert_eq!(compatible, b"linux,dummy-virt\0");
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap();
    let words = |prefix: &str| -> Vec<&str> {
        cmdline
            .split_whitespace()
            .filter(|w| w.starts_with(prefix))
            .collect()
    };
    assert_eq!(words("opendot.health"), ["opendot.health=1"]);
    assert_eq!(words("lab.groups="), ["lab.groups=health"]);
    assert_eq!(words("synthnand.phys="), ["synthnand.phys=0x60000000"]);
    for file in ["/proc/synthnand", "/proc/synthnand_log"] {
        assert!(Path::new(file).is_file(), "no {file}");
    }
    let net = fs::read_to_string("/proc/net/dev").unwrap();
    let devices: Vec<_> = net
        .lines()
        .skip(2)
        .map(|l| l.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(devices, ["lo"]);
}

fn assert_flash_changes(expected: u64) {
    nand::settle();
    let log = nand::log();
    let count = |class: &str| log.iter().filter(|op| op.class == class).count() as u64;
    for class in ["vid", "data", "erase", "ec"] {
        assert_eq!(count(class), expected, "{class}: {log:?}");
    }
    assert_eq!(log.len() as u64, 4 * expected, "{log:?}");
    if expected == 2 {
        for class in ["vid", "data", "erase"] {
            let mut copies: Vec<_> = log
                .iter()
                .filter(|op| op.class == class)
                .map(|op| op.lnum)
                .collect();
            copies.sort_unstable();
            assert_eq!(copies, [0, 1], "{class}: {log:?}");
        }
    }
    for op in log.iter().filter(|op| op.class != "ec") {
        assert!(
            op.volume == i64::from(nand::CACHE) && matches!(op.lnum, 0 | 1),
            "{op:?} is not a record copy"
        );
        if op.class == "data" {
            assert_eq!((op.page, op.len), (1, LEB_SIZE), "{op:?}");
        }
    }
}

pub(crate) fn prepare(initial: &[u8]) -> Volume {
    require_synthetic_guest();
    let mut store = Volume::fresh();
    store.set([initial, initial]);
    nand::settle();
    store.audit();
    assert_eq!(checkpoint(&mut store, 0), [initial, initial]);
    store
}

pub(crate) fn checkpoint(store: &mut Volume, expected_changes: u64) -> [Vec<u8>; 2] {
    assert_eq!(store.changes, expected_changes);
    assert_flash_changes(expected_changes);
    let live = raw_copies();
    store.reattach();
    assert_flash_changes(expected_changes);
    let saved = raw_copies();
    assert!(live == saved, "a record copy changed across the reattach");
    saved
}

pub(crate) fn finish(mut store: Volume) {
    let changes = store.changes;
    checkpoint(&mut store, changes);
    let pages = nand::verify_other_data(true);
    assert_flash_changes(changes);
    store.finish();
    nand::detach();
    assert!(!Path::new("/sys/class/ubi/ubi0").exists());
    println!("LAB nand changes={changes} other_data_pages={pages} detached=yes");
}
