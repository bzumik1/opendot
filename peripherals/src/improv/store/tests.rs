use super::*;
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const ACTIVE: &str = "wpa_supplicant.conf";
const PREVIOUS: &str = "wpa_supplicant.conf.prev";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "improv-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }

    fn dir(&self) -> PathBuf {
        self.0.join("store")
    }

    fn private_dir(&self) -> PathBuf {
        let dir = self.dir();
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn active(&self) -> PathBuf {
        self.dir().join(ACTIVE)
    }

    fn previous(&self) -> PathBuf {
        self.dir().join(PREVIOUS)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn first() -> Settings<'static> {
    Settings {
        ssid: b"lab",
        passphrase: b"abcdefgh",
    }
}

fn second() -> Settings<'static> {
    Settings {
        ssid: b"lab-two",
        passphrase: b"ijklmnopq",
    }
}

fn third() -> Settings<'static> {
    Settings {
        ssid: b"lab-three",
        passphrase: b"rstuvwxyz0",
    }
}

fn open(dir: &Path) -> Store {
    Store::open(dir).unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn load_kind(store: &Store) -> Option<io::ErrorKind> {
    store.load().err().map(|error| error.kind())
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    list.sort();
    list
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    lower
        .windows(needle.len())
        .position(|window| window == needle)
}

fn flip_hex(byte: u8) -> u8 {
    if byte == b'0' { b'1' } else { b'0' }
}

fn ssid_tampered(bytes: &[u8]) -> Vec<u8> {
    let at = find(bytes, b"6c6162").expect("ssid hex missing");
    let mut out = bytes.to_vec();
    out[at + 5] = flip_hex(out[at + 5]);
    out
}

fn key_tampered(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let index = find(bytes, b"psk=").expect("key missing") + 4;
    out[index] = flip_hex(out[index]);
    out
}

fn corruptions(bytes: &[u8]) -> Vec<Vec<u8>> {
    assert!(bytes.ends_with(b"\n"));
    vec![
        ssid_tampered(bytes),
        key_tampered(bytes),
        [bytes, b"x".as_slice()].concat(),
        [bytes, b"\n".as_slice()].concat(),
        [bytes, b"network={\n}\n".as_slice()].concat(),
        bytes[..bytes.len() - 1].to_vec(),
        bytes[..bytes.len() / 2].to_vec(),
        Vec::new(),
    ]
}

#[test]
fn empty_store_reports_not_found() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    assert!(load_kind(&store) == Some(io::ErrorKind::NotFound));
}

#[test]
fn three_saves_rotate_previous_and_load_exact_active_bytes() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());

    store.save(first()).unwrap();
    let one = fs::read(scratch.active()).unwrap();
    assert!(!one.is_empty());
    assert!(store.load().unwrap() == one);
    assert!(mode(&scratch.active()) == 0o600);

    store.save(second()).unwrap();
    let two = fs::read(scratch.active()).unwrap();
    assert!(two != one);
    assert!(fs::read(scratch.previous()).unwrap() == one);
    assert!(store.load().unwrap() == two);

    store.save(third()).unwrap();
    let three = fs::read(scratch.active()).unwrap();
    assert!(three != two && three != one);
    assert!(fs::read(scratch.previous()).unwrap() == two);
    assert!(store.load().unwrap() == three);

    assert!(mode(&scratch.active()) == 0o600);
    assert!(mode(&scratch.previous()) == 0o600);
    assert!(mode(&scratch.dir()) == 0o700);
}

#[test]
fn saved_state_survives_reopen() {
    let _no_fork = crate::improv::FORK.read().unwrap();
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    {
        let store = open(&dir);
        store.save(first()).unwrap();
        store.save(second()).unwrap();
    }
    let active = fs::read(scratch.active()).unwrap();
    let store = open(&dir);
    assert!(store.load().unwrap() == active);
}

#[test]
fn falls_back_to_previous_when_active_missing() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    store.save(second()).unwrap();
    let previous = fs::read(scratch.previous()).unwrap();
    fs::remove_file(scratch.active()).unwrap();
    assert!(store.load().unwrap() == previous);
}

#[test]
fn corrupted_active_without_previous_is_refused() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    let original = fs::read(scratch.active()).unwrap();
    for (index, bad) in corruptions(&original).into_iter().enumerate() {
        fs::write(scratch.active(), &bad).unwrap();
        assert!(mode(&scratch.active()) == 0o600);
        assert!(store.load().is_err(), "corruption {index} accepted");
    }
}

