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

fn setup(control: bool) {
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
    let valid = |blob: &str| {
        blob.len() == 68
            && blob
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
    };
    let client = line();
    let blob = client.strip_prefix("client ").unwrap();
    assert!(valid(blob));
    let control_blob = control.then(|| {
        let line = line();
        let blob = line.strip_prefix("control-key ").unwrap().to_owned();
        assert!(valid(&blob));
        blob
    });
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
    if let Some(blob) = control_blob {
        fs::write(
            "/run/control-auth",
            format!("restrict,command=\"/bin/sh /run/control\" ssh-ed25519 {blob}\n"),
        )
        .unwrap();
        fs::write(
            "/run/control",
            r#"set -eu
test "$SSH_ORIGINAL_COMMAND" = "/usr/bin/opendot-lab-control --stdio"
/bin/busybox head -c 1025 >/run/request
: >/run/control-ready
n=0
while [ ! -f /run/control-answer ]; do
    n=$((n + 1))
    [ "$n" -le 400 ] || exit 1
    /bin/busybox sleep 0.05
done
/bin/busybox cat /run/control-answer
"#,
        )
        .unwrap();
    }
}

type Control<'a> = dyn FnMut(&[u8]) -> Option<Vec<u8>> + 'a;

fn relay(cut: bool, held: Option<&str>, mut control: Option<&mut Control<'_>>) {
    let original = fs::read_to_string(AUTH).unwrap();
    if control.is_some() {
        assert!(!cut && held.is_none());
        fs::write(AUTH, fs::read("/run/control-auth").unwrap()).unwrap();
    }
    if held.is_some() {
        fs::write(
            "/run/hold",
            r#"set -eu
/usr/bin/opendot-ubi-install --receive | {
    IFS= read -r first
    echo "$first"
    /bin/busybox cat >/run/receipt
    : >/run/held
    while [ ! -f /run/release ]; do /bin/busybox sleep 1; done
}
"#,
        )
        .unwrap();
        fs::write(
            AUTH,
            original.replace(
                "/usr/bin/opendot-ubi-install --receive",
                "/bin/sh /run/hold",
            ),
        )
        .unwrap();
    }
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
        if let Some(expected) = held
            && std::path::Path::new("/run/held").exists()
        {
            assert_eq!(fs::read_to_string("/run/receipt").unwrap(), expected);
            let records = lab::records();
            assert_eq!(records.len(), 2);
            assert_eq!(records[0], records[1]);
            assert_eq!(records[0].seq, 4);
            assert_eq!(records[0].active, Slot::A);
            assert!(records[0].is_bootable(Slot::B));
            println!("ODSSH held");
            assert_eq!(line(), "killed");
            fs::write("/run/release", []).unwrap();
            break;
        }
        if let Some(handle) = &mut control
            && std::path::Path::new("/run/control-ready").exists()
        {
            fs::remove_file("/run/control-ready").unwrap();
            let request = fs::read("/run/request").unwrap();
            assert!(request.len() <= 1024 && request.is_ascii());
            let answer = handle(&request).unwrap_or_default();
            fs::write("/run/control-pending", answer).unwrap();
            fs::rename("/run/control-pending", "/run/control-answer").unwrap();
        }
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
    if held.is_some() {
        fs::write(AUTH, &original).unwrap();
        for path in ["/run/hold", "/run/held", "/run/receipt", "/run/release"] {
            fs::remove_file(path).unwrap();
        }
    }
    if cut {
        assert!(count >= 96 * 1024);
    }
    if control.is_some() {
        fs::write(AUTH, original).unwrap();
        for path in ["/run/request", "/run/control-answer"] {
            fs::remove_file(path).unwrap();
        }
    }
    nand::settle();
}

fn payload() -> Package {
    Package {
        fit_bytes: 70001,
        identity: BuildIdentity {
            fit_sha256: Sha256::digest(vec![0x39; 70001]).into(),
            system: SystemId {
                bytes: 131072,
                sha256: Sha256::digest(vec![0x5a; 131072]).into(),
            },
        },
    }
}

fn provision(list: &[u8]) -> String {
    let pin = hex(&trust::keys().1.to_bytes());
    fs::write("/etc/opendot/approver.pub", format!("{pin}\n")).unwrap();
    fs::write("/run/opendot/approved", list).unwrap();
    pin
}

