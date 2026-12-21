use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use bootctl::file::VOLUME_LEB_BYTES as VOLUME_LEB;
use bootctl::identity::SystemId;
use bootctl::record::{
    FLAG_FALLBACK_ALLOWED, FLAG_SLOT_A_BOOTABLE, MAX_FAIL_DEFAULT, PAD_BYTE, Record, SEQ_FIRST,
};
use bootctl::slot::Slot;
use bootctl::store::COPIES;

use crate::measure;

pub fn image(system: &SystemId) -> Result<Vec<u8>, Box<dyn Error>> {
    if system.build_id() == [0; 8] {
        return Err("the system has no build identity".into());
    }
    let record = Record {
        seq: SEQ_FIRST,
        active: Slot::A,
        flags: FLAG_SLOT_A_BOOTABLE | FLAG_FALLBACK_ALLOWED,
        max_fail: MAX_FAIL_DEFAULT,
        commit_time: 0,
        build_id: [system.build_id(), [0; 8]],
    };
    let copy = record
        .encode()
        .map_err(|e| format!("the record is not valid: {e:?}"))?;
    let mut image = vec![PAD_BYTE; VOLUME_LEB * COPIES];
    for leb in image.chunks_mut(VOLUME_LEB) {
        leb[..copy.len()].copy_from_slice(&copy);
    }
    Ok(image)
}

pub fn write(system: &Path, manifest: &Path, out: &Path) -> Result<SystemId, Box<dyn Error>> {
    let expected = SystemId::from_manifest(&fs::read_to_string(manifest)?)?;
    let mut file = measure::read_only(system)?;
    let (bytes, sha256) = measure::digest(&mut file, expected.bytes.into())?;
    if (bytes, sha256) != (u64::from(expected.bytes), expected.sha256) {
        return Err("the system does not match its manifest".into());
    }
    let image = image(&expected)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)?;
    file.write_all(&image)?;
    file.sync_all()?;
    Ok(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::identity::hex;
    use bootctl::record::{LEB_SIZE, parse};
    use sha2::{Digest, Sha256};

    #[test]
    fn both_copies_commit_slot_a_with_the_flashed_system() {
        let system = SystemId {
            bytes: 4096,
            sha256: [7; 32],
        };
        let image = image(&system).unwrap();
        assert_eq!(image.len(), 516_096);
        for leb in image.chunks(VOLUME_LEB) {
            let record = parse(leb).unwrap();
            assert_eq!(record.active, Slot::A);
            assert_eq!(record.seq, 1);
            assert!(record.is_bootable(Slot::A) && !record.is_bootable(Slot::B));
            assert!(record.fallback_allowed());
            assert_eq!(record.build_id, [[7; 8], [0; 8]]);
            assert!(leb[LEB_SIZE..].iter().all(|b| *b == PAD_BYTE));
        }
    }

    #[test]
    fn a_system_other_than_its_manifest_gives_no_record() {
        let dir = std::env::temp_dir().join(format!("ota-first-record-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (system, manifest, out) =
            (dir.join("system"), dir.join("manifest"), dir.join("record"));
        let bytes = vec![3; 4096];
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        fs::write(
            &manifest,
            format!(
                "format 1\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
                hex(&digest)
            ),
        )
        .unwrap();
        fs::write(&system, vec![4; 4096]).unwrap();
        assert!(write(&system, &manifest, &out).is_err());
        assert!(!out.exists());
        fs::write(&system, &bytes).unwrap();
        assert_eq!(write(&system, &manifest, &out).unwrap().sha256, digest);
        assert!(write(&system, &manifest, &out).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
