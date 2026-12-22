use std::fs;
use std::path::{Path, PathBuf};

use super::{CANNOLI_COMPATIBLE, CANNOLI_VOLUMES, Target, cannoli_writable};
use crate::UbiError;

const GOOD: Target = Target {
    major: 245,
    minor: 12,
    read_only: false,
};

fn put(root: &Path, path: &str, value: &str) {
    fs::write(root.join(path), format!("{value}\n")).unwrap();
}

fn board(name: &str) -> PathBuf {
    let root = super::tests::tree(&format!("writable-{name}"));
    fs::write(root.join("compatible"), CANNOLI_COMPATIBLE).unwrap();
    for (path, value) in [
        ("mtd/mtd7/flags", "0x400"),
        ("mtd/mtd7/offset", "3407872"),
        ("ubi/ubi0/dev", "245:0"),
    ] {
        put(&root, path, value);
    }
    for (id, (name, lebs)) in CANNOLI_VOLUMES.iter().enumerate() {
        let dir = root.join(format!("ubi/ubi0_{id}"));
        fs::create_dir_all(&dir).unwrap();
        for (field, value) in [
            ("name", name.to_string()),
            ("type", "dynamic".into()),
            ("reserved_ebs", lebs.to_string()),
            ("usable_eb_size", "258048".into()),
            ("data_bytes", (lebs * 258_048).to_string()),
            ("alignment", "1".into()),
            ("corrupted", "0".into()),
            ("dev", format!("245:{}", id + 1)),
        ] {
            fs::write(dir.join(field), format!("{value}\n")).unwrap();
        }
    }
    root
}

fn look(root: &Path) -> Result<Target, UbiError> {
    cannoli_writable(
        &root.join("compatible"),
        &root.join("ubi"),
        &root.join("mtd"),
    )
}

