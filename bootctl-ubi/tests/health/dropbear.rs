use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use bootctl::identity::{hex, unhex};

use super::{assert_flash_changes, raw_copies, selection};

const PORT: u16 = 26176;
const DIR: &str = "/run/boot-dropbear";
const HOST: &str = "/run/boot-dropbear/host";
const SLOT_CLIENT: &str = "/run/boot-dropbear/slot-client";
const CLIENT: &str = "/run/boot-dropbear/client";
const LOG: &str = "/run/boot-dropbear/log";
const PID: &str = "/run/boot-dropbear/pid";
const KNOWN: &str = "/root/.ssh/known_hosts";
const AUTHORIZED: &str = "/root/.ssh/authorized_keys";
const LIMIT: Duration = Duration::from_secs(40);
const ACCEPTED: &str = "Pubkey auth succeeded for 'root'";

struct Files;

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_file(KNOWN);
        let _ = fs::remove_file(AUTHORIZED);
        let _ = fs::remove_dir_all(DIR);
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn create(path: &str, text: &str) {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn generate(path: &str) -> String {
    let status = Command::new("/usr/bin/dropbearkey")
        .args(["-t", "ed25519", "-f", path])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "dropbearkey failed for {path}");
    let mode = fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
    let public = fs::read_to_string(format!("{path}.pub")).unwrap();
    let mut words = public.split_whitespace();
    assert!(words.next() == Some("ssh-ed25519"), "not an ed25519 key");
    let blob = words.next().unwrap();
    assert!(blob.len() == 68, "unexpected public key length");
    blob.to_owned()
}

