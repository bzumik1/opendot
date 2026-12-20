use std::os::unix::net::UnixListener;
use std::path::Path;

use bootctl::identity::{BootId, hex};

use crate::{conditions, device::Device, lab};

pub struct Reach {
    previous: BootId,
    statement: Option<BootId>,
    acknowledged: Option<BootId>,
    marked: usize,
    faults: usize,
}

fn request(id: &BootId) -> String {
    format!("reach {}\n", hex(id))
}

impl Reach {
    pub fn start(dir: &Path, dev: &Device) -> Self {
        conditions::change(dir, &[("reachable", "never")]).unwrap();
        let previous = dev.boot_id();
        assert_eq!(dev.reach(request(&previous).as_bytes()), None);
        Self {
            previous,
            statement: None,
            acknowledged: None,
            marked: 0,
            faults: 0,
        }
    }

    fn exchange(&mut self, dev: &mut Device, input: &[u8]) -> Vec<u8> {
        dev.tick().unwrap();
        let id = dev.boot_id();
        assert_eq!(self.statement.take(), Some(id));
        assert_eq!(input, request(&id).as_bytes());
        let before = lab::cache_copies();
        let response = self.reply(dev, input, id);
        assert!(before == lab::cache_copies());
        response
    }

    fn reply(&mut self, dev: &Device, input: &[u8], id: BootId) -> Vec<u8> {
        if self.previous != id {
            assert_eq!(dev.reach(request(&self.previous).as_bytes()), None);
            assert_eq!(dev.reach(&input[..input.len() - 1]), None);
            if self.faults == 0 {
                self.faults += 1;
                return b"refused unavailable\n".to_vec();
            }
            assert_eq!(dev.reach(input), Some(true));
            self.marked += 1;
            let old = std::mem::replace(&mut self.previous, id);
            if self.faults == 1 {
                self.faults += 1;
                return format!("ok {}\n", hex(&old)).into_bytes();
            }
        } else {
            assert_eq!(dev.reach(input), Some(false));
            if self.faults == 2 {
                self.faults += 1;
                return Vec::new();
            }
        }
        self.acknowledged = Some(id);
        format!("ok {}\n", hex(&id)).into_bytes()
    }

    pub fn control(
        &mut self,
        dev: &mut Device,
        listener: &UnixListener,
        dir: &Path,
        input: &[u8],
    ) -> Vec<u8> {
        if input.starts_with(b"reach ") {
            return self.exchange(dev, input);
        }
        if input.starts_with(b"confirm ") {
            assert_eq!(self.acknowledged.take(), Some(dev.boot_id()));
        }
        let reply = crate::server::control(dev, listener, dir, input);
        if input.starts_with(b"statement ") && reply.starts_with(b"ok ") {
            self.statement = Some(dev.boot_id());
            self.acknowledged = None;
        }
        reply
    }

    pub fn finish(self, count: usize) {
        assert_eq!(self.marked, count);
        assert_eq!(self.faults, 3);
        assert_eq!(self.acknowledged, None);
        println!("LAB SSH reach trials={count} stale={count} refused=1 wrong_boot=1 lost=1");
    }
}

pub fn reconnect(
    rig: &lab::Rig,
    dev: &mut Device,
    slot: bootctl::Slot,
    seq: u32,
    package: &otactl::approved::Package,
) {
    use bootctl::{Controller, Ledger, Reply};
    use std::time::{Duration, Instant};

    let before = lab::cache_copies();
    lab::confirm_trial(
        rig,
        dev,
        slot,
        seq,
        package,
        |dev, order| {
            conditions::change(
                &rig.dir,
                &[("link", "down"), ("address", "no"), ("reachable", "never")],
            )
            .unwrap();
            dev.try_order(order).unwrap();
            let id = dev.boot_id();
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut restored = false;
            let mut marked = false;
            loop {
                assert!(Instant::now() < deadline);
                let report = dev.trial_report();
                assert_eq!(report.boot_id(), &id);
                assert!(report.alive() && report.feed() && !report.expired());
                assert_eq!(report.committed(), None);
                let at = report.checked().as_secs();
                if at <= 285 {
                    assert!(!report.network());
                    assert!(report.confirmed().is_none());
                    assert_eq!(dev.reach(request(&id).as_bytes()), None);
                    assert!(!dev.marker().try_exists().unwrap());
                    if at == 285 && !restored {
                        conditions::change(&rig.dir, &[("link", "up"), ("address", "yes")])
                            .unwrap();
                        restored = true;
                    }
                } else if at == 290 {
                    assert!(restored && report.network() && report.confirmed().is_none());
                    if !marked {
                        let mut control = Controller::new(
                            crate::common::controller_key(),
                            Ledger::open(&rig.dir.join("ledger")).unwrap(),
                        );
                        let nonce = control.query(&order.device, Instant::now()).unwrap();
                        let signed = dev.statement(nonce).unwrap();
                        let (reply, boot) = control
                            .receive_with_boot(&order.device, &signed, Instant::now())
                            .unwrap();
                        assert!(matches!(reply, Reply::Confirm(_)));
                        assert_eq!(boot, id);
                        assert_eq!(dev.reach(request(&order.from_boot).as_bytes()), None);
                        assert_eq!(dev.reach(request(&boot).as_bytes()), Some(true));
                        marked = true;
                    }
                } else {
                    assert_eq!(at, 295);
                    assert!(marked && report.network());
                    assert_eq!(report.confirmed(), Some(Duration::from_secs(295)));
                    break;
                }
                std::thread::sleep(Duration::from_millis(52));
                dev.tick().unwrap();
            }
        },
        || assert!(before == lab::cache_copies()),
    );
    conditions::change(&rig.dir, &[("reachable", "20")]).unwrap();
    println!(
        "LAB SSH reconnect slot={slot} offline=285 reach=290 confirmed=295 records=unchanged reboot=committed"
    );
}

