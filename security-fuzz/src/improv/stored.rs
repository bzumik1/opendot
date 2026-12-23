use crate::{scratch::Scratch, source::Source};
use opendot_peripherals::improv::{Settings, store::Store};
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, sync::LazyLock};

const NAMES: [&str; 2] = ["wpa_supplicant.conf", "wpa_supplicant.conf.prev"];

static SAVED: LazyLock<[Vec<u8>; 2]> = LazyLock::new(|| {
    let scratch = private();
    let store = Store::open(scratch.path()).unwrap();
    ["first", "second"].map(|name| {
        store
            .save(Settings {
                ssid: name.as_bytes(),
                passphrase: b"a passphrase",
            })
            .unwrap();
        store.load().unwrap()
    })
});

fn private() -> Scratch {
    let scratch = Scratch::new().unwrap();
    fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o700)).unwrap();
    scratch
}

fn put(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

pub fn store(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = private();
    let mut expected: [io::Result<Option<&[u8]>>; 2] = [Ok(None), Ok(None)];
    for ((name, saved), expected) in NAMES.iter().zip(&*SAVED).zip(&mut expected) {
        let mut bytes = saved.clone();
        match source.below(8) {
            0 => continue,
            1 | 2 => {}
            3 => bytes.truncate(source.below(bytes.len())),
            4 => bytes.extend(source.block()),
            5 => bytes = source.block().to_vec(),
            _ => {
                let at = source.below(bytes.len());
                bytes[at] ^= source.byte();
            }
        }
        let shared = source.below(16) == 0;
        put(
            &scratch.path().join(name),
            &bytes,
            if shared { 0o640 } else { 0o600 },
        );
        *expected = match (shared, bytes == *saved) {
            (true, _) => Err(io::ErrorKind::PermissionDenied.into()),
            (_, true) => Ok(Some(saved)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        };
    }
    let [active, old] = expected;
    let fall = match &active {
        Ok(None) => true,
        Err(error) => error.kind() == io::ErrorKind::InvalidData,
        _ => false,
    };
    let expected = if fall { old } else { active };
    let store = Store::open(scratch.path()).unwrap();
    match (store.load(), expected) {
        (Ok(found), Ok(Some(saved))) => assert_eq!(found, saved),
        (Err(_), Ok(None) | Err(_)) => {}
        (found, _) => panic!("the store gave {found:?}"),
    }
}
