#![cfg(target_os = "linux")]

#[path = "../../bootctl/tests/common/mod.rs"]
mod common;
#[path = "health/dropbear.rs"]
mod dropbear;
#[path = "../../bootctl/tests/device/health.rs"]
mod health;
#[allow(dead_code)]
#[path = "guest/nand.rs"]
mod nand;
#[path = "guest/recovery.rs"]
mod recovery;
#[path = "../../bootctl/tests/device/selection.rs"]
mod selection;
#[path = "health/slot_check.rs"]
mod slot_check;
#[allow(dead_code)]
#[path = "guest/volume.rs"]
mod volume;
#[path = "guest/writer.rs"]
mod writer;

use std::fs;
use std::path::Path;

use bootctl::record::LEB_SIZE;
use volume::{Volume, raw_copies};

fn require_synthetic_guest() {
    assert_ne!(std::process::id(), 1, "the guest's shell must be its init");
    let compatible = fs::read("/proc/device-tree/compatible").unwrap();
    assert_eq!(compatible, b"linux,dummy-virt\0");
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap();
    let words = |prefix: &str| -> Vec<&str> {
        cmdline
            .split_whitespace()
            .filter(|w| w.starts_with(prefix))
            .collect()
    };
    assert_eq!(words("opendot.health"), ["opendot.health=1"]);
    assert_eq!(words("lab.groups="), ["lab.groups=health"]);
    assert_eq!(words("synthnand.phys="), ["synthnand.phys=0x60000000"]);
    for file in ["/proc/synthnand", "/proc/synthnand_log"] {
        assert!(Path::new(file).is_file(), "no {file}");
    }
    let net = fs::read_to_string("/proc/net/dev").unwrap();
    let devices: Vec<_> = net
        .lines()
        .skip(2)
        .map(|l| l.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(devices, ["lo"]);
}

fn assert_flash_changes(expected: u64) {
    nand::settle();
    let log = nand::log();
    let count = |class: &str| log.iter().filter(|op| op.class == class).count() as u64;
    for class in ["vid", "data", "erase", "ec"] {
        assert_eq!(count(class), expected, "{class}: {log:?}");
    }
    assert_eq!(log.len() as u64, 4 * expected, "{log:?}");
    if expected == 2 {
        for class in ["vid", "data", "erase"] {
            let mut copies: Vec<_> = log
                .iter()
                .filter(|op| op.class == class)
                .map(|op| op.lnum)
                .collect();
            copies.sort_unstable();
            assert_eq!(copies, [0, 1], "{class}: {log:?}");
        }
    }
    for op in log.iter().filter(|op| op.class != "ec") {
        assert!(
            op.volume == i64::from(nand::CACHE) && matches!(op.lnum, 0 | 1),
            "{op:?} is not a record copy"
        );
        if op.class == "data" {
            assert_eq!((op.page, op.len), (1, LEB_SIZE), "{op:?}");
        }
    }
}

pub(crate) fn prepare(initial: &[u8]) -> Volume {
    require_synthetic_guest();
    let mut store = Volume::fresh();
    store.set([initial, initial]);
    nand::settle();
    store.audit();
    assert_eq!(checkpoint(&mut store, 0), [initial, initial]);
    store
}

pub(crate) fn checkpoint(store: &mut Volume, expected_changes: u64) -> [Vec<u8>; 2] {
    assert_eq!(store.changes, expected_changes);
    assert_flash_changes(expected_changes);
    let live = raw_copies();
    store.reattach();
    assert_flash_changes(expected_changes);
    let saved = raw_copies();
    assert!(live == saved, "a record copy changed across the reattach");
    saved
}

pub(crate) fn finish(store: Volume) {
    finish_with_scrubs(store, 0);
}

fn finish_with_scrubs(mut store: Volume, scrubs: u64) {
    let changes = store.changes;
    checkpoint(&mut store, changes);
    let pages = nand::verify_other_data(true);
    assert_flash_changes(changes);
    store.finish();
    nand::detach();
    assert!(!Path::new("/sys/class/ubi/ubi0").exists());
    if scrubs == 0 {
        println!("LAB nand changes={changes} other_data_pages={pages} detached=yes");
    } else {
        println!(
            "LAB nand record_changes={changes} scrubs={scrubs} other_data_pages={pages} detached=yes"
        );
    }
}

fn interrupt(link: &mut health::Watched, gate: Option<TrialGate<'_>>) {
    use bootctl_ubi::{UbiError, UbiStore};
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    let marker = Path::new("/tmp/board/between-copies");
    assert!(!marker.exists());
    let sent = Path::new(writer::REQUEST_SENT);
    assert!(!sent.exists());
    let mut answered = false;
    let mut cmd = std::process::Command::new("/proc/self/exe");
    if let Some(gate) = &gate {
        cmd.env(
            "LAB_TRIAL_PORT",
            gate.listener.local_addr().unwrap().port().to_string(),
        );
    }
    let mut child = cmd
        .args([
            "--ignored",
            "--exact",
            "writer::interrupted_writer",
            "--nocapture",
        ])
        .spawn()
        .unwrap();
    if let Some(gate) = gate {
        gate.authorize(link);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while !marker.is_file() {
        assert_eq!(
            child.try_wait().unwrap(),
            None,
            "writer exited before the second change"
        );
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("writer did not reach the second change");
        }
        if !answered && sent.is_file() {
            link.round_now().unwrap();
            answered = true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let busy = matches!(UbiStore::open(), Err(UbiError::Busy));
    child.kill().unwrap();
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    assert!(answered);
    assert!(busy, "another writer could open the volume");
    link.round_now().unwrap();
    assert!(
        bootctl::SupervisorReport::read()
            .unwrap()
            .committed()
            .is_none()
    );
}

type Observer = (std::process::Child, String, String);

const SERVICE_PORT: &str = "26174";

fn start_observer(samples: u8, cannoli: bool) -> Observer {
    let count = samples.to_string();
    if samples > 1 {
        launch_observer(cannoli, &["--samples", &count])
    } else {
        launch_observer(cannoli, &[])
    }
}

fn piped_observer(pin: &str, bytes: &[u8], options: &[&str]) -> std::process::Child {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("/observe-cannoli")
        .args(["--cannoli-read-only", "--seed-stdin", pin])
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child
}

fn observer_port(server: &mut std::process::Child) -> String {
    use std::io::{BufRead, BufReader};
    let mut port = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    port.trim().to_owned()
}

fn start_service() -> Observer {
    let device = common::device_key(7);
    let pin = bootctl::identity::hex(&device.verifying_key().to_bytes());
    let mut child = piped_observer(
        &pin,
        &device.to_bytes(),
        &["--listen-loopback", SERVICE_PORT],
    );
    let port = observer_port(&mut child);
    assert_eq!(port, SERVICE_PORT);
    (child, pin, port)
}

fn check_enrollment(running: &bootctl::RunningSystem) {
    use std::process::{Command, Stdio};
    let dir = "/run/boot-enrollment";
    let created = Command::new("/controller")
        .args(["init-boot-key", dir])
        .output()
        .unwrap();
    assert!(created.status.success() && created.stderr.is_empty());
    let public = fs::read_to_string(format!("{dir}/boot.pub")).unwrap();
    let pin = public.strip_suffix('\n').unwrap();
    assert!(bootctl::identity::unhex::<32>(pin).is_some());
    assert!(created.stdout == public.as_bytes());
    let path = format!("{dir}/boot.seed");
    let seed = fs::read(&path).unwrap();
    assert_eq!(seed.len(), 32);
    let regular = Command::new("/observe-cannoli")
        .args(["--cannoli-read-only", "--seed-stdin", pin])
        .stdin(Stdio::from(fs::File::open(&path).unwrap()))
        .output()
        .unwrap();
    assert_eq!(regular.status.code(), Some(1));
    assert!(regular.stdout.is_empty());
    assert!(String::from_utf8_lossy(&regular.stderr).contains("expected a pipe or socket"));
    fs::remove_file(path).unwrap();
    fs::remove_file(format!("{dir}/boot.pub")).unwrap();
    fs::remove_dir(dir).unwrap();
    let mut wrong = seed.clone();
    wrong[0] ^= 1;
    let mut long = seed.clone();
    long.push(0);
    for (bytes, reason) in [
        (&seed[..31], "failed to fill whole buffer"),
        (&long[..], "expected exactly 32 seed bytes"),
        (&wrong[..], "seed does not match the pinned public key"),
    ] {
        let refusal = piped_observer(pin, bytes, &[]).wait_with_output().unwrap();
        assert_eq!(refusal.status.code(), Some(1));
        assert!(refusal.stdout.is_empty());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains(reason));
    }
    if !ha_bridge() {
        use std::io::Write;
        let mut stalled = Command::new("/observe-cannoli")
            .args(["--cannoli-read-only", "--seed-stdin", pin])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut held = stalled.stdin.take().unwrap();
        held.write_all(&seed).unwrap();
        let started = std::time::Instant::now();
        let refusal = stalled.wait_with_output().unwrap();
        drop(held);
        assert!(started.elapsed().as_secs() < 20);
        assert_eq!(refusal.status.code(), Some(1));
        assert!(refusal.stdout.is_empty());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains("pipe input timed out"));
    }
    let mut server = piped_observer(pin, &seed, &[]);
    let port = observer_port(&mut server);
    let (status, reply) = ask_observer((server, pin.to_owned(), port));
    assert!(status.success() && reply.status.success());
    check_sample(
        &String::from_utf8(reply.stdout).unwrap(),
        running,
        "other-slot",
        "2",
    );
    assert!(!Path::new("/run/observe.key").exists());
    assert_flash_changes(0);
    println!(
        "\nLAB controller enrollment slot={} pin=verified short=refused long=refused mismatch=refused regular=refused writes=0",
        running.boot().slot
    );
    check_stdio(running, pin, &seed);
    if fs::read_to_string("/proc/cmdline")
        .unwrap()
        .split_whitespace()
        .any(|arg| arg == "lab.dropbear=1")
    {
        dropbear::check(running, pin, &seed);
        println!(
            "\nLAB controller dropbear slot={} signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0",
            running.boot().slot
        );
    }
}

fn ask_stdio(pin: &str, seed: &[u8], query: &[u8]) -> std::process::Output {
    use std::io::{ErrorKind, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new("/observe-cannoli")
        .args(["--cannoli-read-only", "--query-stdin", pin])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(&[seed, query].concat());
    if let Err(error) = sent {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
    child.wait_with_output().unwrap()
}

fn check_stdio(running: &bootctl::RunningSystem, pin: &str, seed: &[u8]) {
    use bootctl::identity::{hex, unhex};
    let before = raw_copies();
    let current = bootctl::record::parse(&selection::initial(running)).unwrap();
    let device = unhex::<32>(pin).unwrap();
    let mut answers = Vec::new();
    for _ in 0..2 {
        let observation = bootctl::remote::probe_via(&device, |query| {
            let output = ask_stdio(pin, seed, &query);
            assert_eq!(output.status.code(), Some(0));
            assert!(output.stderr.is_empty());
            let signed: [u8; 320] = output
                .stdout
                .try_into()
                .map_err(|_| std::io::Error::other("expected exactly 320 signed bytes"))?;
            answers.push(signed);
            Ok(signed)
        })
        .unwrap();
        assert_eq!(observation.seen.running, *running);
        assert!(!observation.seen.committed && !observation.seen.undecided);
        assert_eq!(observation.current, Some(current));
    }
    assert!(answers[0] != answers[1]);

    let refuse = |seed: &[u8], query: &[u8], reason: &str| {
        let output = ask_stdio(pin, seed, query);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        for secret in [seed, hex(seed).as_bytes()] {
            assert!(!output.stderr.windows(secret.len()).any(|w| w == secret));
        }
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "the refusal did not report: {reason}"
        );
    };
    let mut query = [7; 40];
    query[..8].copy_from_slice(b"ODREAD2\n");
    let mut header = query;
    header[..8].copy_from_slice(b"ODBOOT2\n");
    let mut long = query.to_vec();
    long.push(0);
    let mut wrong = seed.to_vec();
    wrong[0] ^= 1;
    refuse(seed, &header, "boot observation refused");
    refuse(&wrong, &query, "seed does not match the pinned public key");
    refuse(seed, &[], "failed to fill whole buffer");
    refuse(seed, &query[..39], "failed to fill whole buffer");
    refuse(seed, &long, "expected exactly 32 seed bytes");
    assert!(before == raw_copies());
    assert_flash_changes(0);

    nand::detach();
    nand::ctl("reg ubi0 2027 0");
    nand::attach();
    nand::settle();
    nand::ctl("logreset");
    refuse(seed, &query, "/sys/class/mtd/mtd7/flags");
    assert!(before == raw_copies());
    assert_flash_changes(0);
    nand::detach();
    attach_read_only();
    assert!(before == raw_copies());
    assert_flash_changes(0);
    println!(
        "\nLAB controller stdio slot={} signed=2 invalid=refused writable=refused writes=0",
        running.boot().slot
    );
}

fn launch_observer(cannoli: bool, options: &[&str]) -> Observer {
    use bootctl::identity::hex;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::{Command, Stdio};
    let device = common::device_key(7);
    let path = "/run/observe.key";
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(&device.to_bytes()).unwrap();
    drop(file);
    let mut command = if cannoli {
        let mut cmd = Command::new("/observe-cannoli");
        cmd.arg("--cannoli-read-only");
        cmd
    } else {
        Command::new("/observe")
    };
    command.arg(path).args(options);
    let mut server = command.stdout(Stdio::piped()).spawn().unwrap();
    let port = observer_port(&mut server);
    fs::remove_file(path).unwrap();
    (server, hex(&device.verifying_key().to_bytes()), port)
}

fn query_boot(cannoli: bool) -> (std::process::ExitStatus, std::process::Output) {
    ask_observer(start_observer(1, cannoli))
}

fn ask_observer(
    (mut server, device, port): Observer,
) -> (std::process::ExitStatus, std::process::Output) {
    let output = probe_observer(&device, &port);
    (server.wait().unwrap(), output)
}

fn probe_observer(device: &str, port: &str) -> std::process::Output {
    std::process::Command::new("/controller")
        .args(["observe-boot", device, port])
        .output()
        .unwrap()
}

fn check_service(service: &mut Observer, running: &bootctl::RunningSystem) {
    let output = probe_observer(&service.1, &service.2);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json = String::from_utf8(output.stdout).unwrap();
    check_sample(&json, running, "other-slot", "2");
    assert_eq!(service.0.try_wait().unwrap(), None);
    assert_flash_changes(0);
}

fn disturb_service(port: u16, query: &[u8], disconnect: bool) {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Ipv4Addr, TcpStream};
    use std::time::Duration;

    let limit = Duration::from_secs(8);
    let mut socket =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), limit).unwrap();
    socket.set_read_timeout(Some(limit)).unwrap();
    socket.set_write_timeout(Some(limit)).unwrap();
    socket.write_all(query).unwrap();
    if disconnect {
        return;
    }
    match socket.read(&mut [0]) {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
    }
}