pub fn timeout(rig: &lab::Rig) {
    use bootctl::supervisor::TRIAL_DEADLINE;
    use std::time::{Duration, Instant};

    conditions::change(&rig.dir, &[("reachable", "never")]).unwrap();
    let mut dev = rig.power_on();
    let before = lab::cache_copies();
    let seq = lab::records()[0].seq;
    let slot = rig.target;
    let active = slot.other();
    dev.try_slot(&dev.boot_id(), slot, seq, &rig.old.identity)
        .unwrap();
    let trial = dev.boot_id();
    assert_eq!(dev.running().unwrap().boot().slot, slot);
    let end = Instant::now() + Duration::from_secs(30);
    let mut expired = false;
    while dev.boot_id() == trial {
        assert!(Instant::now() < end);
        let report = dev.trial_report();
        assert_eq!(report.boot_id(), &trial);
        assert!(report.confirmed().is_none());
        assert_eq!(report.expired(), report.checked() >= TRIAL_DEADLINE);
        if report.expired() {
            if !expired {
                assert_eq!(report.checked(), TRIAL_DEADLINE);
            }
            expired = true;
            assert!(!report.feed());
            assert_eq!(dev.reach(request(&trial).as_bytes()), None);
        } else {
            assert!(report.feed());
        }
        std::thread::sleep(Duration::from_millis(52));
        dev.tick().unwrap();
    }
    assert!(expired);
    let running = dev.running().unwrap();
    assert_eq!(running.boot().slot, active);
    assert_eq!(running.boot().reason, bootctl::BootReason::TrialFailed);
    assert_eq!(running.build(), &rig.active.identity);
    assert!(before == lab::cache_copies());
    println!(
        "LAB SSH timeout slot={slot} expired=300 late=refused active={active} records=unchanged"
    );
}