#[test]
fn corrupted_active_never_loads_and_only_previous_may_be_used() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(second()).unwrap();
    store.save(first()).unwrap();
    let previous = fs::read(scratch.previous()).unwrap();
    let active = fs::read(scratch.active()).unwrap();
    for (index, bad) in corruptions(&active).into_iter().enumerate() {
        fs::write(scratch.active(), &bad).unwrap();
        assert!(
            store.load().unwrap() == previous,
            "corruption {index} loaded"
        );
    }
}

#[test]
fn corrupted_previous_is_not_used_as_fallback() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    store.save(second()).unwrap();
    let previous = fs::read(scratch.previous()).unwrap();
    fs::remove_file(scratch.active()).unwrap();
    for (index, bad) in corruptions(&previous).into_iter().enumerate() {
        fs::write(scratch.previous(), &bad).unwrap();
        assert!(store.load().is_err(), "corruption {index} accepted");
    }
}

#[test]
fn invalid_settings_are_refused() {
    let long_ssid = [b'a'; 33];
    let max_ssid = [b'a'; 32];
    let long_key = [b'k'; 64];
    let max_key = [b'k'; 63];
    let invalid: [(&[u8], &[u8]); 9] = [
        (b"", b"abcdefgh"),
        (&long_ssid, b"abcdefgh"),
        (b"lab", b""),
        (b"lab", b"abcdefg"),
        (b"lab", &long_key),
        (b"la\nb", b"abcdefgh"),
        (b"lab\0", b"abcdefgh"),
        (b"lab", b"abcd\tefgh"),
        (b"lab", b"abcdefgh\x7f"),
    ];
    for (index, (ssid, passphrase)) in invalid.into_iter().enumerate() {
        let scratch = Scratch::new();
        let dir = scratch.private_dir();
        let store = open(&dir);
        let before = entries(&dir);
        assert!(
            store.save(Settings { ssid, passphrase }).is_err(),
            "invalid settings {index} accepted"
        );
        assert!(entries(&dir) == before, "invalid settings {index} wrote");
        assert!(!scratch.active().exists() && !scratch.previous().exists());
        assert!(load_kind(&store) == Some(io::ErrorKind::NotFound));
    }
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store
        .save(Settings {
            ssid: &max_ssid,
            passphrase: &max_key,
        })
        .unwrap();
}

#[test]
fn invalid_settings_leave_existing_files_untouched() {
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let store = open(&dir);
    store.save(first()).unwrap();
    store.save(second()).unwrap();
    let active = fs::read(scratch.active()).unwrap();
    let previous = fs::read(scratch.previous()).unwrap();
    let before = entries(&dir);
    let bad = Settings {
        ssid: b"lab",
        passphrase: b"short",
    };
    assert!(store.save(bad).is_err());
    assert!(entries(&dir) == before);
    assert!(fs::read(scratch.active()).unwrap() == active);
    assert!(fs::read(scratch.previous()).unwrap() == previous);
    assert!(store.load().unwrap() == active);
}

#[test]
fn open_requires_existing_private_directory() {
    let scratch = Scratch::new();
    assert!(Store::open(&scratch.dir()).is_err());
    assert!(!scratch.dir().exists());

    let dir = scratch.private_dir();
    for loose in [0o755, 0o750, 0o770, 0o711, 0o701, 0o707] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(loose)).unwrap();
        assert!(Store::open(&dir).is_err(), "mode {loose:o} accepted");
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Store::open(&dir).is_ok());
}

#[test]
fn open_refuses_symlinked_directory() {
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let link = scratch.0.join("link");
    symlink(&dir, &link).unwrap();
    assert!(Store::open(&link).is_err());
}

#[test]
fn open_refuses_regular_file() {
    let scratch = Scratch::new();
    fs::write(scratch.dir(), b"").unwrap();
    fs::set_permissions(scratch.dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Store::open(&scratch.dir()).is_err());
}

#[test]
fn symlinked_active_is_refused() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    let target = scratch.0.join("target");
    fs::rename(scratch.active(), &target).unwrap();
    let saved = fs::read(&target).unwrap();
    symlink(&target, scratch.active()).unwrap();
    assert!(store.load().is_err());
    assert!(store.save(second()).is_err());
    assert!(fs::read(&target).unwrap() == saved);
    assert!(mode(&target) == 0o600);
}