fn wait_for_refusal((mut server, _, _): Observer) {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = server.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            server.kill().unwrap();
            server.wait().unwrap();
            panic!("the observer kept serving after a storage refusal");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1));
}

fn stop_service((mut server, _, _): Observer) {
    use std::os::unix::process::ExitStatusExt;

    assert_eq!(server.try_wait().unwrap(), None);
    server.kill().unwrap();
    assert_eq!(server.wait().unwrap().signal(), Some(libc::SIGKILL));
}

fn check_observation(running: &bootctl::RunningSystem, standing: &str, seq: &str) {
    let (status, output) = query_boot(false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(status.success());
    let json = String::from_utf8(output.stdout).unwrap();
    check_sample(&json, running, standing, seq);
}

fn check_sample(json: &str, running: &bootctl::RunningSystem, standing: &str, seq: &str) {
    use bootctl::identity::hex;
    assert!(
        json.contains(&format!(r#""boot_id":"{}""#, hex(running.boot_id()))),
        "{json}"
    );
    assert!(
        json.contains(&format!(
            r#""boot_seq":2,"current_seq":{seq},"standing":"{standing}""#
        )),
        "{json}"
    );
}

const READ_SOCKET: &str = "/run/boot-read.sock";

fn relay_sample(port: u16, slot: bootctl::Slot, step: u64) {
    use bootctl::confirm::SIGNED_STATEMENT_BYTES;
    use bootctl::identity::{hex, unhex};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, Shutdown, TcpStream};
    use std::time::Duration;

    let mut console = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/console")
        .unwrap();
    writeln!(console, "ODHA ready {slot} {step}").unwrap();
    let mut line = [0; 81];
    console.read_exact(&mut line).unwrap();
    assert_eq!(line[80], b'\n');
    let query = unhex::<40>(std::str::from_utf8(&line[..80]).unwrap()).unwrap();
    assert_eq!(&query[..8], b"ODREAD2\n");
    let limit = Duration::from_secs(8);
    let mut socket =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), limit).unwrap();
    socket.set_read_timeout(Some(limit)).unwrap();
    socket.set_write_timeout(Some(limit)).unwrap();
    socket.write_all(&query).unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    if step == 4 {
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        writeln!(console, "ODHA refused").unwrap();
        return;
    }
    let mut answer = [0; SIGNED_STATEMENT_BYTES];
    socket.read_exact(&mut answer).unwrap();
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    writeln!(console, "ODHA answer {}", hex(&answer)).unwrap();
}

