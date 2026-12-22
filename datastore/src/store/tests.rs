use super::{Saved, Store};
use crate::ENTRIES;
use std::{
    fs,
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

const CHILD_BASE: &str = "OPENDOT_DATASTORE_CHILD_BASE";
const LONG: Duration = Duration::from_secs(10);

struct Temp {
    base: PathBuf,
}

impl Temp {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir().join(format!(
            "opendot-datastore-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        private(&base);
        private(&base.join("data"));
        Self { base }
    }

    fn data(&self) -> PathBuf {
        self.base.join("data")
    }

    fn lock(&self) -> PathBuf {
        self.base.join("lock")
    }

    fn store(&self) -> Store {
        Store::open_with(&self.data(), &self.lock(), Duration::ZERO, 0).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.data())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn private(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn kind(result: io::Result<Saved>) -> io::ErrorKind {
    result.unwrap_err().kind()
}

#[test]
fn saves_every_entry_with_its_content_and_mode() {
    let temp = Temp::new();
    let store = temp.store();
    for entry in &ENTRIES {
        let bytes = vec![b'x'; entry.limit];
        assert_eq!(store.save(entry.name, &bytes).unwrap(), Saved::Written);
        let path = temp.data().join(entry.name);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(mode(&path), entry.mode);
        assert_eq!(fs::metadata(&path).unwrap().nlink(), 1);
    }
    let mut expected: Vec<String> = ENTRIES.iter().map(|e| e.name.to_string()).collect();
    expected.sort();
    assert_eq!(temp.names(), expected);
}

#[test]
fn replacement_keeps_no_temporary_file() {
    let temp = Temp::new();
    let store = temp.store();
    store.save("api.key", b"first").unwrap();
    assert_eq!(store.save("api.key", b"second").unwrap(), Saved::Written);
    assert_eq!(fs::read(temp.data().join("api.key")).unwrap(), b"second");
    assert_eq!(temp.names(), ["api.key"]);
    assert_eq!(mode(&temp.data().join("api.key")), 0o600);
}

#[test]
fn identical_content_is_unchanged_and_untouched() {
    let temp = Temp::new();
    let store = temp.store();
    store.save("name", b"echo").unwrap();
    let path = temp.data().join("name");
    let before = fs::metadata(&path).unwrap();
    thread::sleep(Duration::from_millis(30));
    assert_eq!(store.save("name", b"echo").unwrap(), Saved::Unchanged);
    let after = fs::metadata(&path).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(
        (before.mtime(), before.mtime_nsec()),
        (after.mtime(), after.mtime_nsec())
    );
    assert_eq!(temp.names(), ["name"]);
}

#[test]
fn a_wrong_mode_or_other_content_is_written_again() {
    let temp = Temp::new();
    let store = temp.store();
    store.save("api.key", b"secret").unwrap();
    let path = temp.data().join("api.key");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(store.save("api.key", b"secret").unwrap(), Saved::Written);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(store.save("api.key", b"secreT").unwrap(), Saved::Written);
    assert_eq!(store.save("api.key", b"secre").unwrap(), Saved::Written);
    assert_eq!(fs::read(&path).unwrap(), b"secre");
}

#[test]
fn the_limits_are_exact() {
    let temp = Temp::new();
    let store = temp.store();
    for entry in &ENTRIES {
        let full = vec![b'a'; entry.limit];
        assert_eq!(store.save(entry.name, &full).unwrap(), Saved::Written);
        let over = vec![b'b'; entry.limit + 1];
        assert_eq!(
            kind(store.save(entry.name, &over)),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            kind(store.save(entry.name, b"")),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(temp.data().join(entry.name)).unwrap(), full);
    }
    assert_eq!(store.save("name", b"x").unwrap(), Saved::Written);
}

#[test]
fn unknown_names_touch_nothing() {
    let temp = Temp::new();
    let store = temp.store();
    for name in [
        "../name",
        "wpa_supplicant.conf",
        "",
        "name/",
        "/name",
        "./name",
        ".name.new",
        "Name",
        "name\0",
        "satellite.args ",
    ] {
        assert_eq!(
            kind(store.save(name, b"x")),
            io::ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    assert!(temp.names().is_empty());
    assert!(!temp.base.join("name").exists());
}

#[test]
fn a_symlinked_directory_is_refused() {
    let temp = Temp::new();
    let link = temp.base.join("link");
    symlink(temp.data(), &link).unwrap();
    assert!(Store::open_with(&link, &temp.lock(), Duration::ZERO, 0).is_err());
}

#[test]
fn a_directory_with_another_mode_is_refused() {
    let temp = Temp::new();
    for bits in [0o755, 0o750, 0o770, 0o500, 0o600, 0o2700, 0o1700, 0o701] {
        fs::set_permissions(temp.data(), fs::Permissions::from_mode(bits)).unwrap();
        let result = Store::open_with(&temp.data(), &temp.lock(), Duration::ZERO, 0);
        assert_eq!(
            result.err().map(|e| e.kind()),
            Some(io::ErrorKind::PermissionDenied),
            "{bits:o}"
        );
    }
    fs::set_permissions(temp.data(), fs::Permissions::from_mode(0o700)).unwrap();
    temp.store();
}

#[test]
fn a_missing_or_file_directory_is_refused() {
    let temp = Temp::new();
    assert!(Store::open_with(&temp.base.join("none"), &temp.lock(), Duration::ZERO, 0).is_err());
    fs::write(temp.base.join("file"), b"x").unwrap();
    assert!(Store::open_with(&temp.base.join("file"), &temp.lock(), Duration::ZERO, 0).is_err());
}

#[test]
fn a_symlink_target_is_refused_and_its_destination_untouched() {
    let temp = Temp::new();
    let victim = temp.base.join("victim");
    fs::write(&victim, b"precious").unwrap();
    symlink(&victim, temp.data().join("name")).unwrap();
    let store = temp.store();
    assert!(store.save("name", b"new").is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"precious");
    assert!(
        fs::symlink_metadata(temp.data().join("name"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(temp.names(), ["name"]);
}

#[test]
fn a_directory_target_is_refused() {
    let temp = Temp::new();
    fs::create_dir(temp.data().join("api.key")).unwrap();
    fs::write(temp.data().join("api.key").join("inner"), b"x").unwrap();
    assert!(temp.store().save("api.key", b"new").is_err());
    assert_eq!(
        fs::read(temp.data().join("api.key").join("inner")).unwrap(),
        b"x"
    );
    assert_eq!(temp.names(), ["api.key"]);
}

#[test]
fn a_hard_linked_target_is_refused_and_the_other_link_untouched() {
    let temp = Temp::new();
    let other = temp.base.join("other");
    fs::write(&other, b"precious").unwrap();
    fs::hard_link(&other, temp.data().join("name")).unwrap();
    assert!(temp.store().save("name", b"new").is_err());
    assert_eq!(fs::read(&other).unwrap(), b"precious");
    assert_eq!(fs::read(temp.data().join("name")).unwrap(), b"precious");
    assert_eq!(temp.names(), ["name"]);
}

#[test]
fn a_fifo_target_is_refused_without_blocking() {
    let temp = Temp::new();
    let path = std::ffi::CString::new(temp.data().join("name").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    assert!(temp.store().save("name", b"new").is_err());
    assert_eq!(temp.names(), ["name"]);
}

#[test]
fn a_stale_temporary_file_is_replaced() {
    let temp = Temp::new();
    fs::write(temp.data().join(".name.new"), b"half a wr").unwrap();
    let store = temp.store();
    assert_eq!(store.save("name", b"whole").unwrap(), Saved::Written);
    assert_eq!(temp.names(), ["name"]);
    assert_eq!(fs::read(temp.data().join("name")).unwrap(), b"whole");
    fs::write(temp.data().join(".name.new"), b"again").unwrap();
    assert_eq!(store.save("name", b"whole").unwrap(), Saved::Unchanged);
}

#[test]
fn a_stale_temporary_symlink_is_not_followed() {
    let temp = Temp::new();
    let victim = temp.base.join("victim");
    fs::write(&victim, b"precious").unwrap();
    symlink(&victim, temp.data().join(".name.new")).unwrap();
    assert!(temp.store().save("name", b"new").is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"precious");
    assert!(!temp.data().join("name").exists());
}

#[test]
fn a_stale_temporary_directory_or_hard_link_is_refused() {
    let temp = Temp::new();
    fs::create_dir(temp.data().join(".name.new")).unwrap();
    assert!(temp.store().save("name", b"new").is_err());
    fs::remove_dir(temp.data().join(".name.new")).unwrap();
    let other = temp.base.join("other");
    fs::write(&other, b"precious").unwrap();
    fs::hard_link(&other, temp.data().join(".name.new")).unwrap();
    assert!(temp.store().save("name", b"new").is_err());
    assert_eq!(fs::read(&other).unwrap(), b"precious");
}

#[test]
fn the_floor_refuses_without_touching_the_old_file() {
    let temp = Temp::new();
    temp.store().save("name", b"old").unwrap();
    fs::write(temp.data().join(".name.new"), b"stale").unwrap();
    {
        let store = Store::open_with(&temp.data(), &temp.lock(), Duration::ZERO, u64::MAX).unwrap();
        assert_eq!(kind(store.save("name", b"new")), io::ErrorKind::StorageFull);
        assert_eq!(fs::read(temp.data().join("name")).unwrap(), b"old");
        assert_eq!(fs::read(temp.data().join(".name.new")).unwrap(), b"stale");
        assert_eq!(store.save("name", b"old").unwrap(), Saved::Unchanged);
    }
    let store = temp.store();
    assert_eq!(store.save("name", b"new").unwrap(), Saved::Written);
}

#[test]
fn the_default_floor_leaves_room_for_the_content() {
    let temp = Temp::new();
    let result = Store::open(&temp.data(), &temp.lock(), Duration::ZERO)
        .unwrap()
        .save("name", b"x");
    match result {
        Ok(Saved::Written) => assert_eq!(fs::read(temp.data().join("name")).unwrap(), b"x"),
        Err(e) => {
            assert_eq!(e.kind(), io::ErrorKind::StorageFull);
            assert!(temp.names().is_empty());
        }
        Ok(Saved::Unchanged) => panic!("nothing to compare"),
    }
}

#[test]
fn lock_contention_times_out_and_later_succeeds() {
    let temp = Temp::new();
    let first = temp.store();
    let start = Instant::now();
    let second = Store::open_with(&temp.data(), &temp.lock(), Duration::from_millis(150), 0);
    assert_eq!(
        second.err().map(|e| e.kind()),
        Some(io::ErrorKind::TimedOut)
    );
    assert!(start.elapsed() >= Duration::from_millis(150));
    assert!(start.elapsed() < Duration::from_secs(5));
    drop(first);
    temp.store();
}

#[test]
fn a_waiting_open_gets_the_lock_when_it_is_released() {
    let temp = Temp::new();
    let first = temp.store();
    let holder = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        drop(first);
    });
    let second = Store::open_with(&temp.data(), &temp.lock(), LONG, 0).unwrap();
    holder.join().unwrap();
    assert_eq!(second.save("name", b"x").unwrap(), Saved::Written);
}

#[test]
fn the_lock_is_not_on_the_data_directory() {
    let temp = Temp::new();
    let first = temp.store();
    let direct = fs::File::open(temp.data()).unwrap();
    direct.try_lock().unwrap();
    drop(direct);
    drop(first);
}

#[test]
fn a_symlinked_lock_is_refused() {
    let temp = Temp::new();
    let victim = temp.base.join("victim");
    fs::write(&victim, b"precious").unwrap();
    symlink(&victim, temp.lock()).unwrap();
    assert!(Store::open_with(&temp.data(), &temp.lock(), Duration::ZERO, 0).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"precious");
}

#[test]
fn the_lock_is_created_private() {
    let temp = Temp::new();
    temp.store();
    assert_eq!(mode(&temp.lock()), 0o600);
}

fn full(byte: u8) -> Vec<u8> {
    (0..65536)
        .map(|i| if i % 4096 == 0 { b'\n' } else { byte })
        .collect()
}

#[test]
fn child_saver() {
    let Some(base) = std::env::var_os(CHILD_BASE).map(PathBuf::from) else {
        return;
    };
    let store = Store::open_with(&base.join("data"), &base.join("lock"), LONG, 0).unwrap();
    let (a, b) = (full(b'a'), full(b'b'));
    let mut started = false;
    loop {
        for bytes in [&a, &b] {
            store.save("ha-ca.pem", bytes).unwrap();
            if !started {
                fs::File::create(base.join("started"))
                    .unwrap()
                    .flush()
                    .unwrap();
                started = true;
            }
        }
    }
}

#[test]
fn a_killed_writer_leaves_complete_old_or_new_content() {
    let temp = Temp::new();
    let (a, b) = (full(b'a'), full(b'b'));
    let target = temp.data().join("ha-ca.pem");
    temp.store().save("ha-ca.pem", &a).unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut seen = [0u32; 2];
    for round in 0..150u64 {
        let _ = fs::remove_file(temp.base.join("started"));
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "store::tests::child_saver",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_BASE, &temp.base)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !temp.base.join("started").exists() {
            assert!(start.elapsed() < LONG, "the child never saved");
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_micros(round * 7919 % 40000));
        child.kill().unwrap();
        child.wait().unwrap();
        let content = fs::read(&target).unwrap();
        if content == a {
            seen[0] += 1;
        } else if content == b {
            seen[1] += 1;
        } else {
            panic!("round {round}: torn content of {} bytes", content.len());
        }
        assert_eq!(mode(&target), 0o600);
        assert_eq!(fs::metadata(&target).unwrap().nlink(), 1);
        let next = if content == a { &b } else { &a };
        temp.store().save("ha-ca.pem", next).unwrap();
        assert_eq!(temp.names(), ["ha-ca.pem"]);
    }
    assert!(seen[0] + seen[1] == 150);
}
