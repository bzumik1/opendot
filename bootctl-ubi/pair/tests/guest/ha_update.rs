use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

use crate::{
    common::{controller_key, oracle::c_boot},
    groups,
    lab::{self, Rig},
    nand, server, trust,
    volumes::{self, Part},
};
use bootctl::{
    Ledger,
    control::Outcome,
    identity::{hex, unhex},
    slot::Slot,
    uboot::Key,
};
use otactl::{
    api,
    approved::Package,
    journal::{Journal, Op},
    registry::Registry,
    service::{Service, Settings},
};

fn request() -> String {
    let mut line = String::new();
    io::stdin().lock().take(2049).read_line(&mut line).unwrap();
    let data = line.strip_suffix('\n').unwrap();
    assert!(data.is_ascii() && data.len().is_multiple_of(2));
    let bytes = data
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| unhex::<1>(std::str::from_utf8(p).unwrap()).unwrap()[0])
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn reply(answer: &str) {
    println!("ODOTA answer {}", hex(answer.as_bytes()));
    io::stdout().flush().unwrap();
}

fn verify(active: Slot, seq: u32, packages: [Package; 2]) {
    let raw = lab::cache_copies();
    assert_eq!(raw[0], raw[1]);
    let record = lab::records()[0];
    assert_eq!((record.active, record.seq), (active, seq));
    let boot = c_boot(
        0,
        Key::None,
        raw.each_ref().map(|r| Some(&r.as_ref().unwrap()[..64])),
        [true; 2],
    );
    assert!(!boot.stopped && !boot.trial);
    assert_eq!((boot.slot, boot.seq), (active.index(), seq));
    for (slot, package) in [Slot::A, Slot::B].into_iter().zip(packages) {
        assert!(record.is_bootable(slot));
        assert_eq!(
            record.build_id[usize::from(slot.index())],
            package.identity.system.build_id()
        );
        for part in Part::ALL {
            let bytes = part.bytes(&package);
            let digest = match part {
                Part::System => package.identity.system.sha256,
                Part::Fit => package.identity.fit_sha256,
            };
            assert_eq!(
                volumes::measure(slot, part, &[bytes]).unwrap(),
                [(bytes, digest)]
            );
            assert!(volumes::tail_is_blank(slot, part, bytes).unwrap());
        }
    }
}

const INSTALLS: usize = 50;

fn history(state: &Path, expected: &[(Slot, Op, &str)]) {
    let ledger = Ledger::open(&state.join("ledger")).unwrap();
    assert_eq!(ledger.attempts().len(), expected.len());
    for (a, &(slot, _, _)) in ledger.attempts().iter().zip(expected) {
        assert_eq!((a.order.slot, a.outcome), (slot, Outcome::Committed));
    }
    let journal = Journal::open(&state.join("journal")).unwrap();
    let entries = journal.entries();
    assert!(entries.jobs.is_empty());
    let kept = expected.len().min(otactl::journal::KEPT_PER_DEVICE);
    assert_eq!(entries.done.len(), kept);
    for (done, &(_, op, version)) in entries.done.iter().zip(&expected[expected.len() - kept..]) {
        assert_eq!((done.op, done.version.as_str()), (op, version));
        assert_eq!(done.error, None);
    }
}

fn drive(service: &Service, op: Op, version: &str) {
    loop {
        let line = request();
        let fields: Vec<_> = line.split(' ').collect();
        match fields[..] {
            ["status"] | ["result", _] => (),
            ["install", _, "one", v] if op == Op::Install && v == version => (),
            ["rollback", _, "one"] if op == Op::Rollback => (),
            ["checkpoint", name] if name == op.name() => return,
            _ => panic!("unexpected request"),
        }
        reply(&api::answer(service, &line));
    }
}

fn snapshot() -> lab::Flash {
    nand::settle();
    assert_eq!(nand::status("overwrites"), 0);
    let mut flash = lab::Flash::scan();
    assert!(flash.rows[0] == flash.rows[1], "layout copies differ");
    flash
        .map
        .retain(|_, (id, lnum, _)| *id != nand::CACHE || *lnum >= 2);
    flash
}

fn check_install(before: &lab::Flash, after: &lab::Flash, target: Slot, package: &Package) {
    let last = before.map.values().map(|v| v.2).max().unwrap();
    for part in Part::ALL {
        let id = part.id(target);
        assert_eq!(after.marker(id), [0, 0]);
        let lebs: Vec<_> = after.map.values().filter(|v| v.0 == id).collect();
        assert_eq!(
            lebs.len(),
            part.bytes(package).div_ceil(groups::LEB) as usize
        );
        assert!(lebs.iter().all(|v| v.2 > last));
    }
    assert!(
        before.frozen(target) == after.frozen(target),
        "unrelated volumes changed during install"
    );
}