fn observe_boot(
    running: &bootctl::RunningSystem,
    changes: u64,
    standing: &str,
    seq: &str,
    relay: Option<u16>,
) {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let before = raw_copies();
    let mut stream = UnixStream::connect(READ_SOCKET).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(18)))
        .unwrap();
    stream.write_all(b"observe\n").unwrap();
    let mut json = String::new();
    stream.read_to_string(&mut json).unwrap();
    let key = bootctl::identity::hex(&common::device_key(7).verifying_key().to_bytes());
    assert!(
        json.starts_with(&format!(
            "{{\"ok\":true,\"device\":\"{key}\",\"observation\":{{"
        )),
        "{json}"
    );
    check_sample(&json, running, standing, seq);
    if let Some(port) = relay {
        let slot = running.boot().slot;
        relay_sample(port, slot, changes);
    }
    assert_eq!(before, raw_copies());
    assert_flash_changes(changes);
    println!("LAB controller observation={standing} current_seq={seq} extra_writes=0");
}

fn ha_bridge() -> bool {
    let bridge = std::env::var("OPENDOT_HA").as_deref() == Ok("1");
    assert_eq!(
        bridge,
        fs::read_to_string("/proc/cmdline")
            .unwrap()
            .split_whitespace()
            .any(|arg| arg == "lab.ha=1")
    );
    bridge
}