fn rejects(name: &str, path: &str, wrong: &[&str]) {
    let root = board(name);
    let good = fs::read(root.join(path)).unwrap();
    assert_eq!(look(&root).unwrap(), GOOD);
    for value in wrong {
        put(&root, path, value);
        assert!(look(&root).is_err(), "{path} = {value:?}");
        fs::write(root.join(path), &good).unwrap();
        assert_eq!(look(&root).unwrap(), GOOD);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_exact_writable_board_is_accepted() {
    let root = board("good");
    assert_eq!(look(&root).unwrap(), GOOD);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_volume_table_matches_the_partition_layout() {
    let total: u32 = CANNOLI_VOLUMES.iter().map(|(_, lebs)| lebs).sum();
    assert_eq!(
        total,
        4 + 4 + 3 + 3 + 1 + 20 + 1 + 53 * 2 + 508 * 2 + 20 + 791 + 4 + 10
    );
    assert_eq!(CANNOLI_VOLUMES[11], ("cache", 20));
}

#[test]
fn another_board_is_refused() {
    let root = board("board");
    let file = root.join("compatible");
    for bytes in [
        &b"linux,dummy-virt\0"[..],
        b"amazon,cannoli\0",
        b"amazon,cannoli\0mediatek,mt8519",
        b"amazon,cannoli\0mediatek,mt8519\0linux,dummy-virt\0",
        b"",
    ] {
        fs::write(&file, bytes).unwrap();
        assert!(look(&root).is_err(), "{}", bytes.escape_ascii());
    }
    fs::remove_file(&file).unwrap();
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_partition_must_be_the_writable_one_at_the_known_place() {
    rejects(
        "flags",
        "mtd/mtd7/flags",
        &["0x0", "0x400 ", "0x401", "0xc00", "400", "0x4000", "0X400"],
    );
    rejects(
        "offset",
        "mtd/mtd7/offset",
        &["0", "3407871", "3407873", "3145728"],
    );
    rejects(
        "size",
        "mtd/mtd7/size",
        &["531365887", "531365889", "0", "262144"],
    );
    rejects("erase", "mtd/mtd7/erasesize", &["131072", "524288"]);
    rejects("write", "mtd/mtd7/writesize", &["2048", "8192"]);
    rejects("name", "mtd/mtd7/name", &["ubi1", "UBI0", "ubi0 "]);
    rejects("type", "mtd/mtd7/type", &["nor", "ubi"]);
    rejects("ro", "ubi/ubi0/ro_mode", &["1", "2", "00", "Y"]);
    rejects("mtd-num", "ubi/ubi0/mtd_num", &["6", "8", "07", "0"]);
    rejects("count", "ubi/ubi0/volumes_count", &["16", "18", "170", "0"]);
    rejects("ubi-dev", "ubi/ubi0/dev", &["246:0", "0:0", "245:1", "245"]);
    rejects("leb", "ubi/ubi0/eraseblock_size", &["262144", "253952"]);
    rejects("io", "ubi/ubi0/min_io_size", &["2048", "512"]);
}

#[test]
fn a_wrong_mtd_index_is_refused_even_if_that_directory_looks_right() {
    let root = board("index");
    let copy = root.join("mtd/mtd6");
    fs::create_dir(&copy).unwrap();
    for entry in fs::read_dir(root.join("mtd/mtd7")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
    }
    put(&root, "ubi/ubi0/mtd_num", "6");
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_volume_count_or_listing_that_differs_is_refused() {
    let root = board("count");
    fs::remove_dir_all(root.join("ubi/ubi0_16")).unwrap();
    assert!(look(&root).is_err());
    put(&root, "ubi/ubi0/volumes_count", "16");
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();

    let root = board("extra");
    for extra in ["ubi0_17", "ubi0_99", "ubi0_016", "ubi0_x", "ubi0_"] {
        let dir = root.join("ubi").join(extra);
        fs::create_dir(&dir).unwrap();
        assert!(look(&root).is_err(), "{extra}");
        fs::remove_dir(&dir).unwrap();
        assert_eq!(look(&root).unwrap(), GOOD);
    }
    put(&root, "ubi/ubi0/volumes_count", "18");
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_volume_attribute_is_checked_for_every_volume() {
    let root = board("volumes");
    let ids = 0..CANNOLI_VOLUMES.len();
    for id in ids {
        let (name, lebs) = CANNOLI_VOLUMES[id];
        let other = CANNOLI_VOLUMES[(id + 1) % 17].0;
        let wrong_lebs = (lebs + 1).to_string();
        let wrong_bytes = ((lebs + 1) * 258_048).to_string();
        let wrong_dev = format!("245:{}", id + 2);
        let same_major_wrong = format!("246:{}", id + 1);
        let cases: [(&str, &[&str]); 8] = [
            ("name", &[other, "", "x", &format!("{name}2")]),
            ("type", &["static", "Dynamic", ""]),
            ("reserved_ebs", &[wrong_lebs.as_str(), "0"]),
            ("usable_eb_size", &["262144", "253952"]),
            ("data_bytes", &[wrong_bytes.as_str(), "0"]),
            ("alignment", &["2", "0"]),
            ("corrupted", &["1", "2"]),
            (
                "dev",
                &[
                    wrong_dev.as_str(),
                    same_major_wrong.as_str(),
                    "245:0",
                    "245",
                ],
            ),
        ];
        for (field, wrong) in cases {
            let path = format!("ubi/ubi0_{id}/{field}");
            let good = fs::read(root.join(&path)).unwrap();
            for value in wrong {
                put(&root, &path, value);
                assert!(look(&root).is_err(), "{path} = {value:?}");
            }
            fs::remove_file(root.join(&path)).unwrap();
            assert!(look(&root).is_err(), "{path} missing");
            fs::write(root.join(&path), good).unwrap();
            assert_eq!(look(&root).unwrap(), GOOD);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn swapped_names_are_refused() {
    let root = board("swap");
    for (a, b) in [(7, 8), (9, 10), (0, 1), (11, 12), (5, 6)] {
        let (na, nb) = (CANNOLI_VOLUMES[a].0, CANNOLI_VOLUMES[b].0);
        put(&root, &format!("ubi/ubi0_{a}/name"), nb);
        put(&root, &format!("ubi/ubi0_{b}/name"), na);
        assert!(look(&root).is_err(), "{na} {nb}");
        put(&root, &format!("ubi/ubi0_{a}/name"), na);
        put(&root, &format!("ubi/ubi0_{b}/name"), nb);
        assert_eq!(look(&root).unwrap(), GOOD);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_cache_volume_must_be_idle_and_the_others_may_be_updating() {
    let root = board("marker");
    put(&root, "ubi/ubi0_11/upd_marker", "1");
    assert!(look(&root).is_err());
    put(&root, "ubi/ubi0_11/upd_marker", "0");
    assert_eq!(look(&root).unwrap(), GOOD);
    for id in [7, 8, 9, 10] {
        put(&root, &format!("ubi/ubi0_{id}/upd_marker"), "1");
        assert_eq!(look(&root).unwrap(), GOOD);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_read_only_board_is_not_the_writable_one() {
    let root = board("read-only");
    put(&root, "ubi/ubi0/ro_mode", "1");
    put(&root, "mtd/mtd7/flags", "0x0");
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}
