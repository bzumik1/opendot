#![cfg(target_os = "linux")]

mod common;

use common::{Random, contains, millis, program};
use opendot_peripherals::improv::{Settings, store::Store};
use std::{
    env,
    fs::{self, DirBuilder},
    io::{BufRead, BufReader},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::Instant,
};

const DIRECTORY: &str = "IMPROV_BLE_STORE";
const PROFILES: [(&[u8], &[u8]); 2] = [
    (b"home", b"home passphrase"),
    (b"a\"b\\c #}", b"other \"passphrase\\"),
];

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("improv-ble-{name}-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn save(dir: &Path, (ssid, passphrase): (&[u8], &[u8])) {
    let settings = Settings { ssid, passphrase };
    Store::open(dir).unwrap().save(settings).unwrap();
}

fn rendered(name: &str, profile: (&[u8], &[u8])) -> Vec<u8> {
    let dir = Scratch::new(name);
    save(&dir.0, profile);
    Store::open(&dir.0).unwrap().load().unwrap()
}

#[test]
fn stored_profile_holds_neither_quoted_text_nor_the_passphrase() {
    for (i, (ssid, passphrase)) in PROFILES.into_iter().enumerate() {
        let bytes = rendered(&format!("render-{i}"), (ssid, passphrase));
        assert!(!contains(&bytes, passphrase));
        assert!(!bytes.contains(&b'"') && !bytes.contains(&b'\\'));
        let text = String::from_utf8(bytes).unwrap();
        let hex: String = ssid.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(text.lines().filter(|l| *l == "network={").count(), 1);
        assert!(text.lines().any(|l| l == format!("ssid={hex}")));
        let psk = text.lines().find_map(|l| l.strip_prefix("psk=")).unwrap();
        assert!(psk.len() == 64 && psk.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}

#[test]
#[ignore = "child of killed_writers_always_leave_a_complete_profile"]
fn writer() {
    let dir = PathBuf::from(env::var_os(DIRECTORY).unwrap());
    println!("\nready");
    for profile in PROFILES.into_iter().cycle().skip(1) {
        save(&dir, profile);
    }
}

#[test]
fn killed_writers_always_leave_a_complete_profile() {
    let expected = [0, 1].map(|i| rendered(&format!("expect-{i}"), PROFILES[i]));
    let dir = Scratch::new("kill");
    let started = Instant::now();
    save(&dir.0, PROFILES[0]);
    let cost = started.elapsed();
    let stage = dir.0.join("wpa_supplicant.conf.new");
    let test = env::current_exe().unwrap();
    let mut random = Random::new(3);
    let mut found = [0; 2];
    let mut interrupted = 0;
    for round in 0..60 {
        let mut child = program(&test)
            .args(["--ignored", "--exact", "--nocapture", "writer"])
            .env(DIRECTORY, &dir.0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        assert!(output.lines().any(|line| line.unwrap() == "ready"));
        thread::sleep(cost * random.below(300) as u32 / 100);
        if round % 2 == 0 {
            let deadline = Instant::now() + 20 * cost + millis(2_000);
            while !stage.exists() && Instant::now() < deadline {}
        }
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        interrupted += usize::from(stage.exists());
        let loaded = Store::open(&dir.0).unwrap().load().unwrap();
        let which = expected.iter().position(|bytes| *bytes == loaded).unwrap();
        found[which] += 1;
        for entry in fs::read_dir(&dir.0).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(
                entry.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
            let name = entry.file_name().into_string().unwrap();
            assert!(name.starts_with("wpa_supplicant.conf"));
        }
    }
    println!("{interrupted} of 60 writers died with an unfinished file, {found:?} loaded");
    assert!(interrupted >= 10 && found.iter().all(|&n| n > 0));
    save(&dir.0, PROFILES[1]);
    assert!(Store::open(&dir.0).unwrap().load().unwrap() == expected[1]);
}
