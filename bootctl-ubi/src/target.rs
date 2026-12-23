use std::fs;
use std::path::Path;

use bootctl::Slot;
use bootctl::file::{MIN_IO_BYTES, VOLUME_LEB_BYTES, VOLUME_LEBS};

use crate::UbiError;

pub const UBI_CLASS: &str = "/sys/class/ubi";
pub const MTD_CLASS: &str = "/sys/class/mtd";
pub const VOLUME_NODE: &str = "/dev/ubi0_11";

const PEB_BYTES: u64 = 262_144;
const PEBS: u64 = 2027;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub major: u32,
    pub minor: u32,
    pub read_only: bool,
}

pub(crate) fn attribute(dir: &Path, name: &str) -> Result<String, UbiError> {
    let path = dir.join(name);
    let text = fs::read_to_string(&path).map_err(|error| UbiError::Unreadable {
        path: path.clone(),
        error,
    })?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

pub(crate) fn expect(dir: &Path, name: &str, want: &str) -> Result<(), UbiError> {
    let found = attribute(dir, name)?;
    if found == want {
        return Ok(());
    }
    Err(UbiError::Foreign {
        path: dir.join(name),
        found,
        want: want.to_owned(),
    })
}

#[derive(Clone, Copy)]
pub(crate) struct SlotVolume {
    system: bool,
    slot: Slot,
    major: u32,
}

impl SlotVolume {
    pub fn boot(slot: Slot, major: u32) -> Self {
        Self {
            slot,
            major,
            system: false,
        }
    }

    pub fn system(slot: Slot, major: u32) -> Self {
        Self {
            slot,
            major,
            system: true,
        }
    }

    fn id(self) -> u32 {
        (if self.system { 9 } else { 7 }) + u32::from(self.slot.index())
    }

    pub fn lebs(self) -> usize {
        if self.system { 508 } else { 53 }
    }

    fn check_attributes(self, class: &Path) -> Result<(), UbiError> {
        self.attributes_for_update(class, false)
    }

    fn attributes_for_update(self, class: &Path, retry: bool) -> Result<(), UbiError> {
        let volume = class.join(format!("ubi0_{}", self.id()));
        let prefix = if self.system { "system" } else { "boot" };
        let lebs = self.lebs();
        expect(&volume, "name", &format!("{prefix}_{}", self.slot))?;
        expect(&volume, "type", "dynamic")?;
        expect(&volume, "reserved_ebs", &lebs.to_string())?;
        expect(&volume, "usable_eb_size", &VOLUME_LEB_BYTES.to_string())?;
        expect(
            &volume,
            "data_bytes",
            &(lebs * VOLUME_LEB_BYTES).to_string(),
        )?;
        expect(&volume, "alignment", "1")?;
        let marker = attribute(&volume, "upd_marker")?;
        if marker != "0" && !(retry && marker == "1") {
            return Err(UbiError::Unclear(volume.join("upd_marker")));
        }
        expect(&volume, "corrupted", "0")?;
        expect(&volume, "dev", &format!("{}:{}", self.major, self.id() + 1))
    }

    fn node(self) -> String {
        format!("/dev/ubi0_{}", self.id())
    }

    fn validate(self, meta: fs::Metadata) -> std::io::Result<()> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        if !meta.file_type().is_char_device()
            || meta.rdev() != libc::makedev(self.major, self.id() + 1)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "wrong slot volume node",
            ));
        }
        Ok(())
    }

    pub fn check(self) -> std::io::Result<()> {
        self.check_attributes(Path::new(UBI_CLASS))
            .map_err(std::io::Error::other)?;
        self.validate(fs::symlink_metadata(self.node())?)
    }

    pub fn open_for_update(self, retry: bool) -> std::io::Result<fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        crate::require_platform().map_err(std::io::Error::other)?;
        let check = || {
            self.attributes_for_update(Path::new(UBI_CLASS), retry)
                .map_err(std::io::Error::other)?;
            self.validate(fs::symlink_metadata(self.node())?)
        };
        check()?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(self.node())?;
        self.validate(file.metadata()?)?;
        check()?;
        Ok(file)
    }

    pub fn open(self) -> std::io::Result<fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        self.check()?;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(self.node())?;
        self.validate(file.metadata()?)?;
        Ok(file)
    }
}

