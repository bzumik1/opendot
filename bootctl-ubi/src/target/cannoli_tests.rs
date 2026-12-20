use std::fs;
use std::path::{Path, PathBuf};

use super::{Target, cannoli};
use crate::UbiError;

const COMPATIBLE: &[u8] = b"amazon,cannoli\0mediatek,mt8519\0";

const GOOD: Target = Target {
    major: 245,
    minor: 12,
    read_only: true,
};

const ADDED: [(&str, &str); 4] = [
    ("mtd/mtd7/flags", "0x0"),
    ("mtd/mtd7/offset", "3407872"),
    ("ubi/ubi0/ro_mode", "1"),
    ("ubi/ubi0/dev", "245:0"),
];

const REQUIRED: [&str; 22] = [
    "mtd/mtd7/name",
    "mtd/mtd7/type",
    "mtd/mtd7/size",
    "mtd/mtd7/erasesize",
    "mtd/mtd7/writesize",
    "mtd/mtd7/flags",
    "mtd/mtd7/offset",
    "ubi/ubi0/mtd_num",
    "ubi/ubi0/eraseblock_size",
    "ubi/ubi0/min_io_size",
    "ubi/ubi0/volumes_count",
    "ubi/ubi0/ro_mode",
    "ubi/ubi0/dev",
    "ubi/ubi0_11/name",
    "ubi/ubi0_11/type",
    "ubi/ubi0_11/reserved_ebs",
    "ubi/ubi0_11/usable_eb_size",
    "ubi/ubi0_11/data_bytes",
    "ubi/ubi0_11/alignment",
    "ubi/ubi0_11/upd_marker",
    "ubi/ubi0_11/corrupted",
    "ubi/ubi0_11/dev",
];

fn board(name: &str) -> PathBuf {
    let root = super::tests::tree(&format!("cannoli-{name}"));
    for (path, value) in ADDED {
        put(&root, path, value);
    }
    fs::write(root.join("compatible"), COMPATIBLE).unwrap();
    root
}

fn put(root: &Path, path: &str, value: &str) {
    fs::write(root.join(path), format!("{value}\n")).unwrap();
}

fn look(root: &Path) -> Result<Target, UbiError> {
    cannoli(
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
fn the_read_only_board_is_accepted() {
    let root = board("good");
    assert_eq!(look(&root).unwrap(), GOOD);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_the_exact_compatible_bytes_are_accepted() {
    let root = board("compatible");
    let file = root.join("compatible");
    let wrong: [&[u8]; 14] = [
        b"",
        b"\0",
        b"linux,dummy-virt\0",
        b"amazon,cannoli\0",
        b"mediatek,mt8519\0",
        b"mediatek,mt8519\0amazon,cannoli\0",
        b"amazon,cannoli\0mediatek,mt8519",
        b"amazon,cannoli\0mediatek,mt8519\0\0",
        b"amazon,cannoli\0mediatek,mt8519\0\n",
        b"amazon,cannoli\0mediatek,mt8519\0linux,dummy-virt\0",
        b"amazon,cannoli\0mediatek,mt8516\0",
        b"amazon,cannoli2\0mediatek,mt8519\0",
        b"Amazon,cannoli\0mediatek,mt8519\0",
        b"amazon,cannoli\xff\0mediatek,mt8519\0",
    ];
    for bytes in wrong {
        fs::write(&file, bytes).unwrap();
        assert!(look(&root).is_err(), "{}", bytes.escape_ascii());
    }
    fs::remove_file(&file).unwrap();
    assert!(look(&root).is_err());
    fs::create_dir(&file).unwrap();
    assert!(look(&root).is_err());
    fs::remove_dir(&file).unwrap();
    fs::write(&file, COMPATIBLE).unwrap();
    assert_eq!(look(&root).unwrap(), GOOD);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_attribute_is_required_and_well_formed() {
    let root = board("attributes");
    for path in REQUIRED {
        let file = root.join(path);
        let good = fs::read_to_string(&file).unwrap();
        let value = good.trim_end();
        fs::remove_file(&file).unwrap();
        assert!(look(&root).is_err(), "{path} is missing");
        for wrong in [
            String::new(),
            "x".into(),
            "-1".into(),
            format!(" {value}"),
            format!("{value} "),
            format!("{value}0"),
            format!("{value}\n"),
            format!("{value}\0"),
        ] {
            put(&root, path, &wrong);
            assert!(look(&root).is_err(), "{path} = {wrong:?}");
        }
        fs::write(&file, b"\xff\n").unwrap();
        assert!(look(&root).is_err(), "{path} is not text");
        fs::write(&file, good).unwrap();
        assert_eq!(look(&root).unwrap(), GOOD);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mtd_flags_must_be_exactly_zero() {
    rejects(
        "flags",
        "mtd/mtd7/flags",
        &[
            "0x400", "0x800", "0xc00", "0x1", "0x2000", "0x00", "0X0", "0", "400",
        ],
    );
}

#[test]
fn mtd_offset_must_be_exact() {
    rejects(
        "offset",
        "mtd/mtd7/offset",
        &[
            "0", "3407871", "3407873", "3145728", "3670016", "03407872", "0x340000",
        ],
    );
}

#[test]
fn a_writable_ubi_device_is_rejected() {
    rejects("writable", "ubi/ubi0/ro_mode", &["0", "2", "01", "Y"]);
}

#[test]
fn the_mtd_index_must_be_seven_even_if_another_index_looks_right() {
    let root = board("index");
    for index in ["0", "6", "8", "70"] {
        let copy = root.join(format!("mtd/mtd{index}"));
        fs::create_dir(&copy).unwrap();
        for entry in fs::read_dir(root.join("mtd/mtd7")).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
        }
        put(&root, "ubi/ubi0/mtd_num", index);
        assert!(look(&root).is_err(), "mtd{index}");
    }
    for text in ["07", "+7", "0x7", "4294967303"] {
        put(&root, "ubi/ubi0/mtd_num", text);
        assert!(look(&root).is_err(), "{text}");
    }
    put(&root, "ubi/ubi0/mtd_num", "7");
    assert_eq!(look(&root).unwrap(), GOOD);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_device_number_must_match_the_cache_volume() {
    rejects(
        "device-dev",
        "ubi/ubi0/dev",
        &[
            "246:0", "244:0", "0:0", "245:1", "245:12", "245", "245:", ":0", "245:0:0", "245-0",
            "0245:0", "245:00",
        ],
    );
    rejects(
        "cache-dev",
        "ubi/ubi0_11/dev",
        &[
            "246:12",
            "244:12",
            "0:12",
            "245:0",
            "245:11",
            "245:13",
            "245",
            "245:",
            ":12",
            "245:12:0",
            "245-12",
            "4294967541:12",
        ],
    );
}

#[test]
fn a_zero_major_is_rejected_even_if_both_numbers_agree() {
    let root = board("zero-major");
    put(&root, "ubi/ubi0/dev", "0:0");
    put(&root, "ubi/ubi0_11/dev", "0:12");
    assert!(look(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}
