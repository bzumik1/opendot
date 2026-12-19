#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::time::{Duration, Instant};

use bootctl::txn::{CommitLink, HealthCheck};
use bootctl::{DeviceLink, RunningSystem};

#[test]
#[ignore = "requires an isolated ARM64 guest with a synthetic boot and agent"]
fn local_agent_health() {
    let cmdline = fs::read_to_string("/proc/cmdline").unwrap();
    let markers: Vec<_> = cmdline
        .split_whitespace()
        .filter(|s| s.starts_with("opendot.health"))
        .collect();
    assert_eq!(markers, ["opendot.health=1"]);
    let board = fs::read("/proc/device-tree/compatible").unwrap();
    assert!(board.split(|&b| b == 0).any(|s| s == b"linux,dummy-virt"));
    let net = fs::read_to_string("/proc/net/dev").unwrap();
    let devices: Vec<_> = net
        .lines()
        .skip(2)
        .map(|s| s.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(devices, ["lo"]);

    let running = RunningSystem::read().unwrap();
    let mut link = DeviceLink::default();
    let start = Instant::now();
    let result = link.check_local(&running);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(3));
    let expected = std::env::var("OPENDOT_EXPECT").unwrap();
    match expected.as_str() {
        "trial" => {
            result.unwrap();
            return trial(running, link);
        }
        "ok" => {
            result.unwrap();
            let health = link.health(&running).unwrap();
            assert!(health.agent && health.boot_completed);
            assert_eq!(health.supervisor.boot_id(), running.boot_id());
        }
        "boot" => assert_eq!(result, Err(HealthCheck::BootCompleted)),
        "agent" => assert_eq!(result, Err(HealthCheck::Agent)),
        _ => panic!("unknown expected result"),
    }
    println!("LAB health {expected} elapsed_ms={}", elapsed.as_millis());
}

fn signal_guest(request: &str, reply: &str) {
    fs::write(format!("/run/{request}"), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !std::path::Path::new("/run").join(reply).exists() {
        assert!(
            Instant::now() < deadline,
            "guest did not acknowledge {request}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn trial(running: RunningSystem, mut link: DeviceLink) {
    use bootctl::link::SUPERVISOR_SOCKET;
    use bootctl::mem::{MemStore, OpKind};
    use bootctl::txn::{Proof, Refusal, TxnError, commit_trial};
    use bootctl::{Slot, Snapshot};
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    assert_eq!(running.boot().slot, Slot::A);
    let initial = common::record(
        running.boot().record_seq,
        Slot::B,
        [running.build().system.build_id(), common::build(2)],
    )
    .encode()
    .unwrap();
    let mut store = MemStore::with_copies(initial.clone(), initial.clone());
    let socket =
        UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(SUPERVISOR_SOCKET).unwrap())
            .unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let responder = std::thread::spawn(move || {
        for (i, request) in ["check", "check", "committed"].into_iter().enumerate() {
            let mut buf = [0; 128];
            let (n, from) = socket.recv_from(&mut buf).unwrap();
            let (kind, nonce) = std::str::from_utf8(&buf[..n])
                .unwrap()
                .split_once(' ')
                .unwrap();
            assert_eq!(kind, request);
            if i == 0 {
                signal_guest("pause-agent", "paused");
            }
            let uptime = fs::read_to_string("/proc/uptime").unwrap();
            let at = uptime.split_whitespace().next().unwrap();
            let mut text = common::supervisor_text(&running)
                .replace("200.00", at)
                .replace("200.01", at)
                .replace("26.10", "0.00");
            if kind == "committed" {
                text = text.replace("committed never", &format!("committed {at}"));
            }
            socket
                .send_to_addr(format!("reply {nonce}\n{text}").as_bytes(), &from)
                .unwrap();
        }
    });
    let mut attempt = |store: &mut MemStore| {
        let health = link.health(&running).unwrap();
        let proof = Proof {
            health,
            remote: common::remote_at(&running, Instant::now()),
        };
        commit_trial(store, &running, &proof, &mut link, 0)
    };
    assert_eq!(
        attempt(&mut store),
        Err(TxnError::Refused(Refusal::Unhealthy(HealthCheck::Agent)))
    );
    assert!(store.log.iter().all(|op| op.kind == OpKind::Read));
    assert_eq!(store.lebs, [initial.clone(), initial]);
    signal_guest("resume-agent", "resumed");
    let done = attempt(&mut store).unwrap();
    done.settled.unwrap();
    responder.join().unwrap();
    assert_eq!(done.record.active, Slot::A);
    assert_eq!(
        store
            .log
            .iter()
            .filter(|op| op.kind == OpKind::Change)
            .count(),
        2
    );
    let snapshot = Snapshot::load(&mut store);
    assert!(snapshot.consistent());
    assert_eq!(snapshot.newest(), Some(&done.record));
    println!("LAB trial stalled_writes=0 retry_writes=2 settled=yes");
}
