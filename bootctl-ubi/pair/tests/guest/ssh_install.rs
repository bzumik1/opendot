use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bootctl::{
    BuildIdentity, Slot, SystemId,
    identity::{hex, unhex},
};
use otactl::approved::Package;
use sha2::{Digest, Sha256};

use crate::{
    groups::smalls,
    install,
    lab::{self, Rig},
    nand, trust,
    volumes::Part,
};

const HOST: &str = "/run/ssh-host";
const AUTH: &str = "/root/.ssh/authorized_keys";

fn line() -> String {
    let mut line = String::new();
    io::stdin().lock().take(2100).read_line(&mut line).unwrap();
    assert!(line.ends_with('\n') && line.is_ascii());
    line.pop();
    line
}

fn setup() {
    for args in [&["stty", "-echo"][..], &["ifconfig", "lo", "up"]] {
        assert!(
            Command::new("/bin/busybox")
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let generated = Command::new("/usr/bin/dropbearkey")
        .args(["-t", "ed25519", "-f", HOST])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let public = fs::read_to_string(format!("{HOST}.pub")).unwrap();
    let mut fields = public.split_whitespace();
    assert_eq!(fields.next(), Some("ssh-ed25519"));
    println!("ODSSH host {}", fields.next().unwrap());
    let client = line();
    let blob = client.strip_prefix("client ").unwrap();
    assert_eq!(blob.len(), 68);
    assert!(
        blob.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
    );
    let mut keys = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(AUTH)
        .unwrap();
    writeln!(
        keys,
        "restrict,command=\"/usr/bin/opendot-ubi-install --receive\" ssh-ed25519 {blob}"
    )
    .unwrap();
}

fn relay(cut: bool) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut local = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, remote) = listener.accept().unwrap();
    assert_eq!(remote, local.local_addr().unwrap());
    drop(listener);
    local.set_nodelay(true).unwrap();
    local
        .set_read_timeout(Some(Duration::from_millis(5)))
        .unwrap();
    local
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let server = Command::new("/usr/sbin/dropbear")
        .args(["-i", "-s", "-E", "-j", "-k", "-r", HOST])
        .stdin(OwnedFd::from(peer.try_clone().unwrap()))
        .stdout(OwnedFd::from(peer))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut count = 0;
    let mut buf = [0; 4096];
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(90));
        match local.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => println!("ODSSH io {}", hex(&buf[..n])),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                println!("ODSSH io -")
            }
            Err(e) => panic!("Dropbear read: {e}"),
        }
        let reply = line();
        let data = reply.strip_prefix("io ").unwrap();
        match data {
            "eof" => break,
            "-" => continue,
            _ => {}
        }
        assert!(data.len() <= 2048 && data.len().is_multiple_of(2));
        for (i, pair) in data.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            buf[i] = unhex::<1>(std::str::from_utf8(pair).unwrap()).unwrap()[0];
        }
        local.write_all(&buf[..data.len() / 2]).unwrap();
        count += data.len() / 2;
        if cut && count >= 96 * 1024 {
            assert!(lab::marker(
                crate::lab::records()[0].active.other(),
                Part::System
            ));
            break;
        }
    }
    drop(local);
    println!("ODSSH closed");
    let output = server.wait_with_output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    if !log.contains("Pubkey auth succeeded for 'root'") {
        println!("LAB unauthenticated bytes={count} status={}", output.status);
        for line in log
            .lines()
            .filter(|line| !line.contains("SHA256") && !line.contains("key "))
        {
            println!("LAB Dropbear {line}");
        }
        panic!("Dropbear did not authenticate the test client");
    }
    if cut {
        assert!(count >= 96 * 1024);
    }
    nand::settle();
}

fn check(target: Slot) {
    let [active, old, _] = smalls();
    let mut rig = Rig::new(active, old, target);
    let running = install::identity(&rig);
    let new = Package {
        fit_bytes: 70001,
        identity: BuildIdentity {
            fit_sha256: Sha256::digest(vec![0x39; 70001]).into(),
            system: SystemId {
                bytes: 131072,
                sha256: Sha256::digest(vec![0x5a; 131072]).into(),
            },
        },
    };
    let pin = hex(&trust::keys().1.to_bytes());
    let list = trust::signed(&[active, old, new]);
    fs::write("/etc/opendot/approver.pub", format!("{pin}\n")).unwrap();
    fs::write("/run/opendot/approved", &list).unwrap();
    let transfer = |mode: &str, seq: u32| {
        nand::settle();
        nand::ctl("logreset");
        println!(
            "ODSSH request {mode} {target} {} {seq} {pin} {}",
            hex(running.boot_id()),
            hex(&list)
        );
        relay(mode == "cut");
    };
    let before = lab::records()[0].seq;
    transfer("cut", before);
    lab::outage();
    let partial = install::unmarked(&rig, &new, "SSH interrupted");
    assert_eq!(partial.system, lab::Held::Torn);
    let seq = lab::records()[0].seq;
    assert_eq!(seq, bootctl::seq::next(before));
    transfer("install", seq);
    install::ordered(target, false);
    let record = lab::records()[0];
    assert_eq!(lab::records(), [record; 2]);
    assert_eq!(record.seq, bootctl::seq::next(seq));
    assert_eq!(rig.check(&new).name(), "New/New/bootable");
    let copies = lab::cache_copies();
    transfer("replay", seq);
    assert!(nand::log().iter().all(|op| op.class == "read"));
    assert!(copies == lab::cache_copies());
    lab::outage();
    assert_eq!(rig.check(&new).name(), "New/New/bootable");
    rig.finish();
    lab::configure(&rig.dir, &[active, old, new]);
    assert_eq!(fs::read(rig.dir.join("approved")).unwrap(), list);
    rig.old = new;
    crate::groups::switch_using(&mut rig, lab::trial);
    assert_eq!(rig.active, new);
    crate::groups::switch_using(&mut rig, lab::rollback);
    assert_eq!(rig.active, active);
    assert_eq!(rig.target, target);
    println!(
        "LAB SSH slot={target} interrupted=torn retry=verified replay=writes-0 confirmed=yes rollback=yes active={}",
        record.active
    );
}

pub fn run() -> String {
    setup();
    install::with_identity(check);
    for file in [
        AUTH,
        HOST,
        "/run/ssh-host.pub",
        "/etc/opendot/approver.pub",
        "/run/opendot/approved",
        bootctl::identity::RUNNING_SYSTEM_FILE,
    ] {
        fs::remove_file(file).unwrap();
    }
    "installs=2 interrupted=2 replays=2 replay_writes=0 confirmations=2 rollbacks=2".into()
}
