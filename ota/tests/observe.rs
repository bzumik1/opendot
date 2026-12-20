use std::fs;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::{Command, Output};
use std::thread;

use bootctl::confirm::{SigningKey, VerifyingKey};
use bootctl::identity::hex;
use bootctl::mem::MemStore;
use bootctl::record::{FLAG_FALLBACK_ALLOWED, FLAG_SLOT_A_BOOTABLE, FLAG_SLOT_B_BOOTABLE};
use bootctl::remote;
use bootctl::{Record, RunningSystem, Slot, Snapshot};

const FIT: [u8; 32] = [0x5a; 32];
const SYSTEM: [u8; 32] = [0xb2; 32];
const OTHER_BUILD: [u8; 8] = [0xa1; 8];

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn public(key: &SigningKey) -> String {
    hex(&key.verifying_key().to_bytes())
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_opendot-ota-controller"))
        .args(args)
        .output()
        .unwrap()
}

fn running(reason: &str, trial: bool, fail_count: u32, seq: u32) -> RunningSystem {
    let reason = format!("{reason}\0");
    let trial = u32::from(trial).to_be_bytes();
    let fail_count = fail_count.to_be_bytes();
    let seq = seq.to_be_bytes();
    let boot_id = "01020304-0506-4708-890a-0b0c0d0e0f10";
    RunningSystem::from_parts(
        |name| match name {
            "opendot,slot" => Some(b"b\0".as_slice()),
            "opendot,boot-reason" => Some(reason.as_bytes()),
            "opendot,trial" => Some(&trial),
            "opendot,fail-count" => Some(&fail_count),
            "opendot,record-seq" => Some(&seq),
            "opendot,fit-sha256" => Some(&FIT),
            _ => None,
        },
        boot_id,
        &format!(
            "format 1\nboot-id {boot_id}\nslot b\nslot-policy uboot\nbytes 73728\nsha256 {}\n",
            hex(&SYSTEM)
        ),
    )
    .unwrap()
}

fn copy(seq: u32, active: Slot) -> Vec<u8> {
    Record {
        seq,
        active,
        flags: FLAG_SLOT_A_BOOTABLE | FLAG_SLOT_B_BOOTABLE | FLAG_FALLBACK_ALLOWED,
        max_fail: 3,
        commit_time: 0,
        build_id: [OTHER_BUILD, SYSTEM[..8].try_into().unwrap()],
    }
    .encode()
    .unwrap()
}

fn observe(pinned: &SigningKey, system: RunningSystem, copies: [Vec<u8>; 2]) -> Output {
    let [first, second] = copies;
    let snapshot = Snapshot::load(&mut MemStore::with_copies(first, second));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        remote::report(socket, &key(1), &system, &snapshot)
    });
    cli(&["observe-boot", &public(pinned), &port])
}

fn expected(
    reason: &str,
    fail_count: u32,
    boot_seq: u32,
    current_seq: &str,
    standing: &str,
) -> String {
    format!(
        "{{\"boot_id\":\"0102030405064708890a0b0c0d0e0f10\",\"slot\":\"b\",\
         \"reason\":\"{reason}\",\"fail_count\":{fail_count},\"boot_seq\":{boot_seq},\
         \"current_seq\":{current_seq},\"standing\":\"{standing}\",\
         \"build\":{{\"fit_sha256\":\"{}\",\"system_bytes\":73728,\"system_sha256\":\"{}\"}}}}\n",
        hex(&FIT),
        hex(&SYSTEM)
    )
}

#[track_caller]
fn assert_printed(output: &Output, line: &str) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), line);
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[track_caller]
fn assert_refused(output: &Output, why: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(why), "{stderr}");
}

#[test]
fn consistent_records_report_the_current_sequence_and_standing() {
    let committed = copy(8, Slot::B);
    assert_printed(
        &observe(
            &key(1),
            running("trial", true, 0, 7),
            [committed.clone(), committed],
        ),
        &expected("trial", 0, 7, "8", "committed"),
    );
    let elsewhere = copy(7, Slot::A);
    assert_printed(
        &observe(
            &key(1),
            running("fallback", false, 3, 7),
            [elsewhere.clone(), elsewhere],
        ),
        &expected("fallback", 3, 7, "7", "other-slot"),
    );
}

#[test]
fn split_records_report_no_current_sequence() {
    for copies in [
        [copy(8, Slot::B), copy(7, Slot::A)],
        [copy(7, Slot::A), copy(8, Slot::B)],
    ] {
        assert_printed(
            &observe(&key(1), running("normal", false, 1, 8), copies),
            &expected("normal", 1, 8, "null", "undecided"),
        );
    }
}

