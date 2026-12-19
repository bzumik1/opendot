use std::fs;
use std::path::Path;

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

fn number(text: &str) -> Option<u32> {
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

pub fn identify(ubi_class: &Path, mtd_class: &Path) -> Result<Target, UbiError> {
    let device = ubi_class.join("ubi0");
    let volume = ubi_class.join("ubi0_11");
    let mtd_num = attribute(&device, "mtd_num")?;
    let Some(mtd_num) = number(&mtd_num) else {
        return Err(UbiError::Unclear(device.join("mtd_num")));
    };
    let mtd = mtd_class.join(format!("mtd{mtd_num}"));
    expect(&mtd, "name", "ubi0")?;
    expect(&mtd, "type", "nand")?;
    expect(&mtd, "size", &(PEBS * PEB_BYTES).to_string())?;
    expect(&mtd, "erasesize", &PEB_BYTES.to_string())?;
    expect(&mtd, "writesize", &MIN_IO_BYTES.to_string())?;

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

    fn tree(name: &str) -> PathBuf {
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