fn number(text: &str) -> Option<u32> {
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

#[cfg(any(test, not(feature = "cannoli-install")))]
pub fn identify(ubi_class: &Path, mtd_class: &Path) -> Result<Target, UbiError> {
    let device = ubi_class.join("ubi0");
    let mtd_num = attribute(&device, "mtd_num")?;
    let Some(mtd_num) = number(&mtd_num) else {
        return Err(UbiError::Unclear(device.join("mtd_num")));
    };
    identify_partition(ubi_class, &mtd_class.join(format!("mtd{mtd_num}")))
}

fn identify_partition(ubi_class: &Path, mtd: &Path) -> Result<Target, UbiError> {
    let device = ubi_class.join("ubi0");
    let volume = ubi_class.join("ubi0_11");
    expect(mtd, "name", "ubi0")?;
    expect(mtd, "type", "nand")?;
    expect(mtd, "size", &(PEBS * PEB_BYTES).to_string())?;
    expect(mtd, "erasesize", &PEB_BYTES.to_string())?;
    expect(mtd, "writesize", &MIN_IO_BYTES.to_string())?;

    let leb = VOLUME_LEB_BYTES.to_string();
    expect(&device, "eraseblock_size", &leb)?;
    expect(&device, "min_io_size", &MIN_IO_BYTES.to_string())?;
    expect(&device, "volumes_count", "17")?;

    expect(&volume, "name", "cache")?;
    expect(&volume, "type", "dynamic")?;
    expect(&volume, "reserved_ebs", &VOLUME_LEBS.to_string())?;
    expect(&volume, "usable_eb_size", &leb)?;
    let bytes = VOLUME_LEBS * VOLUME_LEB_BYTES;
    expect(&volume, "data_bytes", &bytes.to_string())?;
    expect(&volume, "alignment", "1")?;
    expect(&volume, "upd_marker", "0")?;
    expect(&volume, "corrupted", "0")?;

    let dev = attribute(&volume, "dev")?;
    let Some((Some(major), Some(minor))) = dev
        .split_once(':')
        .map(|(major, minor)| (number(major), number(minor)))
    else {
        return Err(UbiError::Unclear(volume.join("dev")));
    };
    if minor != 12 {
        return Err(UbiError::Foreign {
            path: volume.join("dev"),
            found: dev,
            want: "minor 12".into(),
        });
    }
    let read_only = match attribute(&device, "ro_mode")?.as_str() {
        "0" => false,
        "1" => true,
        _ => return Err(UbiError::Unclear(device.join("ro_mode"))),
    };
    Ok(Target {
        major,
        minor,
        read_only,
    })
}

#[cfg(any(feature = "cannoli-read-only", feature = "cannoli-install"))]
pub(crate) const CANNOLI_COMPATIBLE: &[u8] = b"amazon,cannoli\0mediatek,mt8519\0";

#[cfg(any(feature = "cannoli-read-only", feature = "cannoli-install"))]
fn cannoli_board(
    compatible: &Path,
    ubi: &Path,
    mtd: &Path,
    flags: &str,
    read_only: bool,
) -> Result<Target, UbiError> {
    let board = fs::read(compatible).map_err(|error| UbiError::Unreadable {
        path: compatible.to_owned(),
        error,
    })?;
    if board != std::hint::black_box(CANNOLI_COMPATIBLE) {
        return Err(UbiError::Unclear(compatible.to_owned()));
    }
    let device = ubi.join("ubi0");
    expect(&device, "mtd_num", "7")?;
    let partition = mtd.join("mtd7");
    expect(&partition, "offset", &0x0034_0000_u32.to_string())?;
    expect(&partition, "flags", flags)?;
    expect(&device, "ro_mode", if read_only { "1" } else { "0" })?;
    let target = identify_partition(ubi, &partition)?;
    if target.read_only != read_only || target.major == 0 {
        return Err(UbiError::Unclear(device));
    }
    expect(&device, "dev", &format!("{}:0", target.major))?;
    expect(&ubi.join("ubi0_11"), "dev", &format!("{}:12", target.major))?;
    Ok(target)
}

#[cfg(feature = "cannoli-read-only")]
pub(super) fn cannoli(compatible: &Path, ubi: &Path, mtd: &Path) -> Result<Target, UbiError> {
    cannoli_board(compatible, ubi, mtd, "0x0", true)
}

#[cfg(feature = "cannoli-install")]
const CANNOLI_VOLUMES: [(&str, u32); 17] = [
    ("uboot_a", 4),
    ("uboot_b", 4),
    ("tee1", 3),
    ("tee2", 3),
    ("idme_nand", 1),
    ("persist", 20),
    ("misc", 1),
    ("boot_a", 53),
    ("boot_b", 53),
    ("system_a", 508),
    ("system_b", 508),
    ("cache", 20),
    ("userdata", 791),
    ("mcupm_a", 2),
    ("mcupm_b", 2),
    ("scp_a", 5),
    ("scp_b", 5),
];

#[cfg(feature = "cannoli-install")]
fn cannoli_volumes(ubi: &Path, major: u32) -> Result<(), UbiError> {
    let leb = VOLUME_LEB_BYTES.to_string();
    for (id, (name, lebs)) in CANNOLI_VOLUMES.iter().enumerate() {
        let volume = ubi.join(format!("ubi0_{id}"));
        expect(&volume, "name", name)?;
        expect(&volume, "type", "dynamic")?;
        expect(&volume, "reserved_ebs", &lebs.to_string())?;
        expect(&volume, "usable_eb_size", &leb)?;
        let bytes = *lebs as usize * VOLUME_LEB_BYTES;
        expect(&volume, "data_bytes", &bytes.to_string())?;
        expect(&volume, "alignment", "1")?;
        expect(&volume, "corrupted", "0")?;
        expect(&volume, "dev", &format!("{major}:{}", id + 1))?;
    }
    let listing = |error| UbiError::Unreadable {
        path: ubi.to_owned(),
        error,
    };
    for entry in fs::read_dir(ubi).map_err(listing)? {
        let name = entry.map_err(listing)?.file_name();
        let Some(name) = name.to_str() else {
            return Err(UbiError::Unclear(ubi.to_owned()));
        };
        let Some(rest) = name.strip_prefix("ubi0_") else {
            continue;
        };
        let known = number(rest)
            .is_some_and(|id| id < CANNOLI_VOLUMES.len() as u32 && id.to_string() == rest);
        if !known {
            return Err(UbiError::Unclear(ubi.join(name)));
        }
    }
    Ok(())
}

#[cfg(feature = "cannoli-install")]
pub(crate) fn cannoli_writable(
    compatible: &Path,
    ubi: &Path,
    mtd: &Path,
) -> Result<Target, UbiError> {
    let target = cannoli_board(compatible, ubi, mtd, "0x400", false)?;
    cannoli_volumes(ubi, target.major)?;
    Ok(target)
}

#[cfg(feature = "cannoli-install")]
pub(crate) fn cannoli_volume(
    name: &str,
    major: u32,
    writable: bool,
) -> std::io::Result<(fs::File, usize)> {
    use std::io;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
    let id = CANNOLI_VOLUMES
        .iter()
        .position(|(known, _)| *known == name)
        .ok_or(io::ErrorKind::NotFound)?;
    let class = Path::new(UBI_CLASS).join(format!("ubi0_{id}"));
    let node = format!("/dev/ubi0_{id}");
    let rdev = libc::makedev(major, id as u32 + 1);
    let validate = |meta: fs::Metadata| {
        if !meta.file_type().is_char_device() || meta.rdev() != rdev {
            return Err(io::Error::other(UbiError::WrongNode(node.clone().into())));
        }
        expect(&class, "upd_marker", "0").map_err(io::Error::other)
    };
    validate(fs::symlink_metadata(&node)?)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(writable)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&node)?;
    validate(file.metadata()?)?;
    Ok((file, CANNOLI_VOLUMES[id].1 as usize))
}

