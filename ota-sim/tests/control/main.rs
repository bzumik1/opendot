mod bind;
mod dispatch;
mod guard;
mod health;
mod history;
mod ledger;
mod settle;
mod unclear;
mod view;

use std::env;
use std::fs;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bootctl::chosen::BootReason;
use bootctl::confirm::SigningKey;
use bootctl::control::{ControlError, Ledger, Outcome};
use bootctl::file::FileStore;
use bootctl::identity::hex;
use bootctl::record::Record;
use bootctl::slot::Slot;
use bootctl::snapshot::{Copy, Snapshot};
use otactl::api;
use otactl::approved::{Approved, Builds, MAX_LIST_BYTES, Package};
use otactl::journal::Journal;
use otactl::link::next_line;
use otactl::measure::{fit_path, system_path};
use otactl::registry::Registry;
use otactl::service::{Denied, DeviceStatus, Progress, Service, Settings};
use otasim::device::{Behaviour, Device, Trust};
use otasim::volumes::Part;
use otasim::{conditions, lab, server};

const BUILDS: [(&str, Behaviour); 5] = [
    ("1.0", Behaviour::Good),
    ("1.1", Behaviour::Good),
    ("1.2", Behaviour::Good),
    ("sick", Behaviour::Unhealthy),
    ("crash", Behaviour::Crashing),
];

fn approver() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

fn subset(builds: &Builds, versions: &[&str]) -> Builds {
    let mut some = Builds::default();
    for version in versions {
        let line = builds.version(version).unwrap().to_string();
        let fields: Vec<&str> = line.split(' ').collect();
        some.add(&fields[1..]).unwrap();
    }
    some
}

static NEXT: AtomicU32 = AtomicU32::new(0);

fn id() -> String {
    format!("{:032x}", NEXT.fetch_add(1, Ordering::SeqCst))
}

fn supervisor() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ota-sim-supervisor");
        let status = Command::new(root.join("tools/build-ota-sim-supervisor.sh"))
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success());
        out
    })
}

struct Bench {
    dir: PathBuf,
    boards: PathBuf,
    all: Builds,
    devices: Vec<(String, Option<Child>)>,
    service: Option<Arc<Service>>,
    workers: Vec<JoinHandle<()>>,
}

impl Bench {
    fn new(names: &[&str]) -> Bench {
        Bench::knowing(names, &BUILDS.map(|(v, _)| v))
    }

