use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bootctl::chosen::BootReason;
use bootctl::confirm::SigningKey;
use bootctl::control::{Ledger, Outcome};
use bootctl::slot::Slot;
use otactl::api;
use otactl::journal::Journal;
use otactl::registry::Registry;
use otactl::service::{Denied, DeviceStatus, Progress, Service, Settings};
use otasim::device::Behaviour;
use otasim::lab;

const BUILDS: [(&str, Behaviour); 5] = [
    ("1.0", Behaviour::Good),
    ("1.1", Behaviour::Good),
    ("1.2", Behaviour::Good),
    ("sick", Behaviour::Unhealthy),
    ("crash", Behaviour::Crashing),
];

static NEXT: AtomicU32 = AtomicU32::new(0);

fn id() -> String {
    format!("{:032x}", NEXT.fetch_add(1, Ordering::SeqCst))
}

struct Bench {
    dir: PathBuf,
    devices: Vec<(String, Option<Child>)>,
    service: Option<Arc<Service>>,
    workers: Vec<JoinHandle<()>>,
}

impl Bench {
    fn new(names: &[&str]) -> Bench {
        let dir = env::temp_dir().join(format!("ota-{}-{}", std::process::id(), id()));
        fs::create_dir(&dir).unwrap();
        Ledger::create(&dir.join("ledger")).unwrap();
        Journal::create(&dir.join("journal")).unwrap();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        let registry = lab::create(&dir, &key, names, &BUILDS, "1.1").unwrap();
        fs::write(dir.join("registry"), registry).unwrap();
        let mut bench = Bench {
            dir,
            devices: names.iter().map(|n| ((*n).to_owned(), None)).collect(),
            service: None,
            workers: Vec::new(),
        };
        for name in names {
            bench.power_on(name);
        }
        bench.start();
        for name in names {
            bench.wait(name, "first observation", |s| s.seen.is_some());
        }
        bench
    }

    fn start(&mut self) {
        let settings = Settings {
            idle: Duration::from_millis(60),
            step: Duration::from_millis(15),
            link_timeout: Duration::from_secs(2),
            prepare_limit: Duration::from_secs(5),
        };
        let registry = Registry::load(&self.dir.join("registry")).unwrap();
        let key = SigningKey::from_bytes(&[7; 32]);
        let service = Arc::new(Service::open(&self.dir, registry, key, settings).unwrap());
        self.workers = service.start();
        self.service = Some(service);
    }

    fn stop(&mut self) {
        if let Some(s) = self.service.take() {
            s.stop();
        }
        for w in self.workers.drain(..) {
            w.join().unwrap();
        }
    }

