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