fn stall_eof(order: bootctl::install::Install, transfer: impl FnOnce()) {
    let original = fs::read_to_string(AUTH).unwrap();
    fs::write(
        "/run/stall",
        r#"{
    /bin/busybox tee /run/input || exit 1
    : >/run/input-ended
    /bin/busybox head -n 1 /run/input | /usr/bin/opendot-ubi-install --receive >/run/second-out 2>/run/second-error
    echo "$?" >/run/second-status
    while [ ! -f /run/status ]; do /bin/busybox sleep 1; done
} | {
    /usr/bin/opendot-ubi-install --receive 2>/run/error
    status=$?
    echo "$status" >/run/status
    exit "$status"
}
"#,
    )
    .unwrap();
    fs::write(
        AUTH,
        original.replace(
            "/usr/bin/opendot-ubi-install --receive",
            "/bin/sh /run/stall",
        ),
    )
    .unwrap();
    transfer();
    let modified = |path| fs::metadata(path).unwrap().modified().unwrap();
    let waited = modified("/run/status")
        .duration_since(modified("/run/input-ended"))
        .unwrap();
    assert!((29..45).contains(&waited.as_secs()), "{waited:?}");
    println!(
        "LAB SSH withheld EOF slot={} wait_ms={}",
        order.slot,
        waited.as_millis()
    );
    let input = fs::read("/run/input").unwrap();
    let payload = input.strip_prefix(order.header().as_bytes()).unwrap();
    let (system, fit) = payload.split_at(order.package.identity.system.bytes as usize);
    assert_eq!(fit.len(), order.package.fit_bytes as usize);
    assert_eq!(
        <[u8; 32]>::from(Sha256::digest(system)),
        order.package.identity.system.sha256
    );
    assert_eq!(
        <[u8; 32]>::from(Sha256::digest(fit)),
        order.package.identity.fit_sha256
    );
    assert_eq!(fs::read_to_string("/run/status").unwrap(), "1\n");
    assert!(
        fs::read_to_string("/run/error")
            .unwrap()
            .contains("timed out")
    );
    assert_eq!(fs::read_to_string("/run/second-status").unwrap(), "1\n");
    assert!(fs::read("/run/second-out").unwrap().is_empty());
    assert_eq!(
        fs::read_to_string("/run/second-error").unwrap(),
        "opendot-ubi-install: another writer holds the volume\n"
    );
    fs::write(AUTH, original).unwrap();
    for path in [
        "/run/second-status",
        "/run/second-out",
        "/run/second-error",
        "/run/stall",
        "/run/input",
        "/run/input-ended",
        "/run/status",
        "/run/error",
    ] {
        fs::remove_file(path).unwrap();
    }
}

fn check(target: Slot) {
    let [active, old, _] = smalls();
    let mut rig = Rig::new(active, old, target);
    let running = install::identity(&rig);
    let new = payload();
    let list = trust::signed(&[active, old, new]);
    let pin = provision(&list);
    let transfer = |mode: &str, seq: u32| {
        nand::settle();
        nand::ctl("logreset");
        println!(
            "ODSSH request {mode} {target} {} {seq} {pin} {}",
            hex(running.boot_id()),
            hex(&list)
        );
        relay(mode == "cut", None, None);
    };
    let before = lab::records()[0].seq;
    transfer("cut", before);
    lab::outage();
    let partial = install::unmarked(&rig, &new, "SSH interrupted");
    assert_eq!(partial.system, lab::Held::Torn);
    let seq = lab::records()[0].seq;
    assert_eq!(seq, bootctl::seq::next(before));
    let disabled = lab::cache_copies();
    let order = bootctl::install::Install {
        boot_id: *running.boot_id(),
        slot: target,
        seq,
        approval_sequence: 1,
        package: new,
    };
    stall_eof(order, || transfer("stall", seq));
    assert!(disabled == lab::cache_copies());
    let partial = install::unmarked(&rig, &new, "SSH missing EOF");
    assert_eq!(partial.system, lab::Held::New);
    assert_eq!(partial.fit, lab::Held::Torn);
    assert!(lab::marker(target, Part::Fit));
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
    crate::groups::switch_using(&mut rig, reach::reconnect);
    assert_eq!(rig.active, new);
    crate::groups::switch_using(&mut rig, lab::rollback);
    assert_eq!(rig.active, active);
    assert_eq!(rig.target, target);
    reach::timeout(&rig);
    reach::commit_timeout(&rig);
    println!(
        "LAB SSH slot={target} interrupted=torn eof=timeout concurrent=busy retry=verified replay=writes-0 confirmed=yes rollback=yes active={}",
        record.active
    );
}