#[cfg(all(test, feature = "cannoli-install"))]
mod writable_tests;

#[cfg(all(test, feature = "cannoli-read-only"))]
mod cannoli_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const GOOD: [(&str, &str); 20] = [
        ("mtd/mtd7/name", "ubi0"),
        ("mtd/mtd7/type", "nand"),
        ("mtd/mtd7/size", "531365888"),
        ("mtd/mtd7/erasesize", "262144"),
        ("mtd/mtd7/writesize", "4096"),
        ("ubi/ubi0/mtd_num", "7"),
        ("ubi/ubi0/eraseblock_size", "258048"),
        ("ubi/ubi0/min_io_size", "4096"),
        ("ubi/ubi0/volumes_count", "17"),
        ("ubi/ubi0/ro_mode", "0"),
        ("ubi/ubi0_11/name", "cache"),
        ("ubi/ubi0_11/type", "dynamic"),
        ("ubi/ubi0_11/reserved_ebs", "20"),
        ("ubi/ubi0_11/usable_eb_size", "258048"),
        ("ubi/ubi0_11/data_bytes", "5160960"),
        ("ubi/ubi0_11/alignment", "1"),
        ("ubi/ubi0_11/upd_marker", "0"),
        ("ubi/ubi0_11/corrupted", "0"),
        ("ubi/ubi0_11/dev", "245:12"),
        ("ubi/ubi0_10/name", "system_b"),
    ];

    pub(super) fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bootctl-ubi-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (path, value) in GOOD {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{value}\n")).unwrap();
        }
        root
    }

    fn look(root: &Path) -> Result<Target, UbiError> {
        identify(&root.join("ubi"), &root.join("mtd"))
    }

    #[test]
    fn all_slot_volumes_require_the_exact_slot_geometry_and_health() {
        let root = tree("boot");
        let class = root.join("ubi");
        for (slot, node, label, minor, count) in [
            (Slot::A, "/dev/ubi0_7", "boot_a", 8, 53),
            (Slot::B, "/dev/ubi0_8", "boot_b", 9, 53),
            (Slot::A, "/dev/ubi0_9", "system_a", 10, 508),
            (Slot::B, "/dev/ubi0_10", "system_b", 11, 508),
        ] {
            let dev = format!("245:{minor}");
            let lebs = count.to_string();
            let exact = count * 258_048;
            let bytes = exact.to_string();
            let volume = if label.starts_with("boot_") {
                SlotVolume::boot
            } else {
                SlotVolume::system
            };
            let target = volume(slot, 245);
            assert_eq!(target.node(), node);
            let dir = class.join(node.strip_prefix("/dev/").unwrap());
            fs::create_dir_all(&dir).unwrap();
            let fields = [
                ("name", label),
                ("type", "dynamic"),
                ("reserved_ebs", lebs.as_str()),
                ("usable_eb_size", "258048"),
                ("data_bytes", bytes.as_str()),
                ("alignment", "1"),
                ("corrupted", "0"),
                ("dev", dev.as_str()),
            ];
            let write = |field, value: &str| fs::write(dir.join(field), value).unwrap();
            for (field, value) in fields {
                fs::write(dir.join(field), format!("{value}\n")).unwrap();
            }
            let attempt = |volume: SlotVolume, retry: bool| {
                if retry {
                    volume.attributes_for_update(&class, true)
                } else {
                    volume.check_attributes(&class)
                }
            };

            let marker = dir.join("upd_marker");
            write("upd_marker", "0\n");
            attempt(target, false).unwrap();
            attempt(target, true).unwrap();
            for retry in [false, true] {
                fs::remove_file(&marker).unwrap();
                assert!(
                    matches!(attempt(target, retry), Err(UbiError::Unreadable { path, .. }) if path == marker),
                    "{label} retry={retry}"
                );
                for malformed in ["", "01", "2", "1\n\n"] {
                    write("upd_marker", malformed);
                    assert!(
                        matches!(attempt(target, retry), Err(UbiError::Unclear(path)) if path == marker),
                        "{label} retry={retry} marker {malformed:?}"
                    );
                }
            }
            write("upd_marker", "1\n");
            assert!(matches!(
                attempt(target, false),
                Err(UbiError::Unclear(path)) if path == marker
            ));
            attempt(target, true).unwrap();

            for (retry, state) in [(false, "0\n"), (true, "1\n")] {
                write("upd_marker", state);
                attempt(target, retry).unwrap();

                let foreign_major = attempt(volume(slot, 246), retry);
                assert!(
                    matches!(foreign_major, Err(UbiError::Foreign { path, found, want })
                        if path == dir.join("dev") && found == dev && want == format!("246:{minor}")),
                    "{label} retry={retry} accepted another major"
                );

                for (field, value) in fields {
                    let path = dir.join(field);
                    fs::remove_file(&path).unwrap();
                    assert!(
                        matches!(attempt(target, retry), Err(UbiError::Unreadable { path: failed, .. }) if failed == path),
                        "{label}/{field} retry={retry} accepted a missing attribute"
                    );
                    write(field, value);
                }

                let reject = |field, wrong: &str, expected: &str| {
                    write(field, wrong);
                    assert!(
                        matches!(attempt(target, retry), Err(UbiError::Foreign { path, found, want })
                            if path == dir.join(field) && found == wrong && want == expected),
                        "{label}/{field} retry={retry} accepted {wrong:?} or rejected the wrong attribute"
                    );
                    write(field, expected);
                };
                for (id, name) in [
                    (0, "uboot_a"),
                    (1, "uboot_b"),
                    (2, "tee1"),
                    (3, "tee2"),
                    (4, "idme_nand"),
                    (5, "persist"),
                    (6, "misc"),
                    (7, "boot_a"),
                    (8, "boot_b"),
                    (9, "system_a"),
                    (10, "system_b"),
                    (11, "cache"),
                    (12, "userdata"),
                    (13, "mcupm_a"),
                    (14, "mcupm_b"),
                    (15, "scp_a"),
                    (16, "scp_b"),
                ] {
                    if name != label {
                        reject("name", name, label);
                        reject("dev", &format!("245:{}", id + 1), &dev);
                    }
                }
                let raw_mtd7_name = "ubi0";
                for wrong in [&format!("{label}x"), &format!(" {label}"), raw_mtd7_name] {
                    reject("name", wrong, label);
                }
                for wrong in ["90:0", "90:14", &format!("246:{minor}")] {
                    reject("dev", wrong, &dev);
                }
                for wrong in [
                    1,
                    2,
                    3,
                    4,
                    5,
                    20,
                    791,
                    if count == 53 { 508 } else { 53 },
                    count - 1,
                    count + 1,
                ] {
                    reject("reserved_ebs", &wrong.to_string(), &lebs);
                    reject("data_bytes", &(wrong * 258_048).to_string(), &bytes);
                }
                for wrong in [exact - 1, exact + 1] {
                    reject("data_bytes", &wrong.to_string(), &bytes);
                }
                for (field, wrong, value) in [
                    ("type", "static", "dynamic"),
                    ("usable_eb_size", "258047", "258048"),
                    ("usable_eb_size", "258049", "258048"),
                    ("usable_eb_size", "262144", "258048"),
                    ("alignment", "2", "1"),
                    ("corrupted", "1", "0"),
                ] {
                    reject(field, wrong, value);
                }
                attempt(target, retry).unwrap();
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_attribute_is_required_and_compared() {
        let root = tree("attributes");
        let good = Target {
            major: 245,
            minor: 12,
            read_only: false,
        };
        assert_eq!(look(&root).unwrap(), good);
        for (path, value) in &GOOD[..19] {
            let file = root.join(path);
            fs::remove_file(&file).unwrap();
            assert!(
                matches!(look(&root), Err(UbiError::Unreadable { .. })),
                "{path}"
            );
            for wrong in ["", "x", &format!("{value}0"), &format!(" {value}"), "-1"] {
                fs::write(&file, format!("{wrong}\n")).unwrap();
                assert!(look(&root).is_err(), "{path} = {wrong:?}");
            }
            fs::write(&file, format!("{value}\n")).unwrap();
            assert_eq!(look(&root).unwrap(), good);
        }
        fs::write(root.join("ubi/ubi0/ro_mode"), "1\n").unwrap();
        assert!(look(&root).unwrap().read_only);
        fs::remove_dir_all(&root).unwrap();
    }
}