    fn knowing(names: &[&str], known: &[&str]) -> Bench {
        let dir = env::temp_dir().join(format!("ota-{}-{}", std::process::id(), id()));
        fs::create_dir(&dir).unwrap();
        let boards = Path::new("/dev/shm").join(dir.file_name().unwrap());
        fs::create_dir(&boards).unwrap();
        Ledger::create(&dir.join("ledger")).unwrap();
        Journal::create(&dir.join("journal")).unwrap();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        let all = lab::make(&dir, &BUILDS.map(|(v, _)| v)).unwrap();
        let every = lab::sign(&approver(), 1, &all);
        let trust = Trust {
            controller: &key,
            approver: &approver().verifying_key(),
            approved: &every,
        };
        let builds = dir.join("builds");
        let registry = lab::create(&dir, &trust, names, &BUILDS, "1.1", &builds).unwrap();
        fs::write(dir.join("registry"), registry).unwrap();
        let list = lab::sign(&approver(), 1, &subset(&all, known));
        for name in names {
            fs::write(dir.join(name).join("approved"), &list).unwrap();
        }
        fs::write(dir.join("approved"), &list).unwrap();
        let mut bench = Bench {
            dir,
            boards,
            all,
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
            link_timeout: Duration::from_secs(20),
            prepare_limit: Duration::from_secs(5),
            ..Settings::default()
        };
        let end = Instant::now() + Duration::from_secs(5);
        let service = loop {
            let registry = Registry::load(&self.dir.join("registry")).unwrap();
            let key = SigningKey::from_bytes(&[7; 32]);
            match Service::open(&self.dir, registry, key, settings) {
                Ok(service) => break Arc::new(service),
                Err(e) if e.0.ends_with("Busy") && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        };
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

    fn simulator(&self, name: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opendot-ota-sim"));
        command
            .arg("run")
            .arg(&self.dir)
            .arg(name)
            .arg(supervisor())
            .arg(&self.boards)
            .stdin(Stdio::null());
        command
    }

    fn power_on(&mut self, name: &str) {
        let child = self.simulator(name).spawn().unwrap();
        self.devices.iter_mut().find(|d| d.0 == name).unwrap().1 = Some(child);
    }

    fn power_off(&mut self, name: &str) {
        let slot = &mut self.devices.iter_mut().find(|d| d.0 == name).unwrap().1;
        let mut child = slot.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn lost_power(&mut self, name: &str) {
        let slot = &mut self.devices.iter_mut().find(|d| d.0 == name).unwrap().1;
        let mut child = slot.take().unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the device still runs");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn conditions(&self, name: &str, changes: &[(&str, &str)]) {
        conditions::change(&self.dir.join(name), changes).unwrap();
    }

    fn record_faults(&self, name: &str, text: &str) {
        let path = self.dir.join(name).join("record-faults");
        let staged = path.with_extension("staged");
        fs::write(&staged, text).unwrap();
        fs::rename(&staged, &path).unwrap();
    }

    fn record_faults_left(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name).join("record-faults")).unwrap()
    }

    fn trials(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.dir.join(name).join("trials"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn uptime(&self) -> Option<f64> {
        let board = fs::read_dir(&self.boards).unwrap().next()?.unwrap().path();
        let text = fs::read_to_string(board.join("proc/uptime")).ok()?;
        text.split(' ').next()?.parse().ok()
    }

    fn until_uptime(&self, seconds: f64) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.uptime().is_none_or(|at| at < seconds) {
            assert!(Instant::now() < end, "{:?}", self.status("one"));
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn boots(&self, name: &str) -> u32 {
        let text = fs::read_to_string(self.dir.join(name).join("boots")).unwrap();
        text.parse().unwrap_or(0)
    }

    fn fault(&self, name: &str, text: &str) {
        fs::write(self.dir.join(name).join("fault"), text).unwrap();
    }

    fn stalled(&self, name: &str) {
        let mark = self.dir.join(name).join("stalled");
        let end = Instant::now() + Duration::from_secs(60);
        while !mark.exists() {
            assert!(Instant::now() < end, "{:?}", self.status(name));
            thread::sleep(Duration::from_millis(5));
        }
        fs::remove_file(mark).unwrap();
    }

    fn lost(&self, name: &str, op: &str) {
        let untouched = format!("lose-request {op} 100000");
        let end = Instant::now() + Duration::from_secs(60);
        while fs::read_to_string(self.dir.join(name).join("fault")).unwrap() == untouched {
            assert!(Instant::now() < end, "{:?}", self.status(name));
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn release(&self, name: &str) {
        fs::remove_file(self.dir.join(name).join("fault")).unwrap();
    }

    fn crash_controller(&mut self, name: &str) {
        let files = ["journal", "ledger"].map(|f| self.dir.join(f));
        let saved = files.each_ref().map(|f| fs::read(f).unwrap());
        self.stop();
        for (file, bytes) in files.iter().zip(saved) {
            fs::write(file, bytes).unwrap();
        }
        self.release(name);
        self.start();
    }

    fn snapshot(&self, name: &str) -> Snapshot {
        let copy = self.dir.join(id());
        fs::create_dir(&copy).unwrap();
        for entry in fs::read_dir(self.dir.join(name).join("cache")).unwrap() {
            let path = entry.unwrap().path();
            fs::copy(&path, copy.join(path.file_name().unwrap())).unwrap();
        }
        let mut store = FileStore::open(&copy).unwrap();
        Snapshot::load(&mut store)
    }

    fn record(&self, name: &str) -> Record {
        *self.snapshot(name).newest().unwrap()
    }

    fn named(&self, name: &str) -> [Option<Slot>; 2] {
        self.snapshot(name).copies.map(|c| match c {
            Copy::Valid { record, .. } => Some(record.active),
            _ => None,
        })
    }

    fn pair(&self, name: &str, slot: Slot) -> [Vec<u8>; 2] {
        Part::ALL.map(|p| {
            let volume = self.dir.join(name).join("volumes").join(p.volume(slot));
            fs::read(volume).unwrap()
        })
    }

    fn package(&self, version: &str) -> Package {
        self.all.version(version).unwrap().package
    }

    fn files(&self, version: &str) -> [PathBuf; 2] {
        let builds = self.dir.join("builds");
        let package = self.package(version);
        [system_path(&builds, &package), fit_path(&builds, &package)]
    }

    fn list(&self, sequence: u64, versions: &[&str]) -> Vec<u8> {
        lab::sign(&approver(), sequence, &subset(&self.all, versions))
    }

    fn carry(&self, list: &[u8]) {
        fs::write(self.dir.join("approved"), list).unwrap();
    }

    fn held(&self, name: &str) -> Vec<u8> {
        fs::read(self.dir.join(name).join("approved")).unwrap()
    }

    fn approve(&self, request: &[u8]) -> Option<String> {
        let dir = fs::canonicalize(self.dir.join("one")).unwrap();
        let mut stream = UnixStream::connect(server::socket(&dir)).unwrap();
        let _the_answer_decides = stream.write_all(request);
        let _closed_by_the_device = stream.shutdown(Shutdown::Write);
        next_line(&mut BufReader::new(stream)).ok()
    }

    fn offer(&self, list: &[u8]) -> Option<String> {
        self.approve(&[format!("approve {}\n", list.len()).as_bytes(), list].concat())
    }

    fn raw(&self, package: &str, slot: Slot, parts: &[&[u8]]) -> Vec<String> {
        let boot = *self.status("one").seen.unwrap().running.boot_id();
        let dir = fs::canonicalize(self.dir.join("one")).unwrap();
        let mut stream = UnixStream::connect(server::socket(&dir)).unwrap();
        writeln!(stream, "install {} {slot} {package}", hex(&boot)).unwrap();
        let mut answers = BufReader::new(stream.try_clone().unwrap());
        let mut lines = vec![next_line(&mut answers).unwrap()];
        if lines[0] == "ready" {
            for part in parts {
                let _the_answer_decides = stream.write_all(part);
            }
            let _closed_by_the_device = stream.shutdown(Shutdown::Write);
            lines.push(next_line(&mut answers).unwrap());
        }
        lines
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
        let end = Instant::now() + Duration::from_secs(5);
        let ledger = loop {
            match Ledger::open(&copy) {
                Err(ControlError::Busy) if Instant::now() < end => {
                    thread::sleep(Duration::from_millis(5));
                }
                ledger => break ledger.unwrap(),
            }
        };
        ledger.attempts().iter().map(|a| a.outcome).collect()
    }

    fn stored(&self) -> [Vec<u8>; 2] {
        ["journal", "ledger"].map(|name| fs::read(self.dir.join(name)).unwrap())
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
        let _removed = fs::remove_dir_all(&self.boards);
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
    b.fault("one", "stall fit 100");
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
    b.stalled("one");
    b.release("one");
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
            if op == "install" {
                let before = b.status("one").running;
                assert_eq!(b.install("one", version), some("transfer_unknown"));
                thread::sleep(Duration::from_millis(200));
                assert_eq!(b.status("one").running, before);
                assert_eq!(b.status("one").previous, None);
                assert_eq!(b.outcomes().len(), count);
            }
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
    for (op, version) in [("try", "1.1"), ("confirm", "1.2"), ("statement", "1.1")] {
        b.fault("one", &format!("lose-request {op} 100000"));
        let r = id();
        b.service().install(&r, "one", version).unwrap();
        b.lost("one", op);
        b.stop();
        b.fault("one", &format!("lose-request {op} 2"));
        b.start();
        assert_eq!(b.service().install(&r, "one", version), Ok(()));
        assert_eq!(b.finish(&r), None, "{op}");
        b.runs("one", version);
    }
    assert_eq!(b.outcomes(), [Outcome::Committed; 3]);
}

const POINTS: [&str; 5] = ["system 0", "system 3000", "fit 0", "fit 2500", "readback 0"];

#[test]
fn a_device_killed_at_any_point_of_the_transfer_keeps_its_active_pair() {
    let mut b = Bench::new(&["one"]);
    for (active, running, next) in [(Slot::A, "1.0", "1.1"), (Slot::B, "1.1", "1.2")] {
        let kept = b.pair("one", active);
        let trials = b.outcomes();
        for point in POINTS {
            b.fault("one", &format!("stall {point}"));
            let r = id();
            b.service().install(&r, "one", next).unwrap();
            b.stalled("one");
            let [system, fit] = b.pair("one", active.other());
            let expected = match point {
                "system 0" => (0, 0),
                "system 3000" => (3000, 0),
                "fit 0" => (lab::SYSTEM_BYTES, 0),
                "fit 2500" => (lab::SYSTEM_BYTES, 2500),
                _ => (lab::SYSTEM_BYTES, lab::FIT_BYTES),
            };
            assert_eq!((system.len(), fit.len()), expected, "{point}");
            assert!(!b.record("one").is_bootable(active.other()), "{point}");
            b.power_off("one");
            assert_eq!(b.finish(&r), some("transfer_unknown"), "{point}");
            b.release("one");
            b.power_on("one");
            b.wait("one", "back", |s| s.reachable);
            thread::sleep(Duration::from_millis(200));
            assert_eq!(b.pair("one", active.other()), [system, fit], "{point}");
            let record = b.record("one");
            assert_eq!(record.active, active);
            assert!(record.is_bootable(active) && !record.is_bootable(active.other()));
            assert_eq!(b.pair("one", active), kept, "{point}");
            assert_eq!(b.service().install(&r, "one", next), Ok(()));
            assert_eq!(b.finish(&r), some("transfer_unknown"));
            b.runs("one", running);
            assert_eq!(b.status("one").previous, None);
            assert_eq!(b.outcomes(), trials);
        }
        assert_eq!(b.install("one", next), None);
        assert_eq!(b.pair("one", active), kept);
        b.runs("one", next);
    }
}

#[test]
fn a_controller_killed_during_the_transfer_never_sends_again() {
    let mut b = Bench::new(&["one"]);
    let kept = b.pair("one", Slot::A);
    for point in POINTS {
        b.fault("one", &format!("stall {point}"));
        let r = id();
        b.service().install(&r, "one", "1.1").unwrap();
        b.stalled("one");
        b.crash_controller("one");
        assert_eq!(b.finish(&r), some("transfer_unknown"), "{point}");
        b.wait("one", "back", |s| s.seen.is_some());
        b.runs("one", "1.0");
        assert_eq!(b.pair("one", Slot::A), kept);
        assert!(b.outcomes().is_empty());
        assert!(!b.dir.join("one/stalled").exists());
    }
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
}

#[test]
fn a_transfer_that_is_not_the_approved_build_is_never_bootable() {
    let b = Bench::new(&["one"]);
    let kept = b.pair("one", Slot::A);
    let [system, fit] = b.files("1.1").map(|p| fs::read(p).unwrap());
    let [other_system, other_fit] = b.files("1.2").map(|p| fs::read(p).unwrap());
    let package = b.package("1.1");
    let line = package.to_string();
    let flip = |data: &[u8], at: usize| {
        let mut data = data.to_vec();
        data[at] ^= 1;
        data
    };
    let wrong_system = "refused system-is-not-the-approved-one";
    let wrong_fit = "refused fit-is-not-the-approved-one";
    let cases: [(&[&[u8]], &str); 12] = [
        (&[], "refused system-too-short"),
        (&[&system[..4000]], "refused system-too-short"),
        (&[&flip(&system, 0), &fit], wrong_system),
        (&[&flip(&system, 8191), &fit], wrong_system),
        (&[&other_system, &fit], wrong_system),
        (&[&fit, &system], wrong_system),
        (&[&system[..8191], &fit], wrong_system),
        (&[&system], "refused fit-too-short"),
        (&[&system, &fit[..4999]], "refused fit-too-short"),
        (&[&system, &flip(&fit, 4999)], wrong_fit),
        (&[&system, &other_fit], wrong_fit),
        (&[&system, &fit, b"x"], "refused too-long"),
    ];
    for (parts, answer) in cases {
        assert_eq!(b.raw(&line, Slot::B, parts), ["ready", answer]);
        let record = b.record("one");
        assert_eq!(record.active, Slot::A);
        assert!(!record.is_bootable(Slot::B), "{answer}");
        assert_eq!(b.pair("one", Slot::A), kept);
    }
    let stale = b.record("one").seq;
    let mut mixed = [package; 5];
    mixed[0].identity.system = b.package("1.2").identity.system;
    mixed[1].identity.fit_sha256 = [5; 32];
    mixed[2].fit_bytes -= 1;
    mixed[3].identity.system.bytes += 4096;
    mixed[4].identity.system.sha256[31] ^= 1;
    for package in mixed {
        let answer = b.raw(&package.to_string(), Slot::B, &[&system, &fit]);
        assert_eq!(answer, ["refused not-approved"]);
    }
    for bad in ["", "1 2 3", "../a ../b ../c ../d", &format!("{line} x")] {
        assert_eq!(b.raw(bad, Slot::B, &[]), ["refused malformed"]);
    }
    let own = b.raw(&line, Slot::A, &[&system, &fit]);
    assert!(own.len() == 1 && own[0].starts_with("refused "), "{own:?}");
    assert_eq!(b.record("one").seq, stale);
    assert_eq!(b.pair("one", Slot::A), kept);
    assert!(b.outcomes().is_empty());
    assert_eq!(b.install("one", "1.1"), None);
}

#[test]
fn only_the_readback_sees_a_write_that_changed_the_data() {
    let b = Bench::new(&["one"]);
    for fault in ["system 0", "system 8191", "fit 0", "fit 4999"] {
        b.fault("one", &format!("corrupt {fault}"));
        let error = b.install("one", "1.1").unwrap();
        assert!(error.starts_with("device_refused:"), "{fault}: {error}");
        assert!(!error.contains("approved-one"), "{fault}: {error}");
        assert!(!b.record("one").is_bootable(Slot::B));
        b.runs("one", "1.0");
        b.release("one");
    }
    assert!(b.outcomes().is_empty());
    assert_eq!(b.install("one", "1.1"), None);
}

#[test]
fn a_damaged_or_swapped_source_never_reaches_the_device() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let record = b.record("one");
    let pairs = [Slot::A, Slot::B].map(|s| b.pair("one", s));
    let swapped = b.files("1.0");
    for (path, other) in b.files("1.2").into_iter().zip(swapped) {
        let good = fs::read(&path).unwrap();
        let mut changed = good.clone();
        changed[77] ^= 1;
        let longer = [&good[..], b"x"].concat();
        for bad in [
            changed,
            longer,
            good[..good.len() - 1].to_vec(),
            fs::read(&other).unwrap(),
        ] {
            fs::write(&path, bad).unwrap();
            assert_eq!(b.install("one", "1.2"), some("build_not_available"));
        }
        fs::remove_file(&path).unwrap();
        assert_eq!(b.install("one", "1.2"), some("build_not_available"));
        let aside = path.with_extension("aside");
        fs::write(&aside, &good).unwrap();
        symlink(&aside, &path).unwrap();
        assert_eq!(b.install("one", "1.2"), some("build_not_available"));
        fs::remove_file(&path).unwrap();
        fs::write(&path, &good).unwrap();
    }
    assert_eq!(b.record("one"), record);
    assert_eq!([Slot::A, Slot::B].map(|s| b.pair("one", s)), pairs);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    assert_eq!(b.rollback("one"), None);
    assert_eq!(b.install("one", "1.2"), None);
}

#[test]
fn one_transfer_and_one_process_at_a_time_hold_a_device() {
    let b = Bench::new(&["one"]);
    let second = b.simulator("one").stderr(Stdio::null()).status().unwrap();
    assert!(!second.success());
    b.fault("one", "stall system 3000");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.stalled("one");
    let line = b.package("1.2").to_string();
    assert_eq!(b.raw(&line, Slot::B, &[]), ["refused busy"]);
    assert_eq!(b.service().install(&id(), "one", "1.2"), Err(Denied::Busy));
    b.release("one");
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");
    assert_eq!(b.outcomes(), [Outcome::Committed]);
}

#[test]
fn an_unreadable_retained_pair_cannot_lose_its_approval() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let held = b.held("one");
    let next = b.list(2, &["1.1", "1.2"]);
    for part in Part::ALL {
        let path = b.dir.join("one/volumes").join(part.volume(Slot::A));
        let hidden = path.with_extension("hidden");
        fs::rename(&path, &hidden).unwrap();
        let reply = b.offer(&next);
        fs::rename(&hidden, &path).unwrap();
        assert_eq!(reply.as_deref(), Some("refused approval-retained-unknown"));
        assert_eq!(b.held("one"), held);
    }
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
}

#[test]
fn a_damaged_retained_build_is_not_rolled_back_to() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    for part in Part::ALL {
        let path = b.dir.join("one/volumes").join(part.volume(Slot::A));
        let good = fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[4000] ^= 1;
        fs::write(&path, bad).unwrap();
        let error = b.rollback("one").unwrap();
        assert!(error.starts_with("device_refused:"), "{error}");
        b.runs("one", "1.1");
        fs::write(&path, good).unwrap();
    }
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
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

#[test]
fn a_later_approved_build_is_installed_and_rolled_back() {
    let mut b = Bench::knowing(&["one"], &["1.0"]);
    let kept = b.pair("one", Slot::A);
    let record = b.record("one");
    assert_eq!(b.install("one", "1.1"), some("device_refused:not-approved"));
    fs::remove_file(b.dir.join("approved")).unwrap();
    assert_eq!(b.install("one", "1.1"), some("device_refused:not-approved"));
    assert_eq!(b.record("one"), record);
    assert_eq!(b.held("one"), b.list(1, &["1.0"]));
    let list = b.list(2, &["1.0", "1.1"]);
    b.carry(&list);
    assert_eq!(b.install("one", "1.1"), None);
    assert_eq!(b.held("one"), list);
    assert_eq!(b.pair("one", Slot::A), kept);
    b.runs("one", "1.1");
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    assert_eq!(b.rollback("one"), None);
    b.power_off("one");
    b.power_on("one");
    b.wait("one", "a cold start", |s| {
        s.seen
            .is_some_and(|s| s.running.boot().reason != BootReason::Trial)
    });
    b.runs("one", "1.1");
    assert_eq!(b.held("one"), list);
    let next = b.list(3, &["1.1", "1.2"]);
    b.carry(&next);
    assert_eq!(
        b.install("one", "1.2"),
        some("device_refused:approval-drops-the-retained-build")
    );
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    assert_eq!(b.held("one"), list);
}

#[test]
fn a_list_that_is_not_the_approvers_next_one_changes_nothing() {
    let b = Bench::knowing(&["one"], &["1.0"]);
    let held = b.list(5, &["1.0", "1.1"]);
    assert_eq!(b.offer(&held).unwrap(), "ok 5");
    assert_eq!(
        b.install("one", "1.1"),
        some("device_refused:approval-older")
    );
    b.carry(&held);
    assert_eq!(b.install("one", "1.1"), None);
    let record = b.record("one");
    let pairs = [Slot::A, Slot::B].map(|s| b.pair("one", s));
    let all = BUILDS.map(|(v, _)| v);
    let next = b.list(6, &all);
    let flipped = |at: usize| {
        let mut list = next.clone();
        list[at] ^= 1;
        list
    };
    let controller = SigningKey::from_bytes(&[7; 32]);
    let text = String::from_utf8(next.clone()).unwrap();
    let body = &text[..text.rfind("signature ").unwrap()];
    let old = String::from_utf8(held.clone()).unwrap();
    let old_signature = &old[old.rfind("signature ").unwrap()..];
    let cases = [
        (lab::sign(&controller, 6, &b.all), "approval-bad-signature"),
        (flipped(30), "approval-bad-signature"),
        (flipped(60), "approval-bad-signature"),
        (
            format!("{body}{old_signature}").into_bytes(),
            "approval-bad-signature",
        ),
        (
            text.replace("sequence 6", "sequence 7").into_bytes(),
            "approval-bad-signature",
        ),
        (body.as_bytes().to_vec(), "approval-not-signed"),
        (Vec::new(), "approval-not-signed"),
        (next[..next.len() - 1].to_vec(), "approval-not-signed"),
        ([&next[..], b"\n"].concat(), "approval-not-signed"),
        (vec![255; 100], "approval-not-signed"),
        (b.list(4, &all), "approval-older"),
        (b.list(1, &["1.0"]), "approval-older"),
        (b.list(5, &all), "approval-conflicts"),
        (
            b.list(6, &["1.0", "1.2"]),
            "approval-drops-the-running-build",
        ),
        (
            b.list(6, &["1.1", "1.2"]),
            "approval-drops-the-retained-build",
        ),
        (b.list(6, &[]), "approval-malformed"),
        (b.list(0, &all), "approval-malformed"),
        (vec![b'x'; MAX_LIST_BYTES + 1], "approval-too-long"),
    ];
    for (list, why) in &cases {
        assert_eq!(b.offer(list).unwrap(), format!("refused {why}"));
        assert_eq!(b.held("one"), held, "{why}");
    }
    let claims = |bytes: usize| [format!("approve {bytes}\n").as_bytes(), &next].concat();
    for (request, why) in [
        (claims(next.len() + 1), "approval-interrupted"),
        (claims(next.len() - 1), "approval-too-long"),
        (b"approve x\n".to_vec(), "malformed"),
        (b"approve\n".to_vec(), "malformed"),
    ] {
        assert_eq!(b.approve(&request).unwrap(), format!("refused {why}"));
        assert_eq!(b.held("one"), held, "{why}");
    }
    assert!(!b.dir.join("one/approved.new").exists());
    assert_eq!(b.record("one"), record);
    assert_eq!([Slot::A, Slot::B].map(|s| b.pair("one", s)), pairs);
    for bad in [vec![b'x'; MAX_LIST_BYTES + 1], next.clone()] {
        b.carry(&bad);
        let path = b.dir.join("approved");
        if bad == next {
            fs::rename(&path, b.dir.join("aside")).unwrap();
            symlink(b.dir.join("aside"), &path).unwrap();
        }
        assert_eq!(b.install("one", "1.2"), some("approval_not_available"));
    }
    assert_eq!(b.status("one").previous.as_deref(), Some("1.0"));
    assert_eq!(b.offer(&held).unwrap(), "ok 5");
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    assert_eq!(b.offer(&next).unwrap(), "ok 6");
    assert_eq!(b.held("one"), next);
}

#[test]
fn a_lost_approval_is_sent_again_and_starts_nothing_by_itself() {
    let mut b = Bench::knowing(&["one"], &["1.0"]);
    for (kind, sequence, version) in [("lose-request", 2, "1.1"), ("lose-reply", 3, "1.2")] {
        let list = b.list(sequence, &["1.0", "1.1", "1.2"]);
        b.carry(&list);
        b.fault("one", &format!("{kind} approve 3"));
        assert_eq!(b.install("one", version), None, "{kind}");
        assert_eq!(b.held("one"), list);
        b.runs("one", version);
    }
    let before = b.record("one");
    let list = b.list(4, &BUILDS.map(|(v, _)| v));
    b.carry(&list);
    b.fault("one", "lose-reply approve 100000");
    let r = id();
    b.service().install(&r, "one", "sick").unwrap();
    while b.held("one") != list {
        thread::sleep(Duration::from_millis(5));
    }
    b.stop();
    b.start();
    assert_eq!(b.finish(&r), some("device_silent"));
    assert_eq!(b.record("one"), before);
    assert_eq!(b.status("one").previous.as_deref(), Some("1.1"));
    assert_eq!(b.outcomes(), [Outcome::Committed; 2]);
    b.release("one");
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.1");
}

#[test]
fn a_kill_around_the_approval_leaves_the_old_or_the_new_list() {
    let mut b = Bench::knowing(&["one"], &["1.0"]);
    let old = b.held("one");
    let new = b.list(2, &["1.0", "1.1"]);
    b.carry(&new);
    let pair = b.pair("one", Slot::A);
    for (point, stored) in [
        ("approval-checked", false),
        ("approval-written", false),
        ("approval-stored", true),
    ] {
        for device_dies in [true, false] {
            fs::write(b.dir.join("one/approved"), &old).unwrap();
            let record = b.record("one");
            b.fault("one", &format!("stall {point} 0"));
            let r = id();
            b.service().install(&r, "one", "1.1").unwrap();
            b.stalled("one");
            assert_eq!(b.offer(&new).unwrap(), "refused busy");
            let held = if stored { &new } else { &old };
            assert_eq!(&b.held("one"), held, "{point}");
            assert_eq!(b.record("one"), record);
            assert_eq!(b.pair("one", Slot::A), pair);
            if device_dies {
                b.power_off("one");
                assert_eq!(&b.held("one"), held, "{point}");
                b.release("one");
                b.power_on("one");
            } else {
                b.crash_controller("one");
            }
            assert_eq!(b.finish(&r), None, "{point}");
            assert_eq!(b.held("one"), new);
            b.runs("one", "1.1");
            assert_eq!(b.rollback("one"), None);
            b.runs("one", "1.0");
        }
    }
    b.power_off("one");
    fs::write(b.dir.join("one/approved.new"), &new[..100]).unwrap();
    b.power_on("one");
    b.wait("one", "back", |s| s.reachable);
    assert_eq!(b.held("one"), new);
    let next = b.list(3, &["1.0", "1.1", "1.2"]);
    b.carry(&next);
    assert_eq!(b.install("one", "1.2"), None);
    assert_eq!(b.held("one"), next);
}

#[test]
fn an_approval_during_a_transfer_waits_and_during_a_trial_keeps_both_pairs() {
    let b = Bench::new(&["one"]);
    b.fault("one", "stall fit 2500");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.stalled("one");
    let held = b.held("one");
    let next = b.list(2, &["1.0", "1.1"]);
    assert_eq!(b.offer(&next).unwrap(), "refused busy");
    assert_eq!(b.held("one"), held);
    b.fault("one", "lose-request confirm 1000");
    b.wait("one", "a trial", |s| s.trial_open);
    let end = Instant::now() + Duration::from_secs(2);
    while b.offer(&b.list(2, &["1.0"])).unwrap() != "refused approval-drops-the-running-build" {
        assert!(Instant::now() < end);
    }
    assert_eq!(
        b.offer(&b.list(2, &["1.1"])).unwrap(),
        "refused approval-drops-the-retained-build"
    );
    assert_eq!(b.offer(&next).unwrap(), "ok 2");
    b.release("one");
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");
}

#[test]
fn a_device_is_set_up_only_with_a_list_of_a_separate_approver() {
    let b = Bench::new(&["one"]);
    let controller = SigningKey::from_bytes(&[7; 32]);
    let create = |approver: &SigningKey, list: &[u8]| {
        let trust = Trust {
            controller: &controller.verifying_key(),
            approver: &approver.verifying_key(),
            approved: list,
        };
        let home = b.dir.join("new");
        let first = b.package("1.0");
        let result = Device::create(&home, &trust, "", &b.dir.join("builds"), &first);
        (result.map(drop).map_err(|e| e.to_string()), home.exists())
    };
    let own = lab::sign(&controller, 1, &b.all);
    for (key, list, why) in [
        (
            &controller,
            &own,
            "the controller's key cannot approve builds",
        ),
        (&approver(), &own, "bad-signature"),
        (
            &approver(),
            &b.list(1, &["1.1"]),
            "the first build is not approved",
        ),
    ] {
        assert_eq!(create(key, list), (Err(why.to_owned()), false));
    }
    assert_eq!(create(&approver(), &b.list(1, &["1.0"])), (Ok(()), true));
    let held = Approved::open(&approver().verifying_key(), &b.held("new")).unwrap();
    assert_eq!(held.sequence, 1);
}

#[test]
fn a_damaged_stored_list_is_not_used() {
    let mut b = Bench::new(&["one"]);
    b.power_off("one");
    let mut list = b.held("one");
    list[40] ^= 1;
    fs::write(b.dir.join("one/approved"), list).unwrap();
    let started = b.simulator("one").output().unwrap();
    assert!(!started.status.success());
    let why = String::from_utf8(started.stderr).unwrap();
    assert!(
        why.contains("the stored approval is bad-signature"),
        "{why}"
    );
}

#[test]
fn a_queued_install_is_blocked_before_transfer_if_another_device_fails() {
    let mut b = Bench::new(&["one", "two"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    fs::write(
        b.dir.join("one/volumes").join(Part::Fit.volume(Slot::B)),
        b"damaged",
    )
    .unwrap();
    b.power_off("two");
    b.wait("two", "off", |s| !s.reachable);
    let before = b.record("two");
    let pair = b.pair("two", Slot::B);
    let request = id();
    b.service().install(&request, "two", "1.1").unwrap();
    b.power_on("one");
    b.wait("one", "failure recorded", |s| s.reverted);
    assert_eq!(b.status("two").blocked, ["1.1"]);
    b.power_on("two");
    assert_eq!(b.finish(&request), some("build_failed"));
    assert_eq!(b.record("two"), before);
    assert_eq!(b.pair("two", Slot::B), pair);
    assert_eq!(b.outcomes(), [Outcome::Failed]);
}

#[test]
fn a_failed_ledger_write_stops_monitoring_before_publishing_the_fallback() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    fs::write(
        b.dir.join("one/volumes").join(Part::Fit.volume(Slot::B)),
        b"damaged",
    )
    .unwrap();
    fs::create_dir(b.dir.join("ledger.new")).unwrap();
    b.power_on("one");
    let end = Instant::now() + Duration::from_secs(30);
    while !b.workers.iter().all(JoinHandle::is_finished) {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(b.service().wait_for_stop().is_some());
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    assert_eq!(b.status("one").running.as_deref(), Some("1.1"));
    b.stop();
    fs::remove_dir(b.dir.join("ledger.new")).unwrap();
    b.start();
    let first = b.wait("one", "first observation after restart", |s| {
        s.seen.is_some()
    });
    assert_eq!(
        first.seen.unwrap().running.boot().reason,
        BootReason::Fallback
    );
    assert!(first.reverted);
    assert_eq!(first.blocked, ["1.1"]);
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    b.stop();
    b.start();
    assert_eq!(b.status("one").blocked, ["1.1"]);
    b.service().allow_retry(&id(), "one", "1.1").unwrap();
    b.stop();
    b.start();
    b.wait("one", "same fallback after approval", |s| s.seen.is_some());
    assert_eq!(b.outcomes(), [Outcome::RetryAllowed]);
    assert!(b.status("one").blocked.is_empty());
}

#[test]
fn preparation_records_a_fallback_before_finishing_the_new_request() {
    let mut b = Bench::new(&["one", "two"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    b.wait("one", "off", |s| !s.reachable);
    fs::write(
        b.dir.join("one/volumes").join(Part::Fit.volume(Slot::B)),
        b"damaged",
    )
    .unwrap();
    let request = id();
    b.service().install(&request, "one", "1.2").unwrap();
    b.power_on("one");
    let first = b.wait("one", "fallback", |s| {
        s.seen
            .is_some_and(|seen| seen.running.boot().reason == BootReason::Fallback)
    });
    assert_eq!(first.blocked, ["1.1"]);
    assert_eq!(b.finish(&request), some("device_not_committed"));
    assert_eq!(
        b.service().install(&id(), "two", "1.1"),
        Err(Denied::BuildFailed)
    );
    assert_eq!(b.outcomes(), [Outcome::Failed]);
}

#[test]
fn a_changed_running_pair_cannot_cost_the_device_its_fallback() {
    for active in Slot::ALL {
        let mut b = Bench::new(&["one"]);
        assert_eq!(b.install("one", "1.1"), None);
        if active == Slot::A {
            assert_eq!(b.rollback("one"), None);
        }
        b.power_off("one");
        b.power_on("one");
        b.wait("one", "normal boot", |s| {
            s.seen.is_some_and(|seen| {
                seen.committed && seen.running.boot().reason == BootReason::Normal
            })
        });
        let previous = b.status("one").previous.unwrap();
        let fallback = b.pair("one", active.other());
        let original = b.pair("one", active);
        let before = b.snapshot("one");
        let boots = b.boots("one");
        let outcomes = b.outcomes();
        let paths = Part::ALL.map(|part| b.dir.join("one/volumes").join(part.volume(active)));
        let replacement = b.files("1.2").map(|file| fs::read(file).unwrap());
        for case in ["system", "fit", "missing", "approved"] {
            let mut changed = original.clone();
            match case {
                "system" => changed[0][4000] ^= 1,
                "fit" => changed[1][4000] ^= 1,
                "missing" => fs::remove_file(&paths[0]).unwrap(),
                "approved" => changed = replacement.clone(),
                _ => unreachable!(),
            }
            if case != "missing" {
                for (file, bytes) in paths.iter().zip(&changed) {
                    fs::write(file, bytes).unwrap();
                }
            }
            assert_eq!(
                b.install("one", "1.2"),
                some("device_refused:running-pair-unverified"),
                "{active} {case}"
            );
            assert_eq!(b.snapshot("one"), before);
            assert_eq!(b.pair("one", active.other()), fallback);
            assert_eq!(b.boots("one"), boots);
            assert_eq!(b.outcomes(), outcomes);
            assert_eq!(b.status("one").previous.as_ref(), Some(&previous));
            for (file, bytes) in paths.iter().zip(&original) {
                fs::write(file, bytes).unwrap();
            }
        }
        assert_eq!(b.rollback("one"), None);
        b.runs("one", &previous);
    }
}

#[test]
fn trial_rechecks_both_pairs_after_install_before_reboot() {
    let b = Bench::new(&["one"]);
    let [system, fit] = b.files("1.1").map(|p| fs::read(p).unwrap());
    let package = b.package("1.1");
    let answers = b.raw(&package.to_string(), Slot::B, &[&system, &fit]);
    let record = b.record("one");
    assert_eq!(answers, ["ready".to_string(), format!("ok {}", record.seq)]);
    let boot = *b.status("one").seen.unwrap().running.boot_id();
    let boots = b.boots("one");
    let dir = fs::canonicalize(b.dir.join("one")).unwrap();
    let snapshot = b.snapshot("one");
    let refused = |op: &str, seq: u32, build: bootctl::BuildIdentity, reason: &str| {
        let mut stream = UnixStream::connect(server::socket(&dir)).unwrap();
        writeln!(
            stream,
            "{op} {} b {} {} {} {}",
            hex(&boot),
            seq,
            hex(&build.fit_sha256),
            build.system.bytes,
            hex(&build.system.sha256)
        )
        .unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        assert_eq!(
            next_line(&mut BufReader::new(stream)).unwrap(),
            format!("refused {reason}")
        );
        assert_eq!(b.boots("one"), boots);
        assert!(b.trials("one").is_empty());
        assert_eq!(b.snapshot("one"), snapshot);
    };
    let attempt = |op: &str, build: bootctl::BuildIdentity| {
        let reason = if op == "try" {
            "trial-pair-unverified"
        } else {
            "the-slot-holds-another-build"
        };
        refused(op, record.seq, build, reason);
    };
    for op in ["try", "try-retained"] {
        for seq in [record.seq - 1, record.seq + 1] {
            refused(op, seq, package.identity, "another-seq");
        }
    }
    for slot in Slot::ALL {
        for part in Part::ALL {
            let path = dir.join("volumes").join(part.volume(slot));
            let original = fs::read(&path).unwrap();
            let mut damaged = original.clone();
            *damaged.last_mut().unwrap() ^= 1;
            fs::write(&path, damaged).unwrap();
            attempt("try", package.identity);
            if slot == Slot::B {
                attempt("try-retained", package.identity);
            }
            fs::write(&path, original).unwrap();
        }
    }
    let mut other = package.identity;
    other.system.sha256[31] ^= 1;
    attempt("try", other);
    attempt("try-retained", other);
    let list = dir.join("approved");
    let original = fs::read(&list).unwrap();
    for kept in ["1.0", "1.1"] {
        fs::write(&list, b.list(2, &[kept])).unwrap();
        attempt("try", package.identity);
        if kept == "1.0" {
            attempt("try-retained", package.identity);
        }
    }
    fs::write(&list, original).unwrap();
    assert_eq!(b.install("one", "1.1"), None);
    b.runs("one", "1.1");
}

#[test]
fn a_rollback_needs_the_approval_of_its_target_only() {
    let b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let trials = b.trials("one");
    let snapshot = b.snapshot("one");
    let list = b.dir.join("one/approved");
    fs::write(&list, b.list(2, &["1.1"])).unwrap();
    assert_eq!(
        b.rollback("one"),
        some("device_refused:the-slot-holds-another-build")
    );
    b.runs("one", "1.1");
    assert_eq!(b.trials("one"), trials);
    assert_eq!(b.snapshot("one"), snapshot);
    fs::write(&list, b.list(3, &["1.0"])).unwrap();
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
}

#[test]
fn explicit_rollback_can_leave_a_damaged_running_pair() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    b.power_off("one");
    b.power_on("one");
    b.wait("one", "normal boot", |s| {
        s.seen.is_some_and(|seen| {
            seen.committed
                && seen.running.boot().reason == BootReason::Normal
                && seen.running.boot().slot == Slot::B
        })
    });
    let path = b.dir.join("one/volumes").join(Part::Fit.volume(Slot::B));
    let mut broken = fs::read(&path).unwrap();
    broken[0] ^= 1;
    fs::write(&path, broken).unwrap();
    let request = id();
    b.fault("one", "lose-request try-retained 100000");
    b.service().rollback(&request, "one").unwrap();
    b.lost("one", "try-retained");
    b.stop();
    assert_eq!(b.outcomes(), [Outcome::Committed, Outcome::Started]);
    b.fault("one", "lose-request try-retained 1");
    b.start();
    assert_eq!(b.finish(&request), None);
    assert_eq!(b.outcomes(), [Outcome::Committed, Outcome::Committed]);
    assert_eq!(
        fs::read_to_string(b.dir.join("one/fault")).unwrap(),
        "lose-request try-retained 0"
    );
    b.runs("one", "1.0");
    assert_eq!(b.record("one").active, Slot::A);
}

#[test]
fn a_refused_install_trial_keeps_an_explicit_way_out() {
    let mut b = Bench::new(&["one", "two"]);
    let boots = b.boots("one");
    let request = id();
    b.fault("one", "lose-request try 100000");
    b.service().install(&request, "one", "1.1").unwrap();
    b.lost("one", "try");
    b.stop();
    let pending = fs::read(b.dir.join("journal")).unwrap();
    let path = b.dir.join("one/volumes").join(Part::Fit.volume(Slot::A));
    let mut damaged = fs::read(&path).unwrap();
    damaged[1] ^= 1;
    fs::write(&path, damaged).unwrap();
    let snapshot = b.snapshot("one");
    b.release("one");
    b.start();
    assert_eq!(b.finish(&request), some("trial_not_started"));
    assert_eq!(b.outcomes(), [Outcome::NotStarted]);
    assert_eq!(b.boots("one"), boots);
    assert_eq!(b.snapshot("one"), snapshot);
    assert!(b.trials("one").is_empty());
    b.stop();
    fs::write(b.dir.join("journal"), pending).unwrap();
    b.start();
    assert_eq!(b.finish(&request), some("trial_not_started"));
    assert_eq!(b.boots("one"), boots);
    assert_eq!(b.outcomes(), [Outcome::NotStarted]);
    let status = b.status("one");
    assert!(!status.trial_open && status.blocked.is_empty());
    assert_eq!(status.last_trial_refusal, Some("trial-pair-unverified"));
    assert_eq!(status.previous.as_deref(), Some("1.1"));
    assert_eq!(b.install("two", "1.1"), None);
    let retained = b.dir.join("one/volumes").join(Part::System.volume(Slot::B));
    let good = fs::read(&retained).unwrap();
    let mut broken = good.clone();
    broken[0] ^= 1;
    fs::write(&retained, broken).unwrap();
    assert_eq!(
        b.rollback("one"),
        some("device_refused:the-slot-holds-another-build")
    );
    assert_eq!(b.snapshot("one"), snapshot);
    assert_eq!(b.boots("one"), boots);
    assert!(b.trials("one").is_empty());
    assert_eq!(b.outcomes(), [Outcome::NotStarted, Outcome::Committed]);
    fs::write(retained, good).unwrap();
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.1");
    assert_eq!(
        b.outcomes(),
        [Outcome::NotStarted, Outcome::Committed, Outcome::Committed]
    );
}

#[test]
fn a_late_rollback_refusal_survives_restart_and_allows_explicit_retry() {
    let mut b = Bench::new(&["one"]);
    assert_eq!(b.install("one", "1.1"), None);
    let trials = b.trials("one");
    let mut outcomes = vec![Outcome::Committed];
    for part in Part::ALL {
        let request = id();
        b.fault("one", "lose-request try-retained 100000");
        b.service().rollback(&request, "one").unwrap();
        b.lost("one", "try-retained");
        b.stop();
        let pending = fs::read(b.dir.join("journal")).unwrap();
        let boots = b.boots("one");
        let snapshot = b.snapshot("one");
        let path = b.dir.join("one/volumes").join(part.volume(Slot::A));
        let original = fs::read(&path).unwrap();
        let mut damaged = original.clone();
        damaged[0] ^= 1;
        fs::write(&path, &damaged).unwrap();
        b.release("one");
        b.start();
        assert_eq!(b.finish(&request), some("trial_not_started"));
        outcomes.push(Outcome::NotStarted);
        assert_eq!(b.outcomes(), outcomes);
        b.stop();
        fs::write(b.dir.join("journal"), pending).unwrap();
        fs::write(&path, original).unwrap();
        b.start();
        assert_eq!(b.finish(&request), some("trial_not_started"));
        assert_eq!(b.outcomes(), outcomes);
        assert_eq!(b.boots("one"), boots);
        assert_eq!(b.snapshot("one"), snapshot);
        assert_eq!(b.trials("one"), trials);
        let status = b.status("one");
        assert!(!status.trial_open && status.blocked.is_empty());
        assert_eq!(
            status.last_trial_refusal,
            Some("the-slot-holds-another-build")
        );
        assert_eq!(status.previous.as_deref(), Some("1.0"));
        b.runs("one", "1.1");
    }
    assert_eq!(b.rollback("one"), None);
    b.runs("one", "1.0");
    assert_eq!(b.status("one").last_trial_refusal, None);
    outcomes.push(Outcome::Committed);
    assert_eq!(b.outcomes(), outcomes);
    assert_eq!(b.trials("one").len(), trials.len() + 1);
}