pub fn run() -> String {
    setup(false);
    install::with_identity(check);
    cleanup();
    "installs=2 interrupted=2 eof_timeouts=2 busy=2 replays=2 replay_writes=0 confirmations=2 rollbacks=2"
        .into()
}

fn cleanup() {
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
}

fn publish(simulated: &bootctl::RunningSystem) {
    let id = hex(simulated.boot_id());
    let uuid = format!(
        "{}-{}-{}-{}-{}\n",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    );
    fs::write("/run/fixture-id", uuid).unwrap();
    let result = unsafe {
        libc::mount(
            c"/run/fixture-id".as_ptr(),
            c"/proc/sys/kernel/random/boot_id".as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    };
    assert_eq!(result, 0, "{}", io::Error::last_os_error());
    assert_eq!(install::publish(simulated).boot_id(), simulated.boot_id());
}

#[path = "reach.rs"]
mod reach;

pub fn core() -> String {
    setup(true);
    let chosen = c"/sys/firmware/devicetree/base/chosen";
    crate::mount(c"tmpfs", chosen);
    fs::create_dir_all("/etc/opendot").unwrap();
    fs::create_dir_all("/run/opendot").unwrap();
    let [active, old, _] = smalls();
    let rig = Rig::new(active, old, Slot::B);
    let new = payload();
    let packages = [active, old, new];
    let list = trust::signed_versions(["1.0", "0.9", "1.1"], &packages);
    let pin = provision(&list);
    lab::configure_approved(&rig.dir, &packages, &list);
    assert_eq!(fs::read(rig.dir.join("approved")).unwrap(), list);
    let mut dev = rig.power_on();
    let mut reach = reach::Reach::start(&rig.dir, &dev);
    let running = dev.running().unwrap();
    assert_eq!(running.boot().slot, Slot::A);
    publish(&running);
    let listener = std::os::unix::net::UnixListener::bind(crate::server::socket(&rig.dir)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let public = fs::read_to_string(rig.dir.join("device.pub")).unwrap();
    println!("ODSSH core {public} {pin} {}", hex(&list));
    let receipt = bootctl::install::Install {
        boot_id: *running.boot_id(),
        slot: Slot::B,
        seq: 2,
        approval_sequence: 1,
        package: new,
    }
    .receipt(4);
    let mut transfers = 0;
    let mut steps = Vec::new();
    let mut changed = None;
    let mut retried = false;
    loop {
        let input = line();
        if input == "finish" {
            break;
        }
        if let Some(mode) = input.strip_prefix("transfer ") {
            assert_eq!(mode, ["lost", "cut", "install"][transfers]);
            assert_eq!(dev.running().unwrap().boot_id(), running.boot_id());
            dev = dev.while_closed(|| {
                nand::settle();
                nand::ctl("logreset");
                relay(
                    mode == "cut",
                    (mode == "lost").then_some(receipt.as_str()),
                    None,
                );
                if mode == "cut" {
                    lab::outage();
                    let partial = install::unmarked(&rig, &new, "HA interrupted");
                    assert_eq!(partial.system, lab::Held::Torn);
                } else {
                    install::ordered(Slot::B, mode == "lost");
                    if mode == "lost" {
                        lab::outage();
                    }
                    assert_eq!(rig.check(&new).name(), "New/New/bootable");
                }
                let record = lab::records()[0];
                assert_eq!(lab::records(), [record; 2]);
                assert_eq!(record.seq, 4 + transfers as u32);
            });
            transfers += 1;
            continue;
        }
        assert_eq!(input, "control");
        let mut handle = |request: &[u8]| {
            let cmd = std::str::from_utf8(request)
                .unwrap()
                .strip_suffix('\n')
                .unwrap();
            assert!(!cmd.contains('\n'));
            let kind = cmd.split(' ').next().unwrap();
            assert!(matches!(
                kind,
                "reach" | "statement" | "try" | "try-retained" | "confirm" | "retained" | "reboot"
            ));
            if transfers < 3 {
                assert_eq!(kind, "statement");
            }
            if kind == "confirm" && steps.len() == 1 {
                assert!(
                    retried,
                    "confirmation sent without a fresh reach after approval changed"
                );
            }
            let reply = reach.control(&mut dev, &listener, &rig.dir, request);
            if kind == "reach"
                && steps.len() == 1
                && reply == format!("ok {}\n", hex(&dev.boot_id())).as_bytes()
            {
                if let Some((id, copies)) = &changed {
                    assert_eq!(*id, dev.boot_id());
                    assert!(copies == &lab::cache_copies());
                    retried = true;
                } else {
                    changed = Some((dev.boot_id(), lab::cache_copies()));
                    println!("ODSSH switch reach");
                    assert_eq!(line(), "changed");
                }
            }
            if reply.starts_with(b"ok ") && matches!(kind, "try" | "try-retained" | "confirm") {
                steps.push(kind.to_owned());
                if kind == "confirm" {
                    let current = dev.running().unwrap();
                    let (slot, package) = if steps.len() == 2 {
                        (Slot::B, new)
                    } else {
                        (Slot::A, active)
                    };
                    assert_eq!(current.boot().slot, slot);
                    assert_eq!(current.build(), &package.identity);
                }
                println!("ODSSH switch {kind}");
                match line().as_str() {
                    "release" => Some(reply),
                    "killed" => None,
                    other => panic!("unexpected switch outcome {other:?}"),
                }
            } else {
                Some(reply)
            }
        };
        relay(false, None, Some(&mut handle));
    }
    assert!(retried);
    println!("LAB SSH approval changed=1 fresh_reach=1 same_boot=1 records=unchanged");
    reach.finish(2);
    assert_eq!(transfers, 3);
    assert_eq!(steps, ["try", "confirm", "try-retained", "confirm"]);
    fs::remove_file("/run/control").unwrap();
    fs::remove_file("/run/control-auth").unwrap();
    let trials = fs::read_to_string(rig.dir.join("trials")).unwrap();
    assert_eq!(trials.lines().count(), 2);
    assert!(
        trials
            .lines()
            .all(|trial| trial.ends_with(" committed yes"))
    );
    drop(dev);
    assert_eq!(
        unsafe { libc::umount(c"/proc/sys/kernel/random/boot_id".as_ptr()) },
        0
    );
    assert_eq!(unsafe { libc::umount(chosen.as_ptr()) }, 0);
    cleanup();
    lab::outage();
    let record = lab::records()[0];
    assert_eq!(lab::records(), [record; 2]);
    assert_eq!(record.seq, 8);
    assert_eq!(record.active, Slot::A);
    assert_eq!(rig.check(&new).name(), "New/New/bootable");
    rig.finish();
    let current = rig.power_on().running().unwrap();
    assert_eq!(current.boot().slot, Slot::A);
    assert_eq!(current.build(), &active.identity);
    "lost_receipt=1 interrupted=1 installs=2 rollbacks=1 seq=8".into()
}

pub fn rounds() -> String {
    setup(true);
    let chosen = c"/sys/firmware/devicetree/base/chosen";
    crate::mount(c"tmpfs", chosen);
    fs::create_dir_all("/etc/opendot").unwrap();
    fs::create_dir_all("/run/opendot").unwrap();
    let [active, old, _] = smalls();
    let mut rig = Rig::new(active, old, Slot::B);
    let [one, two, three] = [1u8, 2, 3].map(|i| Package {
        fit_bytes: 4097,
        identity: BuildIdentity {
            fit_sha256: Sha256::digest([0x30 + i; 4097]).into(),
            system: SystemId {
                bytes: 8192,
                sha256: Sha256::digest([0x50 + i; 8192]).into(),
            },
        },
    });
    let packages = [active, old, one, two, three];
    let list = trust::signed_versions(["1.0", "0.9", "1.1", "1.2", "1.3"], &packages);
    let pin = provision(&list);
    lab::configure_approved(&rig.dir, &packages, &list);
    let mut dev = rig.power_on();
    let mut reach = reach::Reach::start(&rig.dir, &dev);
    let listener = std::os::unix::net::UnixListener::bind(crate::server::socket(&rig.dir)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let public = fs::read_to_string(rig.dir.join("device.pub")).unwrap();
    println!("ODSSH core {public} {pin} {}", hex(&list));
    let mut installs = 0;
    let mut rollbacks = 0;
    let mut confirmations = 0;
    let mut seq = 2;
    let mut writes = [0; 2];
    let mut expected = "install";
    loop {
        let input = line();
        if input == "finish" {
            break;
        }
        if input == "transfer install" {
            assert_eq!(expected, "install");
            assert!(installs < 50);
            let new = [one, two, three, two][installs % 4];
            for previous in [rig.active, rig.old] {
                assert_ne!(previous.identity.system.sha256, new.identity.system.sha256);
                assert_ne!(previous.identity.fit_sha256, new.identity.fit_sha256);
            }
            let running = dev.running().unwrap();
            assert_eq!(running.boot().slot, rig.target.other());
            assert_eq!(running.build(), &rig.active.identity);
            publish(&running);
            dev = dev.while_closed(|| {
                rig.freeze();
                relay(false, None, None);
                install::ordered(rig.target, true);
                let record = lab::records()[0];
                assert_eq!(lab::records(), [record; 2]);
                assert_eq!(record.seq, seq + 2);
                assert_eq!(rig.check(&new).name(), "New/New/bootable");
                rig.finish();
            });
            assert_eq!(
                unsafe { libc::umount(c"/proc/sys/kernel/random/boot_id".as_ptr()) },
                0
            );
            seq += 2;
            rig.old = new;
            writes[usize::from(rig.target.index())] += 1;
            installs += 1;
            expected = "try";
            continue;
        }
        assert_eq!(input, "control");
        let mut handle = |request: &[u8]| {
            let cmd = std::str::from_utf8(request)
                .unwrap()
                .strip_suffix('\n')
                .unwrap();
            assert!(!cmd.contains('\n'));
            let kind = cmd.split(' ').next().unwrap();
            let reply = reach.control(&mut dev, &listener, &rig.dir, request);
            if matches!(kind, "try" | "try-retained" | "confirm") {
                if kind == "confirm"
                    && expected == "confirm"
                    && reply == b"refused Refused-Supervisor-NotConfirmed--\n"
                {
                    return Some(reply);
                }
                assert!(reply.starts_with(b"ok "));
                assert_eq!(kind, expected);
                if kind == "confirm" {
                    let current = dev.running().unwrap();
                    assert_eq!(current.boot().slot, rig.target);
                    assert_eq!(current.build(), &rig.old.identity);
                    seq += 1;
                    confirmations += 1;
                    let record = lab::records()[0];
                    assert_eq!(lab::records(), [record; 2]);
                    assert_eq!(record.seq, seq);
                    assert_eq!(record.active, rig.target);
                    rig.target = rig.target.other();
                    std::mem::swap(&mut rig.old, &mut rig.active);
                    expected = if installs / 2 > rollbacks {
                        "try-retained"
                    } else {
                        "install"
                    };
                } else {
                    if kind == "try-retained" {
                        rollbacks += 1;
                    }
                    expected = "confirm";
                }
                println!("ODSSH switch {kind}");
                assert_eq!(line(), "release");
            } else {
                assert!(matches!(
                    kind,
                    "reach" | "statement" | "retained" | "reboot"
                ));
            }
            Some(reply)
        };
        relay(false, None, Some(&mut handle));
    }
    drop(dev);
    assert_eq!(expected, "install");
    assert_eq!((installs, rollbacks, confirmations, seq), (50, 25, 75, 177));
    reach.finish(75);
    assert_eq!(writes, [25, 25]);
    let trials = fs::read_to_string(rig.dir.join("trials")).unwrap();
    assert_eq!(trials.lines().count(), 75);
    assert!(trials.lines().all(|l| l.ends_with(" committed yes")));
    fs::remove_file("/run/control").unwrap();
    fs::remove_file("/run/control-auth").unwrap();
    assert_eq!(unsafe { libc::umount(chosen.as_ptr()) }, 0);
    cleanup();
    lab::outage();
    rig.freeze();
    assert_eq!(rig.target, Slot::A);
    assert_eq!((rig.active, rig.old), (one, two));
    assert_eq!(rig.check(&two).name(), "Old/Old/bootable");
    rig.finish();
    let current = rig.power_on().running().unwrap();
    assert_eq!(current.boot().slot, Slot::B);
    assert_eq!(current.build(), &one.identity);
    format!("installs={installs} rollbacks={rollbacks} confirmations={confirmations} seq={seq}")
}
