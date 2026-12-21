use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use bootctl::confirm::{SigningKey, VerifyingKey};
use bootctl::identity::unhex;

pub const DIR: &str = "/etc/opendot";

pub struct Keys {
    pub device: SigningKey,
    pub approver: VerifyingKey,
    pub controller: VerifyingKey,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("bad key file: {what}"))
}

fn read(path: &Path, owner: u32, exact: bool, len: usize) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    let mode = meta.mode() & 0o7777;
    let allowed = if exact {
        mode == 0o600
    } else {
        mode & 0o7022 == 0
    };
    if !meta.is_file() || meta.uid() != owner || !allowed || meta.nlink() != 1 {
        return Err(bad(&path.display().to_string()));
    }
    let mut bytes = Vec::new();
    file.take(len as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != len {
        return Err(bad(&path.display().to_string()));
    }
    Ok(bytes)
}

fn public(dir: &Path, name: &str, owner: u32) -> io::Result<VerifyingKey> {
    let path = dir.join(name);
    let bytes = read(&path, owner, false, 65)?;
    let key = std::str::from_utf8(&bytes[..64])
        .ok()
        .filter(|_| bytes[64] == b'\n')
        .and_then(unhex::<32>)
        .ok_or_else(|| bad(name))?;
    VerifyingKey::from_bytes(&key)
        .ok()
        .filter(|key| !key.is_weak())
        .ok_or_else(|| bad(name))
}

pub fn load(dir: &Path, owner: u32) -> io::Result<Keys> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o022 != 0 {
        return Err(bad("directory"));
    }
    let seed: [u8; 32] = read(&dir.join("ota.seed"), owner, true, 32)?
        .try_into()
        .map_err(|_| bad("ota.seed"))?;
    let approver = public(dir, "approver.pub", owner)?;
    let controller = public(dir, "controller.pub", owner)?;
    if approver == controller {
        return Err(bad("the approver and controller keys are the same"));
    }
    Ok(Keys {
        device: SigningKey::from_bytes(&seed),
        approver,
        controller,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::identity::hex;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn me() -> u32 {
        unsafe { libc::geteuid() }
    }

    fn public_text(seed: u8) -> String {
        let key = SigningKey::from_bytes(&[seed; 32]).verifying_key();
        format!("{}\n", hex(&key.to_bytes()))
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("keys-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let put = |name: &str, bytes: &[u8], mode: u32| {
            fs::write(dir.join(name), bytes).unwrap();
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        put("ota.seed", &[9; 32], 0o600);
        put("approver.pub", public_text(1).as_bytes(), 0o644);
        put("controller.pub", public_text(2).as_bytes(), 0o644);
        dir
    }

    #[test]
    fn the_exact_files_load() {
        let dir = dir("good");
        let keys = load(&dir, me()).unwrap();
        assert_eq!(keys.device.to_bytes(), [9; 32]);
        assert_eq!(
            keys.approver,
            SigningKey::from_bytes(&[1; 32]).verifying_key()
        );
        assert_eq!(
            keys.controller,
            SigningKey::from_bytes(&[2; 32]).verifying_key()
        );
        assert!(load(&dir, me() + 1).is_err());
    }

    #[test]
    fn the_seed_must_be_exact_private_and_plain() {
        let dir = dir("seed");
        let seed = dir.join("ota.seed");
        for bytes in [&[9u8; 31][..], &[9; 33], b"", &[9; 64]] {
            fs::write(&seed, bytes).unwrap();
            assert!(load(&dir, me()).is_err());
        }
        fs::write(&seed, [9; 32]).unwrap();
        for mode in [0o400, 0o640, 0o604, 0o700, 0o644, 0o1600, 0o2600, 0o4600] {
            fs::set_permissions(&seed, fs::Permissions::from_mode(mode)).unwrap();
            assert!(load(&dir, me()).is_err(), "{mode:o}");
        }
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load(&dir, me()).is_ok());
        fs::rename(&seed, dir.join("real")).unwrap();
        symlink(dir.join("real"), &seed).unwrap();
        assert!(load(&dir, me()).is_err());
        fs::remove_file(&seed).unwrap();
        assert!(load(&dir, me()).is_err());
        fs::create_dir(&seed).unwrap();
        assert!(load(&dir, me()).is_err());
    }

    #[test]
    fn public_keys_are_64_lower_case_hex_and_a_newline() {
        let dir = dir("public");
        let good = public_text(1);
        for name in ["approver.pub", "controller.pub"] {
            let path = dir.join(name);
            let keep = fs::read(&path).unwrap();
            for bad in [
                good.trim_end().to_owned(),
                good.to_uppercase(),
                format!("{good}\n"),
                format!(" {good}"),
                good.replace('\n', "\r\n"),
                good[..63].to_owned() + "\n",
                format!("{}\n", "0".repeat(64)),
                format!("{}g\n", &good[..63]),
                String::new(),
            ] {
                fs::write(&path, bad.as_bytes()).unwrap();
                assert!(load(&dir, me()).is_err(), "{name} {bad:?}");
            }
            fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
            fs::write(&path, &keep).unwrap();
            assert!(load(&dir, me()).is_err(), "{name} writable");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(load(&dir, me()).is_ok());
        }
    }

    #[test]
    fn the_two_keys_must_differ_and_the_directory_must_be_private_to_writers() {
        let dir = dir("same");
        fs::write(dir.join("controller.pub"), public_text(1)).unwrap();
        assert!(load(&dir, me()).is_err());
        fs::write(dir.join("controller.pub"), public_text(2)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(load(&dir, me()).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(load(&dir, me()).is_ok());
    }
}