#[test]
fn hardlinked_active_is_refused() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    let saved = fs::read(scratch.active()).unwrap();
    let alias = scratch.0.join("alias");
    fs::hard_link(scratch.active(), &alias).unwrap();
    assert!(store.load().is_err());
    assert!(store.save(second()).is_err());
    assert!(fs::read(&alias).unwrap() == saved);
}

#[test]
fn readable_active_is_refused() {
    for loose in [0o644, 0o640, 0o604, 0o660, 0o606] {
        let scratch = Scratch::new();
        let store = open(&scratch.private_dir());
        store.save(first()).unwrap();
        fs::set_permissions(scratch.active(), fs::Permissions::from_mode(loose)).unwrap();
        assert!(store.load().is_err(), "mode {loose:o} loaded");
        assert!(store.save(second()).is_err(), "mode {loose:o} saved");
    }
}

#[test]
fn second_open_is_refused_while_first_is_held() {
    let _no_fork = crate::improv::FORK.read().unwrap();
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let held = open(&dir);
    assert!(Store::open(&dir).is_err());
    let other = dir.clone();
    let refused = std::thread::spawn(move || Store::open(&other).is_err())
        .join()
        .unwrap();
    assert!(refused);
    drop(held);
    assert!(Store::open(&dir).is_ok());
}

#[test]
fn unsafe_stage_never_changes_other_files() {
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let store = open(&dir);
    store.save(first()).unwrap();
    let active = store.load().unwrap();
    symlink(scratch.active(), dir.join(STAGE)).unwrap();
    assert!(store.save(second()).is_err());
    assert!(store.load().unwrap() == active);
    assert!(dir.join(STAGE).is_symlink());
}

#[test]
fn refuse_a_replaced_or_newly_public_directory() {
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let store = open(&dir);
    store.save(first()).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(store.load().is_err());
    assert!(store.save(second()).is_err());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&dir, dir.with_extension("old")).unwrap();
    scratch.private_dir();
    assert!(store.save(third()).is_err());
    assert!(entries(&dir).is_empty());
}

#[test]
fn retry_preserves_last_good_generation() {
    let scratch = Scratch::new();
    let dir = scratch.private_dir();
    let store = open(&dir);
    store.save(first()).unwrap();
    let first_bytes = store.load().unwrap();
    store.save(second()).unwrap();
    store.save(second()).unwrap();
    assert!(fs::read(scratch.previous()).unwrap() == first_bytes);
    fs::write(scratch.active(), b"partial").unwrap();
    store.save(third()).unwrap();
    assert!(fs::read(scratch.previous()).unwrap() == first_bytes);
    assert!(store.load().unwrap() == config(third()).unwrap());
}

#[test]
#[ignore = "run in the isolated driver-none fixture"]
fn interrupted_write() {
    assert!(fs::read("/lab-marker").unwrap() == b"improv\n");
    let dir = Path::new("/run/profiles");
    let store = open(dir);
    let point = std::env::var("POINT").unwrap().parse::<usize>().unwrap();
    let new = || Settings {
        ssid: b"after",
        passphrase: b"special\"#phrase",
    };
    if std::env::var_os("REOPEN").is_some() {
        let expected = if point == 4 {
            config(new())
        } else {
            config(first())
        }
        .unwrap();
        assert!(store.load().unwrap() == expected);
        assert!(fs::read(dir.join(ACTIVE)).unwrap() == expected);
        return;
    }
    store.save(first()).unwrap();
    let mut n = 0;
    store
        .update(new(), |_, _| {
            n += 1;
            if n == point {
                std::process::exit(76)
            }
            Ok(())
        })
        .unwrap();
    panic!("interruption was not reached");
}

#[test]
fn damaged_previous_can_be_replaced_from_a_valid_active() {
    let scratch = Scratch::new();
    let store = open(&scratch.private_dir());
    store.save(first()).unwrap();
    store.save(second()).unwrap();
    let active = store.load().unwrap();
    fs::write(scratch.previous(), b"partial").unwrap();
    store.save(third()).unwrap();
    assert!(fs::read(scratch.previous()).unwrap() == active);
    assert!(store.load().unwrap() == config(third()).unwrap());
}