    fn power_on(&mut self, name: &str) {
        let child = Command::new(env!("CARGO_BIN_EXE_opendot-ota-sim"))
            .args(["run", self.dir.to_str().unwrap(), name, "3000"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        self.devices.iter_mut().find(|d| d.0 == name).unwrap().1 = Some(child);
    }

    fn power_off(&mut self, name: &str) {
        let slot = &mut self.devices.iter_mut().find(|d| d.0 == name).unwrap().1;
        let mut child = slot.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn fault(&self, name: &str, text: &str) {
        fs::write(self.dir.join(name).join("fault"), text).unwrap();
    }

    fn service(&self) -> &Service {
        self.service.as_ref().unwrap()
    }

    fn status(&self, name: &str) -> DeviceStatus {
        let all = self.service().status();
        all.into_iter().find(|s| s.id == name).unwrap()
    }

    fn wait(&self, name: &str, what: &str, ready: impl Fn(&DeviceStatus) -> bool) -> DeviceStatus {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let s = self.status(name);
            if ready(&s) {
                return s;
            }
            assert!(Instant::now() < end, "{what}: {s:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish(&self, request: &str) -> Option<String> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match self.service().progress(request) {
                Some(Progress::Finished(error)) => return error,
                p => assert!(Instant::now() < end, "{p:?} {:?}", self.service().status()),
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn install(&self, name: &str, version: &str) -> Option<String> {
        let r = id();
        self.service().install(&r, name, version).unwrap();
        self.finish(&r)
    }

    fn rollback(&self, name: &str) -> Option<String> {
        let r = id();
        self.service().rollback(&r, name).unwrap();
        self.finish(&r)
    }

    fn runs(&self, name: &str, version: &str) {
        let s = self.status(name);
        assert_eq!(s.running.as_deref(), Some(version), "{s:?}");
        assert!(s.seen.unwrap().committed, "{s:?}");
    }

    fn outcomes(&self) -> Vec<Outcome> {
        let copy = self.dir.join(id());
        Ledger::create(&copy).unwrap();
        fs::copy(self.dir.join("ledger"), &copy).unwrap();
        let ledger = Ledger::open(&copy).unwrap();
        ledger.attempts().iter().map(|a| a.outcome).collect()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(s) = self.service.take() {
            s.stop();
        }
        for (_, child) in &mut self.devices {
            if let Some(c) = child {
                let _gone = c.kill();
                let _reaped = c.wait();
            }
        }
        let _removed = fs::remove_dir_all(&self.dir);
    }
}

fn some(code: &str) -> Option<String> {
    Some(code.to_owned())
}

#[test]
fn an_install_and_its_rollback_alternate_the_slots() {
    let b = Bench::new(&["one"]);
    assert_eq!(
        b.service().rollback(&id(), "one"),
        Err(Denied::NothingToRollBackTo)
    );
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
    let s = b.status("one");
    assert_eq!(s.seen.unwrap().running.boot().slot, Slot::B);
    assert_eq!(s.previous.as_deref(), Some("1.0"));
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    let s = b.status("one");
    assert_eq!(s.seen.unwrap().running.boot().slot, Slot::A);
    assert_eq!(s.previous.as_deref(), Some("1.1"));
    assert_eq!(b.install("one", "1.2"), None);
    b.runs("one", "1.2");
    assert_eq!(b.outcomes(), [Outcome::Committed; 3]);
}

#[test]
fn only_registered_devices_and_builds_are_selectable() {
    let b = Bench::new(&["one"]);
    let s = b.service();
    for bad in ["two", "../one", "/dev/ubi0", "", "one;reboot"] {
        assert_eq!(s.install(&id(), bad, "1.1"), Err(Denied::UnknownDevice));
        assert_eq!(s.rollback(&id(), bad), Err(Denied::UnknownDevice));
    }
    for bad in ["9.9", "../1.1", "/etc/passwd", "", "1.1;reboot"] {
        assert_eq!(s.install(&id(), "one", bad), Err(Denied::UnknownBuild));
        assert_eq!(s.allow_retry(&id(), "one", bad), Err(Denied::UnknownBuild));
    }
    assert_eq!(s.install("1", "one", "1.1"), Err(Denied::Malformed));
    assert_eq!(s.install(&id(), "one", "1.0"), Err(Denied::AlreadyRunning));
    for line in [
        "",
        "install",
        "commit one",
        "confirm one",
        "begin one",
        "status x",
    ] {
        assert_eq!(
            api::answer(s, line),
            "{\"ok\":false,\"error\":\"malformed\"}",
            "{line}"
        );
    }
    assert!(b.outcomes().is_empty());
}

#[test]
fn a_repeated_request_is_one_job_and_a_concurrent_one_is_refused() {
    let b = Bench::new(&["one", "two"]);
    let s = b.service();
    b.fault("one", "lose-request install 20");
    let r = id();
    for _ in 0..3 {
        assert_eq!(s.install(&r, "one", "1.1"), Ok(()));
    }
    assert_eq!(s.install(&r, "one", "1.2"), Err(Denied::RequestReused));
    assert_eq!(s.install(&r, "two", "1.1"), Err(Denied::RequestReused));
    assert_eq!(s.rollback(&r, "one"), Err(Denied::RequestReused));
    assert_eq!(s.install(&id(), "one", "1.1"), Err(Denied::Busy));
    assert_eq!(s.install(&id(), "one", "1.2"), Err(Denied::Busy));
    assert_eq!(s.rollback(&id(), "one"), Err(Denied::Busy));
    assert_eq!(b.install("two", "1.2"), None);
    assert_eq!(b.finish(&r), None);
    assert_eq!(s.install(&r, "one", "1.1"), Ok(()));
    b.runs("one", "1.1");
    b.runs("two", "1.2");
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
}

#[test]
fn a_failed_trial_falls_back_and_blocks_the_build_until_a_retry_is_allowed() {
    let b = Bench::new(&["one", "two"]);
    for version in ["sick", "crash"] {
        assert_eq!(b.install("one", version), some("trial_failed"));
        b.runs("one", "1.0");
        let s = b.status("one");
        assert_eq!(s.seen.unwrap().running.boot().slot, Slot::A);
        assert_eq!(s.previous, None);
        for device in ["one", "two"] {
            let again = b.service().install(&id(), device, version);
            assert_eq!(again, Err(Denied::BuildFailed));
        }
    }
    assert_eq!(b.status("two").blocked, ["sick", "crash"]);
    assert_eq!(
        b.service().allow_retry(&id(), "one", "1.1"),
        Err(Denied::NotFailed)
    );
    b.service().allow_retry(&id(), "one", "sick").unwrap();
    assert_eq!(b.status("one").blocked, ["crash"]);
    assert_eq!(b.install("one", "sick"), some("trial_failed"));
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
}

#[test]
fn every_lost_message_is_survived() {
    let b = Bench::new(&["one"]);
    let mut target = ["1.1", "1.2"].into_iter().cycle();
    let mut count = 0;
    for kind in ["lose-request", "lose-reply"] {
        for op in ["statement", "reboot", "install", "try", "confirm"] {
            b.fault("one", &format!("{kind} {op} 1"));
            let version = target.next().unwrap();
            assert_eq!(b.install("one", version), None, "{kind} {op}");
            b.runs("one", version);
            count += 1;
        }
        b.fault("one", &format!("{kind} retained 1"));
        assert_eq!(b.rollback("one"), None, "{kind} retained");
        target.next();
        count += 1;
    }
    let outcomes = b.outcomes();
    assert_eq!(outcomes, vec![Outcome::Committed; count]);
}

#[test]
fn a_controller_restart_resumes_the_same_job() {
    let mut b = Bench::new(&["one"]);
    for (op, version) in [
        ("install", "1.1"),
        ("try", "1.2"),
        ("confirm", "1.1"),
        ("statement", "1.2"),
    ] {
        b.fault("one", &format!("lose-request {op} 4"));
        let r = id();
        b.service().install(&r, "one", version).unwrap();
        thread::sleep(Duration::from_millis(30));
        b.stop();
        b.start();
        assert_eq!(b.service().install(&r, "one", version), Ok(()));
        assert_eq!(b.finish(&r), None, "{op}");
        b.runs("one", version);
    }
    assert_eq!(b.outcomes(), [Outcome::Committed; 4]);
}

#[test]
fn a_silent_device_ends_the_job_before_any_trial() {
    let mut b = Bench::new(&["one"]);
    b.power_off("one");
    assert_eq!(b.install("one", "1.1"), some("device_silent"));
    assert!(!b.status("one").reachable);
    assert!(b.outcomes().is_empty());
    b.power_on("one");
    b.wait("one", "back", |s| s.reachable);
    assert_eq!(b.install("one", "1.1"), None);
}

#[test]
fn a_trial_that_never_answers_stays_open_until_the_device_speaks() {
    let mut b = Bench::new(&["one"]);
    b.fault("one", "lose-request confirm 1000");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.wait("one", "a trial", |s| s.trial_open);
    b.power_off("one");
    thread::sleep(Duration::from_millis(5200));
    assert_eq!(b.service().progress(&r), Some(Progress::Open));
    assert_eq!(b.service().install(&id(), "one", "1.2"), Err(Denied::Busy));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    fs::remove_file(b.dir.join("one/fault")).unwrap();
    b.power_on("one");
    let error = b.finish(&r);
    assert_eq!(error, some("trial_failed"));
    b.runs("one", "1.0");
}

#[test]
fn an_operator_can_give_up_on_an_open_trial_but_not_commit_it() {
    let mut b = Bench::new(&["one"]);
    b.fault("one", "lose-request confirm 1000");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.wait("one", "a trial", |s| s.trial_open);
    b.power_off("one");
    let s = b.service();
    assert_eq!(s.abandon(&id(), "one", &id()), Err(Denied::NotInTrial));
    let give_up = id();
    assert_eq!(s.abandon(&give_up, "one", &r), Ok(()));
    assert_eq!(s.abandon(&give_up, "one", &r), Ok(()));
    assert_eq!(b.finish(&r), some("abandoned"));
    assert_eq!(b.status("one").blocked, ["1.1"]);
    fs::remove_file(b.dir.join("one/fault")).unwrap();
    b.power_on("one");
    b.wait("one", "back", |s| s.reachable);
    b.runs("one", "1.0");
    assert_eq!(b.install("one", "1.2"), None);
}

#[test]
fn a_power_cut_after_the_commit_keeps_the_committed_build() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    b.power_on("one");
    b.wait("one", "a cold start", |s| {
        s.seen
            .is_some_and(|s| s.running.boot().reason != BootReason::Trial)
    });
    b.runs("one", "1.1");
    assert!(!b.status("one").reverted);
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
}

#[test]
fn damaged_state_and_a_registry_without_an_open_build_are_refused() {
    let mut b = Bench::new(&["one"]);
    b.power_off("one");
    b.service().install(&id(), "one", "1.1").unwrap();
    b.stop();
    let open = |dir: &Path, text: &str| {
        let registry = Registry::parse(text).unwrap();
        Service::open(
            dir,
            registry,
            SigningKey::from_bytes(&[7; 32]),
            Settings::default(),
        )
        .map(drop)
    };
    let text = fs::read_to_string(b.dir.join("registry")).unwrap();
    let less = text.replace("1.1 1.0,1.1,", "1.0 1.0,");
    assert_ne!(less, text);
    assert!(open(&b.dir, &less).is_err());
    assert!(open(&b.dir, &text).is_ok());
    for file in ["journal", "ledger"] {
        let path = b.dir.join(file);
        let good = fs::read(&path).unwrap();
        fs::write(&path, &good[..good.len() - 1]).unwrap();
        assert!(open(&b.dir, &text).is_err(), "{file}");
        fs::write(&path, &good).unwrap();
    }
    assert!(open(&b.dir, &text).is_ok());
}