fn attach_read_only() {
    nand::ctl("reg ubi0 2027 1");
    nand::attach();
    nand::settle();
    nand::ctl("logreset");
    assert_eq!(
        fs::read_to_string("/sys/class/ubi/ubi0/ro_mode").unwrap(),
        "1\n"
    );
}

fn check_session_identity(running: &bootctl::RunningSystem) {
    use std::process::Command;
    let fixture = "/run/session-fit";
    let original = running.build().fit_sha256;
    fs::write(fixture, original).unwrap();
    assert!(
        Command::new("/bin/mount")
            .args([
                "-o",
                "bind",
                fixture,
                "/sys/firmware/devicetree/base/chosen/opendot,fit-sha256"
            ])
            .status()
            .unwrap()
            .success()
    );
    let session = start_observer(2, true);
    let response = Command::new("/controller")
        .args(["observe-boot", &session.1, &session.2])
        .output()
        .unwrap();
    assert!(response.status.success());
    check_sample(
        &String::from_utf8(response.stdout).unwrap(),
        running,
        "other-slot",
        "2",
    );
    let mut changed = original;
    changed[0] ^= 1;
    fs::write(fixture, changed).unwrap();
    let now = bootctl::RunningSystem::read().unwrap();
    assert_eq!(now.build().fit_sha256, changed);
    assert_eq!(now.boot_id(), running.boot_id());
    let (status, response) = ask_observer(session);
    assert_eq!(status.code(), Some(1));
    assert_eq!(response.status.code(), Some(1));
    assert!(response.stdout.is_empty());
    assert!(String::from_utf8_lossy(&response.stderr).contains("UnexpectedEof"));
    fs::write(fixture, original).unwrap();
    assert_eq!(&bootctl::RunningSystem::read().unwrap(), running);
    fs::remove_file(fixture).unwrap();
    assert_flash_changes(0);
}

