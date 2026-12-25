use crate::{corpus::hex, scratch::Scratch, source::Source};
use bootctl::confirm::{SigningKey, VerifyingKey};
use bootctl_ubi::control::keys;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};

const SEED_MODES: [u32; 8] = [0o600, 0o600, 0o400, 0o640, 0o604, 0o700, 0o1600, 0o4600];
const PUBLIC_MODES: [u32; 10] = [
    0o644, 0o644, 0o600, 0o400, 0o664, 0o646, 0o666, 0o4644, 0o2644, 0o1644,
];
const DIRECTORY_MODES: [u32; 7] = [0o755, 0o755, 0o700, 0o775, 0o757, 0o777, 0o1755];

enum Entry {
    Missing,
    File {
        bytes: Vec<u8>,
        mode: u32,
        linked: bool,
    },
    Link(Vec<u8>),
    Directory,
}

fn public_text(source: &mut Source<'_>) -> Vec<u8> {
    let key = SigningKey::from_bytes(&[source.byte() % 3; 32])
        .verifying_key()
        .to_bytes();
    let text = hex(&key);
    match source.byte() % 12 {
        0..=3 => format!("{text}\n").into_bytes(),
        4 => text.into_bytes(),
        5 => format!("{}\n", text.to_uppercase()).into_bytes(),
        6 => format!("{text}\n\n").into_bytes(),
        7 => format!("{text}\r\n").into_bytes(),
        8 => format!("{}\n", "0".repeat(64)).into_bytes(),
        9 => format!("01{}\n", "0".repeat(62)).into_bytes(),
        10 => format!("{}\n", "f".repeat(64)).into_bytes(),
        _ => source.block().to_vec(),
    }
}

fn seed_bytes(source: &mut Source<'_>) -> Vec<u8> {
    match source.byte() % 8 {
        0 => vec![9; 31],
        1 => vec![9; 33],
        2 => Vec::new(),
        3 => source.block().to_vec(),
        _ => vec![source.byte(); 32],
    }
}

fn entry(source: &mut Source<'_>, modes: &[u32], bytes: Vec<u8>) -> Entry {
    match source.byte() % 16 {
        0 => Entry::Missing,
        1 => Entry::Link(bytes),
        2 => Entry::Directory,
        3 => Entry::File {
            bytes,
            mode: source.pick(modes),
            linked: true,
        },
        _ => Entry::File {
            bytes,
            mode: source.pick(modes),
            linked: false,
        },
    }
}

fn put(directory: &Path, name: &str, entry: &Entry) -> Option<Vec<u8>> {
    let path = directory.join(name);
    match entry {
        Entry::Missing => None,
        Entry::Directory => {
            fs::create_dir(&path).unwrap();
            None
        }
        Entry::Link(bytes) => {
            let target = directory.join(format!("{name}.target"));
            fs::write(&target, bytes).unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
            symlink(&target, &path).unwrap();
            None
        }
        Entry::File {
            bytes,
            mode,
            linked,
        } => {
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(*mode)).unwrap();
            if *linked {
                fs::hard_link(&path, directory.join(format!("{name}.again"))).unwrap();
            }
            let meta = fs::metadata(&path).unwrap();
            let kept = meta.mode() & 0o7777;
            let private = kept == 0o600;
            let loose = kept & 0o7022 == 0;
            let wanted = if name == "ota.seed" { private } else { loose };
            (wanted && !linked).then(|| bytes.clone())
        }
    }
}

fn key(bytes: &[u8]) -> Option<[u8; 32]> {
    let (text, [b'\n']) = bytes.split_at_checked(64)? else {
        return None;
    };
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut raw = [0; 32];
    for (out, pair) in raw.iter_mut().zip(text.chunks(2)) {
        *out = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    let found = VerifyingKey::from_bytes(&raw).ok()?;
    (!found.is_weak()).then_some(raw)
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = Scratch::new().unwrap();
    let owner = fs::metadata(scratch.path()).unwrap().uid();
    let directory = scratch.path().join("keys");
    let behind = scratch.path().join("behind");
    let mode = source.pick(&DIRECTORY_MODES);
    let other_owner = source.byte().is_multiple_of(16);
    let through_link = source.byte().is_multiple_of(16);
    let missing = source.byte().is_multiple_of(32);
    let bytes = seed_bytes(&mut source);
    let seed = entry(&mut source, &SEED_MODES, bytes);
    let text = public_text(&mut source);
    let approver = entry(&mut source, &PUBLIC_MODES, text);
    let text = public_text(&mut source);
    let controller = entry(&mut source, &PUBLIC_MODES, text);
    let real = if through_link { &behind } else { &directory };
    let mut kept = [None, None, None];
    if !missing {
        fs::create_dir(real).unwrap();
        if through_link {
            symlink(real, &directory).unwrap();
        }
        kept = [
            put(real, "ota.seed", &seed),
            put(real, "approver.pub", &approver),
            put(real, "controller.pub", &controller),
        ];
        fs::set_permissions(real, fs::Permissions::from_mode(mode)).unwrap();
    }
    let asked = if other_owner { owner + 1 } else { owner };
    let found = keys::load(&directory, asked);
    let wanted = match &kept {
        [Some(seed), Some(approver), Some(controller)]
            if !through_link && !other_owner && mode & 0o022 == 0 && seed.len() == 32 =>
        {
            match (key(approver), key(controller)) {
                (Some(approver), Some(controller)) if approver != controller => {
                    Some((seed, approver, controller))
                }
                _ => None,
            }
        }
        _ => None,
    };
    match (found, wanted) {
        (Ok(found), Some((seed, approver, controller))) => {
            assert_eq!(found.device.to_bytes().as_slice(), seed);
            assert_eq!(found.approver.to_bytes(), approver);
            assert_eq!(found.controller.to_bytes(), controller);
        }
        (Err(_), None) => {}
        (Ok(_), None) => panic!("keys were loaded that break a rule"),
        (Err(error), Some(_)) => panic!("keys that keep every rule were refused: {error}"),
    }
    if !missing {
        fs::set_permissions(real, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