pub fn commit_timeout(rig: &lab::Rig) {
    use bootctl::control::Outcome;
    use bootctl::identity::unhex;
    use bootctl::supervisor::{COMMIT_DEADLINE, COMMIT_RESERVE, TRIAL_DEADLINE};
    use bootctl::{Controller, Ledger, Order, Reply};
    use std::fs;
    use std::time::{Duration, Instant};

    conditions::change(&rig.dir, &[("reachable", "never"), ("speed", "1000")]).unwrap();
    let mut dev = rig.power_on();
    let before = lab::cache_copies();
    let slot = rig.target;
    let active = slot.other();
    let device = unhex(&fs::read_to_string(rig.dir.join("device.pub")).unwrap()).unwrap();
    let order = Order {
        device,
        from_boot: dev.boot_id(),
        slot,
        seq: lab::records()[0].seq,
        build: rig.old.identity,
    };
    let open = || {
        Controller::new(
            crate::common::controller_key(),
            Ledger::open(&rig.dir.join("ledger")).unwrap(),
        )
    };
    let ask = |control: &mut Controller, dev: &mut Device| {
        let nonce = control.query(&device, Instant::now()).unwrap();
        let signed = dev.statement(nonce).unwrap();
        let (reply, boot) = control
            .receive_with_boot(&device, &signed, Instant::now())
            .unwrap();
        assert_eq!(boot, dev.boot_id());
        reply
    };
    let mut control = open();
    control.begin(&order).unwrap();
    assert_eq!(ask(&mut control, &mut dev), Reply::NotYet);
    dev.try_order(&order).unwrap();
    let trial = dev.boot_id();
    assert_ne!(trial, order.from_boot);
    assert_eq!(dev.running().unwrap().boot().slot, slot);
    let Reply::Confirm(early) = ask(&mut control, &mut dev) else {
        panic!("trial not recognized")
    };
    let marker = dev.marker();
    let path = marker.with_file_name("supervisor");
    let original = fs::read_to_string(&path).unwrap();
    for changed in [
        original.replace(&format!("slot {slot}\n"), &format!("slot {active}\n")),
        original.replace("keepalive-failures 0\n", "keepalive-failures 1\n"),
    ] {
        assert_ne!(original, changed);
        fs::write(&path, changed).unwrap();
        assert_eq!(dev.trial_report().boot_id(), &trial);
        assert_eq!(dev.reach(request(&trial).as_bytes()), None);
        assert!(!marker.try_exists().unwrap());
        assert!(before == lab::cache_copies());
    }
    fs::write(&path, original).unwrap();
    assert_eq!(dev.reach(request(&trial).as_bytes()), Some(true));
    drop(control);
    let mut control = open();
    assert_eq!(
        control.ledger().attempts().last().unwrap().outcome,
        Outcome::Started
    );
    let end = Instant::now() + Duration::from_secs(30);
    let mut expired = false;
    let mut late = None;
    let mut disconnected = false;
    let mut recovered = false;
    while dev.boot_id() == trial {
        assert!(Instant::now() < end);
        let report = dev.trial_report();
        assert_eq!(report.boot_id(), &trial);
        assert_eq!(report.committed(), None);
        assert_eq!(report.commit_deadline(), Some(COMMIT_DEADLINE));
        let at = report.checked().as_secs();
        if at == 20 && !disconnected {
            assert!(report.network() && report.confirmed().is_some());
            conditions::change(&rig.dir, &[("link", "down"), ("address", "no")]).unwrap();
            disconnected = true;
        }
        if (25..=885).contains(&at) {
            assert!(report.alive() && !report.network());
            assert_eq!(dev.reach(request(&trial).as_bytes()), None);
        }
        if at == 885 && !recovered {
            conditions::change(&rig.dir, &[("link", "up"), ("address", "yes")]).unwrap();
            recovered = true;
        }
        if at >= 890 {
            assert!(report.network());
        }
        if report.checked() >= TRIAL_DEADLINE {
            assert!(report.confirmed().unwrap() < TRIAL_DEADLINE);
        }
        assert_eq!(report.expired(), report.checked() >= COMMIT_DEADLINE);
        if report.expired() {
            if !expired {
                assert_eq!(report.checked(), COMMIT_DEADLINE);
            }
            expired = true;
            assert!(!report.feed());
            assert_eq!(dev.reach(request(&trial).as_bytes()), None);
        } else {
            assert!(report.feed());
            if report.checked() == COMMIT_DEADLINE - Duration::from_secs(5) && late.is_none() {
                assert!(report.checked() + COMMIT_RESERVE > COMMIT_DEADLINE);
                assert_eq!(dev.confirm(&early).unwrap_err().to_string(), "Expired");
                let Reply::Confirm(answer) = ask(&mut control, &mut dev) else {
                    panic!("trial no longer pending")
                };
                assert_eq!(dev.reach(request(&trial).as_bytes()), Some(false));
                assert_eq!(
                    dev.confirm(&answer).unwrap_err().to_string(),
                    "Refused-Supervisor-TooLittleTime--"
                );
                assert!(before == lab::cache_copies());
                let Reply::Confirm(answer) = ask(&mut control, &mut dev) else {
                    panic!("no pending confirmation")
                };
                late = Some(answer);
                fs::remove_file(&marker).unwrap();
                assert_eq!(dev.reach(request(&trial).as_bytes()), None);
                assert!(!marker.try_exists().unwrap());
            }
        }
        std::thread::sleep(Duration::from_millis(6));
        dev.tick().unwrap();
    }
    assert!(expired && disconnected && recovered);
    let trials = fs::read_to_string(rig.dir.join("trials")).unwrap();
    assert!(
        trials.ends_with(" uptime 925.00 fed 895.00 committed no\n"),
        "{trials}"
    );
    let running = dev.running().unwrap();
    assert_eq!(running.boot().reason, bootctl::BootReason::TrialFailed);
    assert_eq!(running.boot().slot, active);
    assert_eq!(running.build(), &rig.active.identity);
    assert_eq!(dev.reach(request(&trial).as_bytes()), None);
    let late = late.unwrap();
    assert_eq!(
        dev.confirm(&late).unwrap_err().to_string(),
        "NothingPending"
    );
    assert_eq!(ask(&mut control, &mut dev), Reply::Failed);
    assert_eq!(dev.confirm(&late).unwrap_err().to_string(), "BadSignature");
    drop(control);
    let control = open();
    assert!(control.build_failed(&order.build));
    assert!(matches!(
        control.admissible(&device, &order.build),
        Err(bootctl::ControlError::BuildFailed)
    ));
    let fallback = dev.boot_id();
    dev.reboot(&fallback).unwrap();
    assert_ne!(dev.boot_id(), fallback);
    let normal = dev.running().unwrap();
    assert_eq!(normal.boot().reason, bootctl::BootReason::Normal);
    assert!(!normal.boot().trial);
    assert_eq!(
        (normal.boot().slot, normal.boot().record_seq),
        (active, order.seq)
    );
    assert_eq!(normal.build(), &rig.active.identity);
    assert_eq!(fs::read_to_string(rig.dir.join("trials")).unwrap(), trials);
    assert!(before == lab::cache_copies());
    println!(
        "LAB SSH commit-timeout slot={slot} marked=yes expired=900 reserve=refused replay=refused active={active} records=unchanged"
    );
}