#[test]
#[ignore = "requires the isolated ARM64 health guest"]
fn read_only_observer() {
    use std::process::Command;
    require_synthetic_guest();
    let running = bootctl::RunningSystem::read().unwrap();
    let initial = selection::initial(&running);
    let mut store = prepare(&initial);
    store.close();
    assert_eq!(unsafe { libc::unshare(libc::CLONE_NEWNS) }, 0);
    assert_eq!(
        unsafe {
            libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            )
        },
        0
    );
    let fixture = "/run/cannoli-compatible";
    fs::write(fixture, b"amazon,cannoli\0mediatek,mt8519\0").unwrap();
    assert!(
        Command::new("/bin/mount")
            .args([
                "-o",
                "bind",
                fixture,
                "/sys/firmware/devicetree/base/compatible"
            ])
            .status()
            .unwrap()
            .success()
    );
    let refused = Command::new("/observe-cannoli")
        .args(["--cannoli-read-only", "/run/absent-seed"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert!(reason.contains("/sys/class/mtd/mtd7/flags"), "{reason}");
    nand::detach();
    attach_read_only();
    assert!(matches!(
        bootctl_ubi::UbiStore::open(),
        Err(bootctl_ubi::UbiError::NotTheLab)
    ));
    slot_check::check(running.boot().slot);
    check_enrollment(&running);
    check_session_identity(&running);
    let (status, output) = query_boot(true);
    assert!(
        status.success() && output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json = String::from_utf8(output.stdout).unwrap();
    check_sample(&json, &running, "other-slot", "2");
    assert!(json.contains(&format!(r#""slot":"{}""#, running.boot().slot)));
    assert!(raw_copies() == [initial.clone(), initial.clone()]);
    assert_flash_changes(0);
    let bridge = ha_bridge();
    let slot = running.boot().slot;
    let mut pending = start_service();
    let port = pending.2.parse().unwrap();
    disturb_service(port, b"ODREAD2", true);
    check_service(&mut pending, &running);
    let mut wrong = [0; 40];
    wrong[..8].copy_from_slice(b"ODBOOT2\n");
    disturb_service(port, &wrong, false);
    check_service(&mut pending, &running);
    if bridge {
        relay_sample(port, slot, 3);
        if slot == bootctl::Slot::A {
            relay_sample(port, slot, 3);
        }
    }
    assert!(raw_copies() == [initial.clone(), initial.clone()]);
    assert_flash_changes(0);
    nand::detach();
    nand::ctl("reg ubi0 2027 0");
    nand::attach();
    nand::settle();
    nand::ctl("logreset");
    if bridge {
        relay_sample(port, slot, 4);
    } else {
        let output = probe_observer(&pending.1, &pending.2);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("UnexpectedEof"));
    }
    wait_for_refusal(pending);
    assert_flash_changes(0);
    nand::detach();
    attach_read_only();
    let mut restarted = start_service();
    check_service(&mut restarted, &running);
    if bridge {
        relay_sample(port, slot, 5);
    }
    disturb_service(port, b"ODREAD2", true);
    for _ in (1 + usize::from(bridge))..16 {
        check_service(&mut restarted, &running);
    }
    let limited = probe_observer(&restarted.1, &restarted.2);
    assert_eq!(limited.status.code(), Some(1));
    assert!(limited.stdout.is_empty());
    stop_service(restarted);
    assert!(raw_copies() == [initial.clone(), initial]);
    assert_flash_changes(0);
    nand::detach();
    nand::ctl("reg ubi0 2027 0");
    fs::remove_file(fixture).unwrap();
    println!(
        "\nLAB controller cannoli slot={} writable=refused signed=yes changed=refused writes=0",
        running.boot().slot
    );
    println!(
        "LAB controller persistent slot={slot} short=tolerated header=tolerated writable=refused restarted={SERVICE_PORT} limit=16 writes=0"
    );
}

#[test]
#[ignore = "requires the isolated ARM64 health guest"]
fn observation_ecc() {
    require_synthetic_guest();
    let running = bootctl::RunningSystem::read().unwrap();
    let initial = selection::initial(&running);
    let mut store = prepare(&initial);
    store.close();
    let expected = [initial.clone(), initial];
    let mut scrubs = 0;
    for copy in 0..2 {
        let peb = nand::peb_of(copy);
        let other = nand::peb_of(1 - copy);
        nand::ctl(&format!("mark {} 1 127", peb + 13));
        let (status, output) = query_boot(false);
        assert_eq!(status.code(), Some(1));
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("UnexpectedEof"));
        assert!(volume::try_copy(copy as usize).is_none());
        nand::ctl(&format!("mark {} 1 0", peb + 13));
        assert_flash_changes(0);
        assert_eq!(nand::peb_of(copy), peb);
        assert_eq!(raw_copies(), expected);
        nand::ctl(&format!("mark {} 1 20", peb + 13));
        check_observation(&running, "other-slot", "2");
        nand::wait_for("observation scrub", || nand::peb_of(copy) != peb);
        nand::settle();
        assert_eq!(nand::peb_of(1 - copy), other);
        assert_flash_changes(1);
        for op in nand::log().iter().filter(|op| op.class == "data") {
            assert_eq!(op.lnum, i64::from(copy));
        }
        scrubs += 1;
        store.audit();
        store.reattach();
        assert_eq!(raw_copies(), expected);
        store.close();
        assert_flash_changes(0);
        println!(
            "LAB controller ecc slot={} copy={copy} unreadable=refused corrected=relocated records=unchanged",
            running.boot().slot
        );
    }
    finish_with_scrubs(store, scrubs);
}

struct TrialGate<'a> {
    listener: std::net::TcpListener,
    running: &'a bootctl::RunningSystem,
    server: Option<dropbear::Reach>,
}

fn pipe_reach(request: &str) -> std::process::Output {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("/reach")
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

impl TrialGate<'_> {
    fn authorize(self, link: &mut health::Watched) {
        use bootctl::{Controller, Ledger, Reply, SupervisorReport, identity::hex, remote};
        use std::io::ErrorKind;
        use std::os::unix::fs::MetadataExt;
        let device = common::device_key(1).verifying_key().to_bytes();
        let mut controller = Controller::new(
            common::controller_key(),
            Ledger::open(Path::new("/tmp/board/controller")).unwrap(),
        );
        self.listener.set_nonblocking(true).unwrap();
        let marker = Path::new("/run/opendot/reachable");
        let before = raw_copies();
        let mut inode = None;
        for lost in [true, false] {
            let mut socket = None;
            common::board::eventually("writer connects for confirmation", || {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        socket = Some(stream);
                        true
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => false,
                    Err(e) => panic!("accept: {e}"),
                }
            });
            link.round_now().unwrap();
            let result =
                remote::decide_with_reach(socket.unwrap(), &mut controller, &device, |id| {
                    assert_eq!(id, self.running.boot_id());
                    let id = hex(id);
                    let request = format!("reach {id}\n");
                    let output = match &self.server {
                        Some(server) => server.send(&request),
                        None => pipe_reach(&request),
                    };
                    assert!(
                        output.status.success() && output.stderr.is_empty(),
                        "reach failed: {}",
                        output.status
                    );
                    assert_eq!(output.stdout, format!("ok {id}\n").as_bytes());
                    let meta = marker.symlink_metadata().unwrap();
                    assert!(meta.is_file() && meta.len() == 0 && meta.nlink() == 1);
                    assert_eq!(*inode.get_or_insert(meta.ino()), meta.ino());
                    assert_eq!(raw_copies(), before);
                    assert_flash_changes(0);
                    if lost {
                        return Err(ErrorKind::ConnectionReset.into());
                    }
                    Ok(())
                });
            if lost {
                assert!(
                    matches!(result,Err(remote::Error::Transport(ref e)) if e.kind()==ErrorKind::ConnectionReset),
                    "{result:?}"
                );
                link.round_now().unwrap();
                common::board::eventually("watchdog sees the remote marker", || {
                    SupervisorReport::read().is_ok_and(|r| {
                        r.confirmed().is_some() && r.feed() && r.committed().is_none()
                    })
                });
            } else {
                assert!(
                    matches!(result, Ok(Reply::Confirm(_))),
                    "no confirmation after retry"
                );
            }
        }
        if let Some(server) = self.server {
            server.finish();
        }
    }
}

fn reach_trial(running: &bootctl::RunningSystem) -> health::Watched {
    use bootctl::{DeviceLink, identity::hex};
    use std::os::unix::fs::symlink;
    use std::process::Command;

    let mut link = health::Watched::launch(running, DeviceLink::default(), false);
    let state = Path::new("/run/opendot");
    let marker = state.join("reachable");
    let before = raw_copies();
    let id = hex(running.boot_id());
    let ask = |request: &str, accept: bool| {
        let reply = pipe_reach(request);
        assert_eq!(reply.status.success(), accept, "{reply:?}");
        if accept {
            assert_eq!(reply.stdout, format!("ok {id}\n").as_bytes());
        } else {
            assert!(reply.stdout.is_empty());
        }
    };
    let request = format!("reach {id}\n");
    let original = fs::read_link(state).unwrap();
    assert_eq!(original, Path::new("/tmp/board/proc/1/root/run/opendot"));
    ask(&request, false);
    assert!(!marker.exists());
    fs::remove_file(state).unwrap();
    fs::create_dir(state).unwrap();
    assert!(
        Command::new("/bin/busybox")
            .args(["mount", "-o", "bind"])
            .arg(&original)
            .arg(state)
            .status()
            .unwrap()
            .success()
    );
    ask(&request.repeat(2), false);
    ask(&format!("reach {}\n", "0".repeat(32)), false);
    fs::rename("/run/opendot-boot-completed", "/run/held-completion").unwrap();
    ask(&request, false);
    fs::rename("/run/held-completion", "/run/opendot-boot-completed").unwrap();
    assert!(!marker.exists());
    symlink("supervisor", &marker).unwrap();
    ask(&request, false);
    assert!(marker.is_symlink());
    fs::remove_file(&marker).unwrap();
    link.round_now().unwrap();
    let ssh = fs::read_to_string("/proc/cmdline")
        .unwrap()
        .split_whitespace()
        .any(|arg| arg == "lab.dropbear=1");
    health::remote::begin(running);
    let gate = TrialGate {
        listener: std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap(),
        running,
        server: ssh.then(|| dropbear::Reach::start(running)),
    };
    assert_eq!(raw_copies(), before);
    assert_flash_changes(0);
    interrupt(&mut link, Some(gate));
    let interrupted = raw_copies();
    ask(&request, true);
    fs::remove_file(&marker).unwrap();
    ask(&request, false);
    assert!(!marker.exists());
    assert_eq!(raw_copies(), interrupted);
    assert_flash_changes(1);
    assert!(
        Command::new("/bin/busybox")
            .arg("umount")
            .arg(state)
            .status()
            .unwrap()
            .success()
    );
    fs::remove_dir(state).unwrap();
    symlink(original, state).unwrap();
    println!(
        "\nLAB controller reach slot={} transport={} stale=refused signed=yes lost=withheld retry=confirmed latched=yes missing=refused precommit_writes=0",
        running.boot().slot,
        if ssh { "dropbear" } else { "pipe" }
    );
    link
}

#[test]
#[ignore = "requires an isolated ARM64 guest with synthetic NAND and agent"]
fn interrupted_trial() {
    use bootctl::txn::{Refusal, TxnError, repair_trial, settle_trial};
    use bootctl::{DeviceLink, RepairReport, RunningSystem};

    require_synthetic_guest();
    let scenario = std::env::var("OPENDOT_EXPECT").unwrap();
    assert!(matches!(scenario.as_str(), "split" | "unsettled"));
    let running = RunningSystem::read().unwrap();
    let slot = running.boot().slot;
    let initial = selection::initial(&running);
    let mut expected = bootctl::record::parse(&initial).unwrap();
    expected.seq = 3;
    expected.active = slot;
    let new = expected.encode().unwrap();
    let mut store = prepare(&initial);
    store.close();
    let bridge = ha_bridge();
    let samples = if bridge {
        assert_eq!(scenario, "split");
        6
    } else if scenario == "split" {
        3
    } else {
        2
    };
    let (mut observer, device, port) = start_observer(samples, false);
    let relay = bridge.then(|| port.parse::<u16>().unwrap());
    let mut adapter = std::process::Command::new("/controller")
        .args(["serve-boot", READ_SOCKET, &device, &port])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Read;
    let mut ready = [0; 6];
    adapter
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    assert_eq!(&ready, b"ready\n");
    observe_boot(&running, 0, "other-slot", "2", relay);
    let mut link = if scenario == "split" && !bridge {
        reach_trial(&running)
    } else {
        let mut link = health::Watched::start(&running, DeviceLink::default());
        health::remote::begin(&running);
        interrupt(&mut link, None);
        link
    };
    nand::wait_for("the first copy's old block", || nand::status("log") >= 4);
    assert_flash_changes(1);
    observe_boot(&running, 1, "undecided", "null", relay);
    store.reopen();
    store.changes += 1;
    let divergent = checkpoint(&mut store, 1);
    assert_eq!(divergent, [initial, new.clone()]);
    selection::verify(&divergent, &running, true);
    health::remote::check(&running, &mut store, bootctl::Reply::Undecided);
    assert_eq!(
        settle_trial(&mut store, &running, &mut link),
        Err(TxnError::Refused(Refusal::RecordsDiverge))
    );
    assert_flash_changes(1);
    assert_eq!(raw_copies(), divergent);
    for (offset, mode) in [(1, "fail"), (0, "ecc"), (3, "ecc"), (2, "fail")] {
        let fired = store.read_faults_fired;
        store.read_fault = Some(volume::ReadFault {
            at: store.ops + offset,
            mode,
            count: 1000,
        });
        assert_eq!(
            repair_trial(&mut store, &running),
            Err(TxnError::Refused(Refusal::Unreadable))
        );
        assert!(store.read_faults_fired > fired);
        assert_eq!(store.changes, 1);
        assert_flash_changes(1);
        assert_eq!(raw_copies(), divergent);
    }
    assert_eq!(checkpoint(&mut store, 1), divergent);
    println!("LAB recovery read_errors=4 extra_writes=0 copies=2,3");
    if scenario == "split" {
        assert_eq!(
            repair_trial(&mut store, &running).unwrap(),
            RepairReport::Repaired { lnum: 0, seq: 3 }
        );
        let repaired = checkpoint(&mut store, 2);
        assert_eq!(repaired, [new.clone(), new]);
        observe_boot(&running, 2, "committed", "3", relay);
        let report = settle_trial(&mut store, &running, &mut link).unwrap();
        report.settled.unwrap();
        assert_eq!(report.record, expected);
        health::remote::check(&running, &mut store, bootctl::Reply::Committed);
        link.check_deadline(true, 0);
        selection::verify(&repaired, &running, true);
    } else {
        link.check_deadline(false, 0);
        assert_eq!(checkpoint(&mut store, 1), divergent);
        selection::verify(&divergent, &running, true);
    }
    assert!(observer.wait().unwrap().success());
    adapter.kill().unwrap();
    adapter.wait().unwrap();
    fs::remove_file(READ_SOCKET).unwrap();
    finish(store);
    println!(
        "LAB trial scenario={scenario} writer=killed copies=2,3 early_settlement=refused watchdog_slot={slot}"
    );
}
