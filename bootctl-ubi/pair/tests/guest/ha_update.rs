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
    faults, groups,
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
    service::{Progress, Service, Settings},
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
            ["rollback", _, "one", v] if op == Op::Rollback && v == version => (),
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

fn controller(state: &Path, rig: &Rig, old: Package, new: Package) -> Arc<Service> {
    let key = fs::read_to_string(rig.dir.join("device.pub")).unwrap();
    let socket = server::socket(&rig.dir);
    let registry = Registry::parse(&format!(
        "opendot-ota-registry 2\nbuild 1.0 {old}\nbuild 1.1 {new}\n\
         device one {key} simulation:{} 1.1 1.0,1.1\n",
        socket.display()
    ))
    .unwrap();
    Arc::new(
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
    )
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
    let service = controller(state, &rig, old, new);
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

pub fn refusal() -> String {
    let [old, filler, new] = groups::smalls();
    let rig = Rig::new(old, filler, Slot::B);
    lab::configure(&rig.dir, &[old, filler, new]);
    let state = Path::new("/inputs");
    fs::write(
        state.join("approved"),
        trust::signed_at(2, &[old, filler, new]),
    )
    .unwrap();
    Ledger::create(&state.join("ledger")).unwrap();
    Journal::create(&state.join("journal")).unwrap();
    let device = rig.power_on();
    let original = device.boot_id();
    let dir = rig.dir.clone();
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let server = thread::spawn(move || {
        server::run_while(device, &dir, || flag.load(Ordering::Acquire)).unwrap()
    });
    let fault = rig.dir.join("fault");
    let start = || {
        let service = controller(state, &rig, old, new);
        let workers = service.start();
        nand::wait_for("controller", || service.status()[0].reachable);
        (service, workers)
    };
    let stop = |service: Arc<Service>, workers: Vec<thread::JoinHandle<()>>| {
        service.stop();
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(service.wait_for_stop().is_none());
    };
    let errors = || {
        let path = format!("/sys/class/mtd/mtd{}/ecc_failures", nand::mtd("ubi0"));
        fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let mut damaged = Vec::new();
    for (number, op, slot, part) in [
        (1, "try", Slot::A, Part::Fit),
        (2, "try-retained", Slot::B, Part::System),
    ] {
        let id = format!("{number:032x}");
        let hold = format!("lose-request {op} 100000");
        faults::arm(&fault, &hold).unwrap();
        let (service, workers) = start();
        if number == 1 {
            volumes::announce(&new, true);
            service.install(&id, "one", "1.1").unwrap();
        } else {
            service.rollback(&id, "one").unwrap();
        }
        nand::wait_for("lost trial request", || {
            fs::read_to_string(&fault)
                .unwrap()
                .trim_end()
                .strip_prefix(&format!("lose-request {op} "))
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| n < 100000)
        });
        stop(service, workers);
        let before = lab::cache_copies();
        let peb = groups::flash_peb(part.id(slot), 0) + 13;
        nand::settle();
        nand::ctl("logreset");
        nand::ctl(&format!("mark {peb} 1 127"));
        let failures = errors();
        damaged.push(peb);
        faults::disarm(&fault).unwrap();
        let (service, workers) = start();
        nand::wait_for("signed refusal", || {
            matches!(service.progress(&id), Some(Progress::Finished(_)))
        });
        assert_eq!(
            service.progress(&id),
            Some(Progress::Finished(Some("trial_not_started".into())))
        );
        let status = service.status().remove(0);
        assert_eq!(status.seen.unwrap().running.boot_id(), &original);
        assert!(status.blocked.is_empty() && !status.trial_open && status.job.is_none());
        assert_eq!(status.previous.as_deref(), Some("1.1"));
        assert_eq!(status.last_trial_refusal, Some("other"));
        stop(service, workers);
        nand::settle();
        assert_eq!(lab::cache_copies(), before);
        let reads = nand::log();
        assert!(reads.is_empty());
        assert!(errors() > failures, "trial did not encounter an ECC error");
        let package = if slot == Slot::A { old } else { new };
        assert_eq!(
            volumes::measure(slot, part, &[part.bytes(&package)])
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EBADMSG)
        );
    }
    let before = snapshot();
    let target = damaged.pop().unwrap();
    nand::ctl(&format!("mark {target} 1 0"));
    let (service, workers) = start();
    let retry = format!("{:032x}", 3);
    service.rollback(&retry, "one").unwrap();
    nand::wait_for("rollback", || {
        matches!(service.progress(&retry), Some(Progress::Finished(_)))
    });
    assert_eq!(service.progress(&retry), Some(Progress::Finished(None)));
    stop(service, workers);
    running.store(false, Ordering::Release);
    server.join().unwrap();
    assert_eq!(
        volumes::measure(Slot::A, Part::Fit, &[Part::Fit.bytes(&old)])
            .unwrap_err()
            .raw_os_error(),
        Some(libc::EBADMSG)
    );
    nand::ctl(&format!("mark {} 1 0", damaged.pop().unwrap()));
    let after = snapshot();
    assert!(before.map == after.map && before.rows == after.rows);
    let ledger = Ledger::open(&state.join("ledger")).unwrap();
    assert_eq!(
        ledger
            .attempts()
            .iter()
            .map(|a| a.outcome)
            .collect::<Vec<_>>(),
        [Outcome::NotStarted, Outcome::NotStarted, Outcome::Committed]
    );
    lab::outage();
    verify(Slot::B, 5, [old, new]);
    nand::detach();
    "refused=2 writes_on_refusal=0 committed=1 seq=5 detached=yes".into()
}