pub fn run() -> String {
    let old = lab::real("old");
    let new = lab::real("new");
    let filler = groups::smalls()[1];
    let rig = Rig::new(old, filler, Slot::B);
    verify(Slot::A, 2, [old, filler]);
    let packages = [old, filler, new];
    lab::configure(&rig.dir, &packages);

    let state = Path::new("/inputs");
    let list = trust::signed_at(2, &packages);
    fs::write(state.join("approved"), &list).unwrap();
    Ledger::create(&state.join("ledger")).unwrap();
    Journal::create(&state.join("journal")).unwrap();
    let key = fs::read_to_string(rig.dir.join("device.pub")).unwrap();
    let socket = server::socket(&rig.dir);
    let registry = Registry::parse(&format!(
        "opendot-ota-registry 2\nbuild 1.0 {old}\nbuild 1.1 {new}\n\
         device one {key} simulation:{} 1.1 1.0,1.1\n",
        socket.display()
    ))
    .unwrap();
    let service = Arc::new(
        Service::open(
            state,
            registry,
            controller_key(),
            Settings {
                idle: Duration::from_millis(500),
                step: Duration::from_millis(50),
                link_timeout: Duration::from_secs(90),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let dir = rig.dir.clone();
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let device = rig.power_on();
    let server = thread::spawn(move || {
        server::run_while(device, &dir, || flag.load(Ordering::Acquire)).unwrap()
    });
    let workers = service.start();
    nand::wait_for("controller", || service.status()[0].reachable);
    println!("ODOTA ready");
    io::stdout().flush().unwrap();
    let mut history_expected = Vec::new();
    let mut seq = 2;
    let mut active = Slot::A;
    let bad = groups::bad_blocks();
    let mut rewrites = [0; 2];
    let mut before = snapshot();
    let mut installed = [old, filler];
    let mut identical = 0;
    for number in 1..=INSTALLS {
        for op in [Op::Install, Op::Rollback] {
            if op == Op::Rollback && number % 2 != 0 {
                continue;
            }
            let target = active.other();
            let (version, package) = if target == Slot::B {
                ("1.1", new)
            } else {
                ("1.0", old)
            };
            if op == Op::Install {
                volumes::announce(&package, true);
            }
            drive(&service, op, version);
            seq += if op == Op::Install { 3 } else { 1 };
            verify(target, seq, [old, new]);
            assert_eq!(fs::read(rig.dir.join("approved")).unwrap(), list);
            assert_eq!(groups::bad_blocks(), bad);
            assert!(!groups::ubi_ro());
            let after = snapshot();
            if op == Op::Install {
                check_install(&before, &after, target, &package);
                let index = usize::from(target.index());
                rewrites[index] += 1;
                identical += usize::from(installed[index] == package);
                installed[index] = package;
            } else {
                assert!(
                    before.map == after.map && before.rows == after.rows,
                    "rollback changed volumes outside the records"
                );
            }
            before = after;
            history_expected.push((target, op, version));
            active = target;
            println!("LAB HA {number} {} slot={target} seq={seq}", op.name());
            reply(&format!(r#"{{"ok":true,"slot":"{target}","seq":{seq}}}"#));
        }
    }
    assert_eq!(identical, 49);
    assert_eq!(rewrites, [25, 25]);
    assert_eq!((history_expected.len(), seq, active), (75, 177, Slot::B));
    loop {
        let line = request();
        if line == "finish" {
            break;
        }
        assert_eq!(line, "status");
        reply(&api::answer(&service, &line));
    }
    service.stop();
    for worker in workers {
        worker.join().unwrap();
    }
    assert!(service.wait_for_stop().is_none());
    drop(service);
    running.store(false, Ordering::Release);
    server.join().unwrap();
    history(state, &history_expected);
    lab::outage();
    verify(Slot::B, 177, [old, new]);
    let device = rig.power_on();
    assert_eq!(lab::running(&device), Slot::B);
    assert_eq!(*device.running().unwrap().build(), new.identity);
    drop(device);
    nand::detach();
    reply(r#"{"ok":true}"#);
    format!("installs=50 rollbacks=25 identical_rewrites={identical} seq={seq} detached=yes")
}