fn listeners() -> Vec<String> {
    let suffix = format!(":{PORT:04X}");
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .flat_map(|path| {
            fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let words: Vec<_> = line.split_whitespace().collect();
                    (words[3] == "0A" && words[1].ends_with(&suffix)).then(|| words[1].to_owned())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn has_children(parent: u32) -> bool {
    let parent = parent.to_string();
    fs::read_dir("/proc").unwrap().any(|entry| {
        fs::read_to_string(entry.unwrap().path().join("stat"))
            .ok()
            .and_then(|stat| {
                let (_, rest) = stat.rsplit_once(')')?;
                Some(rest.split_whitespace().nth(1)? == parent)
            })
            .unwrap_or(false)
    })
}

fn start() -> Running {
    assert!(listeners().is_empty(), "port {PORT} is taken");
    let log = fs::OpenOptions::new()
        .create_new(true)
        .append(true)
        .mode(0o600)
        .open(LOG)
        .unwrap();
    let mut server = Running(
        Command::new("/usr/sbin/dropbear")
            .args(["-F", "-s", "-E", "-j", "-k", "-r", HOST, "-P", PID, "-p"])
            .arg(format!("127.0.0.1:{PORT}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    wait_until("the dropbear listener", || {
        assert_eq!(server.0.try_wait().unwrap(), None, "dropbear exited");
        !listeners().is_empty()
    });
    assert_eq!(listeners(), [format!("0100007F:{PORT:04X}")]);
    server
}

fn stop(mut server: Running) {
    assert_eq!(server.0.try_wait().unwrap(), None);
    let pid = server.0.id();
    wait_until("the dropbear sessions", || !has_children(pid));
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) }, 0);
    let mut status = None;
    wait_until("the dropbear exit", || {
        status = server.0.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(0));
    assert!(listeners().is_empty());
}

fn ask(seed: &[u8], query: &[u8]) -> Output {
    let output = exchange(CLIENT, &[seed, query].concat());
    for secret in [seed, hex(seed).as_bytes()] {
        for text in [&output.stdout, &output.stderr] {
            assert!(
                !text.windows(secret.len()).any(|w| w == secret),
                "dbclient returned the seed"
            );
        }
    }
    output
}

fn exchange(identity: &str, input: &[u8]) -> Output {
    let mut client = Running(
        Command::new("/usr/bin/dbclient")
            .env_clear()
            .env("HOME", "/root")
            .args([
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oPasswordAuthentication=no",
                "-i",
                identity,
                "-l",
                "root",
                "-p",
                &PORT.to_string(),
                "127.0.0.1",
                "/bin/false",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let sent = client.0.stdin.take().unwrap().write_all(input);
    if let Err(error) = sent {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
    let mut status = None;
    wait_until("dbclient", || {
        status = client.0.try_wait().unwrap();
        status.is_some()
    });
    let mut output = Output {
        status: status.unwrap(),
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    use std::io::Read;
    let (mut stdout, mut stderr) = (
        client.0.stdout.take().unwrap(),
        client.0.stderr.take().unwrap(),
    );
    stdout.read_to_end(&mut output.stdout).unwrap();
    stderr.read_to_end(&mut output.stderr).unwrap();
    output
}

fn redacted(text: &[u8]) -> String {
    String::from_utf8_lossy(text)
        .lines()
        .filter(|line| !line.contains("SHA256:") && !line.contains("ssh-ed25519"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn log() -> String {
    fs::read_to_string(LOG).unwrap()
}

fn logged(text: &str) -> usize {
    log().matches(text).count()
}

fn observe(
    running: &bootctl::RunningSystem,
    device: &[u8; 32],
    seed: &[u8],
    current: bootctl::Record,
) -> [u8; 320] {
    let mut answer = None;
    let observation = bootctl::remote::probe_via(device, |query| {
        let output = ask(seed, &query);
        assert!(
            output.status.code() == Some(0) && output.stderr.is_empty(),
            "dbclient {}: {}\ndropbear: {}",
            output.status,
            redacted(&output.stderr),
            redacted(log().as_bytes())
        );
        let signed: [u8; 320] = output
            .stdout
            .try_into()
            .map_err(|_| std::io::Error::other("expected exactly 320 signed bytes"))?;
        answer = Some(signed);
        Ok(signed)
    })
    .unwrap();
    assert_eq!(observation.seen.running, *running);
    assert!(!observation.seen.committed && !observation.seen.undecided);
    assert_eq!(observation.current, Some(current));
    answer.unwrap()
}

pub(super) fn check(running: &bootctl::RunningSystem, pin: &str, seed: &[u8]) {
    let before = raw_copies();
    let current = bootctl::record::parse(&selection::initial(running)).unwrap();
    let device = unhex::<32>(pin).unwrap();
    for path in [KNOWN, AUTHORIZED, DIR] {
        assert!(!Path::new(path).exists(), "{path} already exists");
    }
    let files = Files;
    fs::DirBuilder::new().mode(0o700).create(DIR).unwrap();
    let host = generate(HOST);
    let client = generate(CLIENT);
    assert!(host != client, "dropbearkey repeated a key");
    let pinned = format!("127.0.0.1 ssh-ed25519 {host}\n");
    let wrong = format!("127.0.0.1 ssh-ed25519 {client}\n");
    create(KNOWN, &pinned);
    create(
        AUTHORIZED,
        &format!(
            "restrict,command=\"/usr/bin/opendot-boot-observe --cannoli-read-only --query-stdin {pin}\" ssh-ed25519 {client}\n"
        ),
    );
    let slot = running.boot().slot;
    let (approver, approved) = super::slot_check::fixture(slot);
    let list = format!("{DIR}/approved");
    fs::write(&list, &approved).unwrap();
    let slot_client = generate(SLOT_CLIENT);
    assert!(slot_client != client && slot_client != host);
    fs::OpenOptions::new().append(true).open(AUTHORIZED).unwrap().write_all(
        format!("restrict,command=\"/usr/bin/opendot-boot-observe --cannoli-read-only --verify-slot {slot} {approver} 7 1.0 {list}\" ssh-ed25519 {slot_client}\n").as_bytes(),
    ).unwrap();
    let stream_key = format!("{DIR}/stream-client");
    let stream_client = generate(&stream_key);
    assert!(![&client, &host, &slot_client].contains(&&stream_client));
    fs::OpenOptions::new().append(true).open(AUTHORIZED).unwrap().write_all(
        format!("restrict,command=\"/usr/bin/opendot-boot-observe --cannoli-read-only --verify-slot-stdin {slot} {approver}\" ssh-ed25519 {stream_client}\n").as_bytes(),
    ).unwrap();
    let server = start();

    let first = observe(running, &device, seed, current);
    let second = observe(running, &device, seed, current);
    assert!(first != second, "an observation was repeated");
    assert_eq!(logged(ACCEPTED), 2);
    assert!(logged("Restrict option set") >= 2);
    assert_eq!(logged("Exit before auth"), 0);

    fs::write(KNOWN, &wrong).unwrap();
    let mut query = [7; 40];
    query[..8].copy_from_slice(b"ODREAD2\n");
    let refusal = ask(seed, &query);
    assert!(!refusal.status.success());
    assert!(refusal.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&refusal.stderr).contains("host key mismatch"),
        "{}",
        redacted(&refusal.stderr)
    );
    wait_until("the refused session", || logged("Exit before auth") == 1);
    assert_eq!(logged(ACCEPTED), 2);
    assert!(fs::read_to_string(KNOWN).unwrap() == wrong);

    fs::write(KNOWN, &pinned).unwrap();
    let recovered = observe(running, &device, seed, current);
    assert!(recovered != first && recovered != second);
    assert_eq!(logged(ACCEPTED), 3);
    assert_eq!(logged("Exit before auth"), 1);
    assert!(fs::read_to_string(KNOWN).unwrap() == pinned);

    let expected =
        format!("verified slot={slot} approval=7 version=1.0 fit_bytes=4096 system_bytes=4096\n");
    for chosen in [slot, slot.other(), slot] {
        let (_, list_bytes) = super::slot_check::fixture(chosen);
        fs::write(&list, list_bytes).unwrap();
        let reply = exchange(SLOT_CLIENT, &[]);
        if chosen == slot {
            assert!(
                reply.status.success() && reply.stderr.is_empty(),
                "{}",
                redacted(&reply.stderr)
            );
            assert_eq!(reply.stdout, expected.as_bytes());
        } else {
            assert_eq!(reply.status.code(), Some(1));
            assert!(reply.stdout.is_empty());
            assert!(redacted(&reply.stderr).contains("FIT digest mismatch"));
        }
    }
    fs::remove_file(&list).unwrap();
    let request = [b"7 1.0\n".as_slice(), &approved].concat();
    let expected = bootctl::slot_check::SlotCheck::parse(
        slot,
        &super::common::device_key(41).verifying_key(),
        &request,
    )
    .unwrap()
    .reply();
    for input in [
        request.clone(),
        [
            b"7 1.0\n".as_slice(),
            &super::slot_check::fixture(slot.other()).1,
        ]
        .concat(),
        [b"8 1.0\n".as_slice(), &approved].concat(),
        [request.as_slice(), b"!"].concat(),
        request.clone(),
    ] {
        let reply = exchange(&stream_key, &input);
        if input == request {
            assert!(
                reply.status.success() && reply.stderr.is_empty(),
                "{}",
                redacted(&reply.stderr)
            );
            assert_eq!(reply.stdout, expected.as_bytes());
        } else {
            assert_eq!(reply.status.code(), Some(1));
            assert!(reply.stdout.is_empty());
        }
        assert!(!Path::new(&list).exists());
    }
    assert_eq!(logged(ACCEPTED), 11);
    assert!(logged("Restrict option set") >= 11);
    stop(server);
    assert!(!log().contains(&hex(seed)), "dropbear logged the seed");
    drop(files);
    for path in [KNOWN, AUTHORIZED, DIR] {
        assert!(!Path::new(path).exists(), "{path} was left behind");
    }
    assert!(before == raw_copies());
    assert_flash_changes(0);
}

pub(super) fn reach(running: &bootctl::RunningSystem, mut tick: impl FnMut()) {
    use std::os::unix::fs::MetadataExt;

    let marker = Path::new("/run/opendot/reachable");
    for path in [KNOWN, AUTHORIZED, DIR] {
        assert!(!Path::new(path).exists(), "{path} already exists");
    }
    assert!(!marker.exists(), "the marker already exists");
    let files = Files;
    fs::DirBuilder::new().mode(0o700).create(DIR).unwrap();
    let host = generate(HOST);
    let client = generate(CLIENT);
    assert!(host != client, "dropbearkey repeated a key");
    create(KNOWN, &format!("127.0.0.1 ssh-ed25519 {host}\n"));
    create(
        AUTHORIZED,
        &format!("restrict,command=\"/reach --stdio\" ssh-ed25519 {client}\n"),
    );
    let server = start();

    let id = hex(running.boot_id());
    let request = format!("reach {id}\n");
    let mut other = *running.boot_id();
    other[0] ^= 1;
    let stale = exchange(CLIENT, format!("reach {}\n", hex(&other)).as_bytes());
    assert!(!stale.status.success(), "{}", redacted(&stale.stderr));
    assert!(stale.stdout.is_empty());
    assert!(!marker.exists(), "a stale request created the marker");

    tick();
    let first = exchange(CLIENT, request.as_bytes());
    assert!(
        first.status.success() && first.stderr.is_empty(),
        "{}",
        redacted(&first.stderr)
    );
    assert_eq!(first.stdout, format!("ok {id}\n").as_bytes());
    let created = marker.symlink_metadata().unwrap();
    assert!(created.file_type().is_file() && created.len() == 0 && created.nlink() == 1);

    tick();
    let second = exchange(CLIENT, request.as_bytes());
    assert!(
        second.status.success() && second.stderr.is_empty(),
        "{}",
        redacted(&second.stderr)
    );
    assert_eq!(second.stdout, format!("ok {id}\n").as_bytes());
    let retried = marker.symlink_metadata().unwrap();
    assert!(retried.file_type().is_file() && retried.len() == 0 && retried.nlink() == 1);
    assert_eq!(retried.ino(), created.ino(), "the marker inode changed");

    stop(server);
    drop(files);
    for path in [KNOWN, AUTHORIZED, DIR] {
        assert!(!Path::new(path).exists(), "{path} was left behind");
    }
    assert!(marker.is_file(), "the marker was not left intact");
}
