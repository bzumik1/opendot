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

fn attribute(dir: &Path, name: &str) -> Result<String, UbiError> {
    let path = dir.join(name);
    let text = fs::read_to_string(&path).map_err(|error| UbiError::Unreadable {
        path: path.clone(),
        error,
    })?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

fn expect(dir: &Path, name: &str, want: &str) -> Result<(), UbiError> {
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

    fn check_attributes(self, class: &Path) -> Result<(), UbiError> {
        self.attributes_for_update(class, false)
    }

    fn attributes_for_update(self, class: &Path, retry: bool) -> Result<(), UbiError> {
        let volume = class.join(format!("ubi0_{}", self.id()));
        let (prefix, lebs) = if self.system {
            ("system", 508)
        } else {
            ("boot", 53)
        };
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
        crate::require_lab().map_err(std::io::Error::other)?;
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

#[cfg(feature = "cannoli-read-only")]
pub(super) fn cannoli(compatible: &Path, ubi: &Path, mtd: &Path) -> Result<Target, UbiError> {
    let board = fs::read(compatible).map_err(|error| UbiError::Unreadable {
        path: compatible.to_owned(),
        error,
    })?;
    if board != b"amazon,cannoli\0mediatek,mt8519\0" {
        return Err(UbiError::Unclear(compatible.to_owned()));
    }
    let device = ubi.join("ubi0");
    expect(&device, "mtd_num", "7")?;
    let partition = mtd.join("mtd7");
    expect(&partition, "offset", &0x0034_0000_u32.to_string())?;
    expect(&partition, "flags", "0x0")?;
    expect(&device, "ro_mode", "1")?;
    let target = identify_partition(ubi, &partition)?;
    if !target.read_only || target.major == 0 {
        return Err(UbiError::Unclear(device));
    }
    expect(&device, "dev", &format!("{}:0", target.major))?;
    expect(&ubi.join("ubi0_11"), "dev", &format!("{}:12", target.major))?;
    Ok(target)
}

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
        for (slot, id, label, dev, lebs, bytes) in [
            (Slot::A, 7, "boot_a", "245:8", "53", "13676544"),
            (Slot::B, 8, "boot_b", "245:9", "53", "13676544"),
            (Slot::A, 9, "system_a", "245:10", "508", "131088384"),
            (Slot::B, 10, "system_b", "245:11", "508", "131088384"),
        ] {
            let volume = if id < 9 {
                SlotVolume::boot
            } else {
                SlotVolume::system
            };
            let boot = volume(slot, 245);
            let dir = class.join(format!("ubi0_{id}"));
            fs::create_dir_all(&dir).unwrap();
            let fields = [
                ("name", label, "uboot_a"),
                ("type", "dynamic", "static"),
                ("reserved_ebs", lebs, "52"),
                ("usable_eb_size", "258048", "262144"),
                ("data_bytes", bytes, "13676543"),
                ("alignment", "1", "2"),
                ("upd_marker", "0", "1"),
                ("corrupted", "0", "1"),
                ("dev", dev, "245:12"),
            ];
            for (field, value, _) in fields {
                fs::write(dir.join(field), format!("{value}\n")).unwrap();
            }
            boot.check_attributes(&class).unwrap();
            assert!(volume(slot, 246).check_attributes(&class).is_err());
            for (field, value, wrong) in fields {
                let path = dir.join(field);
                fs::remove_file(&path).unwrap();
                assert!(boot.check_attributes(&class).is_err(), "{label}/{field}");
                fs::write(&path, wrong).unwrap();
                assert!(boot.check_attributes(&class).is_err(), "{label}/{field}");
                assert_eq!(
                    boot.attributes_for_update(&class, true).is_ok(),
                    field == "upd_marker",
                    "{label}/{field}"
                );
                if field == "upd_marker" {
                    for malformed in ["", "01", "2", "1\n\n"] {
                        fs::write(&path, malformed).unwrap();
                        assert!(boot.attributes_for_update(&class, true).is_err());
                    }
                }
                fs::write(&path, value).unwrap();
                boot.check_attributes(&class).unwrap();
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