#[test]
fn a_device_with_another_key_is_refused() {
    let committed = copy(8, Slot::B);
    assert_refused(
        &observe(
            &key(2),
            running("normal", false, 0, 8),
            [committed.clone(), committed],
        ),
        "observation failed",
    );
}

#[test]
fn invalid_arguments_are_refused_without_connecting() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let good = public(&key(1));
    let mut off_curve = [0; 32];
    off_curve[0] = 2;
    assert!(VerifyingKey::from_bytes(&off_curve).is_err());

    for args in [
        &["observe-boot"][..],
        &["observe-boot", &good],
        &["observe-boot", &good, &port, "extra"],
    ] {
        assert_refused(&cli(args), "usage:");
    }
    for bad in [
        "",
        &good[..62],
        &format!("{good}00"),
        &"AB".repeat(32),
        &"zz".repeat(32),
        &hex(&off_curve),
    ] {
        assert_refused(&cli(&["observe-boot", bad, &port]), "PUBLIC_KEY_HEX");
    }
    for bad in [
        "",
        "0",
        "65536",
        "-1",
        &format!("+{port}"),
        &format!("0{port}"),
        &format!("{}:{port}", Ipv4Addr::LOCALHOST),
    ] {
        assert_refused(&cli(&["observe-boot", &good, bad]), "PORT");
    }
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[test]
fn a_failed_observation_leaves_no_files() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("observe-boot-cwd");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir(&directory).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    thread::spawn(move || drop(listener.accept()));
    let output = Command::new(env!("CARGO_BIN_EXE_opendot-ota-controller"))
        .args(["observe-boot", &public(&key(1)), &port])
        .current_dir(&directory)
        .output()
        .unwrap();
    assert_refused(&output, "observation failed");
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
}

#[test]
fn the_read_only_socket_samples_again_and_never_takes_orders() {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = std::env::temp_dir().join(format!("observe-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let socket = dir.join("read.sock");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let device = public(&key(1));
    let port = listener.local_addr().unwrap().port().to_string();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_opendot-ota-controller"))
            .current_dir(&dir)
            .arg("serve-boot")
            .arg(&socket)
            .args([&device, &port])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut ready = [0; 6];
    server
        .0
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    assert_eq!(&ready, b"ready\n");
    let ask = |request: &[u8]| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request).unwrap();
        let mut line = String::new();
        stream.read_to_string(&mut line).unwrap();
        line
    };
    assert_eq!(
        ask(b"install\n"),
        "{\"ok\":false,\"error\":\"malformed\"}\n"
    );
    assert_eq!(
        socket.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    let mut first = UnixStream::connect(&socket).unwrap();
    first
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    first.write_all(b"observe\n").unwrap();
    let (mut stalled, _) = listener.accept().unwrap();
    stalled
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut query = Vec::new();
    stalled.read_to_end(&mut query).unwrap();
    assert_eq!(query.len(), 40);
    let mut other = UnixStream::connect(&socket).unwrap();
    other
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(other.read(&mut [0]).unwrap(), 0);
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    drop(stalled);
    let mut refused = String::new();
    first.read_to_string(&mut refused).unwrap();
    assert_eq!(refused, "{\"ok\":false,\"error\":\"unavailable\"}\n");
    let worker = thread::spawn(move || {
        for (seq, seed) in [(7, 1), (8, 2), (9, 1)] {
            let (socket, _) = listener.accept().unwrap();
            let raw = copy(seq, Slot::B);
            let snapshot = Snapshot::load(&mut MemStore::with_copies(raw.clone(), raw));
            remote::report(
                socket,
                &key(seed),
                &running("normal", false, 0, seq),
                &snapshot,
            )
            .unwrap();
        }
    });
    for seq in [7, 8, 9] {
        let answer = ask(b"observe\n");
        if seq == 8 {
            assert_eq!(answer, "{\"ok\":false,\"error\":\"unavailable\"}\n");
        } else {
            let expected = expected("normal", 0, seq, &seq.to_string(), "committed");
            assert_eq!(
                answer,
                format!(
                    "{{\"ok\":true,\"device\":\"{device}\",\"observation\":{}}}\n",
                    expected.trim_end()
                )
            );
        }
    }
    worker.join().unwrap();
    drop(server);
    fs::remove_file(socket).unwrap();
    fs::remove_dir(dir).unwrap();
}
