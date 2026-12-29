use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Barrier, OnceLock};
use std::thread;

use bootctl::confirm::{Nonce, SIGNATURE_BYTES, SigningKey};
use bootctl::control::Ledger;
use bootctl::identity::hex;
use bootctl::slot::Slot;
use bootctl::uboot_bundle::{Manifest, sample};
use bootctl::uboot_fit::sample::{image, with_os};
use bootctl::uboot_ota::{Held, Status, Witness};

use super::super::Settings;
use super::*;
use crate::journal::Journal;
use crate::loader::{Bundle, DIRECTORY};
use crate::registry::{HEADER, Registry};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn device_key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

fn approver() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}

fn controller() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

struct Build {
    manifest: Manifest,
    signed: Vec<u8>,
    image: Vec<u8>,
}

const NAMES_U_BOOT: u8 = 4;

fn build(n: usize) -> &'static Build {
    static BUILDS: OnceLock<Vec<Build>> = OnceLock::new();
    let builds = BUILDS.get_or_init(|| {
        (1..=5)
            .map(|n| {
                let mut image = image(Slot::B, u32::from(n), "2026.10", n, b"key");
                if n == NAMES_U_BOOT {
                    image = with_os(&image, b"u-boot\0");
                }
                let manifest = Manifest::describe(&image, vec![sample::bl2()]).unwrap();
                Build {
                    signed: sample::sign(&approver(), &manifest),
                    manifest,
                    image,
                }
            })
            .collect()
    });
    &builds[n - 1]
}

fn held(n: usize, slot: Slot) -> Held {
    let loader = build(n).manifest.loader(slot);
    Held::Loader {
        sha256: loader.sha256,
        id: loader.id,
        sequence: build(n).manifest.sequence,
        label: build(n).manifest.version.clone(),
    }
}

struct Board {
    boot: u8,
    guard: Guard,
    os_committed: bool,
    running: Option<[u8; 32]>,
    held: [Held; 2],
    dead: Vec<[u8; 32]>,
}

struct Fake {
    board: RefCell<Board>,
    witness: RefCell<Witness>,
    reachable: Cell<bool>,
    silent: Cell<bool>,
    lose_the_try: Cell<bool>,
    refuse_the_try: Cell<bool>,
    lose_the_image: Cell<bool>,
    refuse: Cell<Option<&'static str>>,
    stages: Cell<u32>,
    tries: Cell<u32>,
}

impl Fake {
    fn running(slot: Slot, a: Held, b: Held) -> Fake {
        let held = [a, b];
        let running = match &held[slot as usize] {
            Held::Loader { id, .. } => Some(*id),
            _ => None,
        };
        Fake {
            board: RefCell::new(Board {
                boot: 1,
                guard: Guard::Stable {
                    slot,
                    erased: false,
                },
                os_committed: true,
                running,
                held,
                dead: Vec::new(),
            }),
            witness: RefCell::new(Witness::new(device_key(), controller().verifying_key())),
            reachable: Cell::new(true),
            silent: Cell::new(false),
            lose_the_try: Cell::new(false),
            refuse_the_try: Cell::new(false),
            lose_the_image: Cell::new(false),
            refuse: Cell::new(None),
            stages: Cell::new(0),
            tries: Cell::new(0),
        }
    }

    fn status(&self) -> Status {
        let board = self.board.borrow();
        let bytes = match &board.guard {
            Guard::Stable { slot: Slot::A, .. } => [0x8f, 0x8e],
            Guard::Stable { slot: Slot::B, .. } => [0x8e, 0x8f],
            Guard::Trial(Slot::A) => [0x1f, 0x8e],
            Guard::Trial(Slot::B) => [0x8e, 0x1f],
            _ => [0, 0],
        };
        Status {
            guard: board.guard.clone(),
            os_committed: board.os_committed,
            running: board.running,
            record: [0x00, 0x41, 0x42, 0x42, 1, bytes[0], bytes[1], 0],
            reserves: [None; 3],
            a: board.held[0].clone(),
            b: board.held[1].clone(),
        }
    }

    fn stable(&self) -> (Slot, Option<[u8; 32]>) {
        let board = self.board.borrow();
        let Guard::Stable { slot, .. } = board.guard else {
            panic!("{}", board.guard);
        };
        (slot, board.running)
    }

    fn restart(&self) {
        self.board.borrow_mut().boot += 1;
    }

    fn expire(&self) {
        let mut board = self.board.borrow_mut();
        let Guard::Trial(slot) = board.guard else {
            panic!("{}", board.guard);
        };
        board.back_to(slot.other());
    }
}

impl Board {
    fn back_to(&mut self, slot: Slot) {
        self.boot += 1;
        self.guard = Guard::Stable { slot, erased: true };
        if let Held::Loader { id, .. } = &self.held[slot as usize] {
            self.running = Some(*id);
        }
    }
}

impl Unit for Fake {
    fn statement(&self, nonce: &Nonce) -> Result<Vec<u8>, LinkError> {
        if self.silent.get() {
            return Err(LinkError::Silent);
        }
        if let Some(why) = self.refuse.get() {
            return Err(LinkError::Refused(why.to_owned()));
        }
        let boot = [self.board.borrow().boot; 16];
        Ok(self
            .witness
            .borrow_mut()
            .statement(boot, *nonce, self.status(), Instant::now())
            .unwrap())
    }

    fn stage(&self, bundle: &Bundle, image: &[u8]) -> Result<(), StageFailure> {
        self.stages.set(self.stages.get() + 1);
        assert!(matches!(self.stable(), (Slot::A, Some(_))));
        let mut board = self.board.borrow_mut();
        if self.lose_the_image.get() {
            board.held[1] = Held::Broken([1; 32]);
            return Err(StageFailure {
                sent: true,
                reason: None,
            });
        }
        assert!(bundle.manifest.check(image).is_ok());
        board.held[1] = Held::of(Slot::B, image);
        Ok(())
    }

    fn try_loader(&self, from: &BootId, slot: Slot, signed: &[u8]) -> Result<(), LinkError> {
        self.tries.set(self.tries.get() + 1);
        assert_eq!(*from, [self.board.borrow().boot; 16]);
        assert_eq!(self.stable().0, slot.other());
        let manifest = Manifest::open(&approver().verifying_key(), signed).unwrap();
        if self.refuse_the_try.replace(false) {
            return Err(LinkError::Refused("busy".to_owned()));
        }
        if self.lose_the_try.replace(false) {
            return Err(LinkError::Silent);
        }
        let mut board = self.board.borrow_mut();
        let id = manifest.loader(slot).id;
        if slot == Slot::A {
            board.held[0] = Held::Loader {
                sha256: manifest.a.sha256,
                id,
                sequence: manifest.sequence,
                label: manifest.version.clone(),
            };
        }
        if board.dead.contains(&id) {
            board.back_to(slot.other());
        } else {
            board.boot += 1;
            board.running = Some(id);
            board.guard = Guard::Trial(slot);
        }
        Err(LinkError::Uncertain("the connection ended".to_owned()))
    }

    fn reach(&self, boot_id: &BootId) -> bool {
        self.reachable.get() && *boot_id == [self.board.borrow().boot; 16]
    }

    fn confirm(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError> {
        let status = self.status();
        self.witness
            .borrow_mut()
            .accept(confirmation, &status, Instant::now())
            .map_err(|e| LinkError::Refused(e.to_string()))?;
        let mut board = self.board.borrow_mut();
        let Guard::Trial(slot) = board.guard else {
            panic!("{}", board.guard);
        };
        board.guard = Guard::Stable { slot, erased: true };
        Ok(())
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Bench {
    service: Service,
    dir: Dir,
    run: Option<Run>,
}

fn request() -> String {
    format!("{:032x}", NEXT.fetch_add(1, Ordering::SeqCst))
}

fn opened(dir: &std::path::Path) -> Service {
    let key = hex(&device_key().verifying_key().to_bytes());
    let text = format!(
        "{HEADER}\nbuild 1.0 100 {} 8192 {}\nbuild 1.1 100 {} 8192 {}\ndevice one {key} simulation:/loaders/one 1.1 1.0,1.1\n",
        hex(&[1; 32]),
        hex(&[2; 32]),
        hex(&[3; 32]),
        hex(&[4; 32]),
    );
    let bundles = Bundles::load(dir, &approver().verifying_key()).unwrap();
    Service::open(
        dir,
        Registry::parse(&text).unwrap(),
        controller(),
        Settings::default(),
    )
    .unwrap()
    .with_loaders(bundles)
}

impl Bench {
    fn new(builds: &[usize]) -> Bench {
        let dir = env::temp_dir().join(format!("ota-loaders-{}-{}", std::process::id(), request()));
        fs::create_dir_all(dir.join(DIRECTORY)).unwrap();
        Ledger::create(&dir.join("ledger")).unwrap();
        Journal::create(&dir.join("journal")).unwrap();
        for n in builds {
            let b = build(*n);
            fs::write(
                dir.join(DIRECTORY).join(format!("{n}.bundle")),
                [&b.signed[..], &b.image].concat(),
            )
            .unwrap();
        }
        let service = opened(&dir);
        Bench {
            dir: Dir(dir),
            service,
            run: None,
        }
    }

    fn reopened(self) -> Bench {
        let Bench { dir, service, .. } = self;
        drop(service);
        Bench {
            service: opened(&dir.0),
            dir,
            run: None,
        }
    }

    fn job(&self) -> Option<Job> {
        self.service.lock().loaders.entries().job("one").cloned()
    }

    fn last(&self) -> Option<String> {
        let inner = self.service.lock();
        inner.loaders.entries().last("one").unwrap().error.clone()
    }

    fn note(&self) -> Option<String> {
        self.service.lock().live["one"].loader.note.clone()
    }

    fn step(&mut self, unit: &Fake) {
        self.step_with(unit, None);
    }

    fn step_with(&mut self, unit: &Fake, os: Option<&str>) {
        let job = self.job().unwrap();
        let device = self.service.registry.device("one").unwrap();
        let run = Run::follow(&mut self.run, &job);
        let done = self
            .service
            .step_loader(device, unit, &job, run, || Ok(os.map(str::to_owned)));
        assert!(done.is_ok());
    }

    fn finish(&mut self, unit: &Fake) -> Option<String> {
        for _ in 0..20 {
            if self.job().is_none() {
                return self.last();
            }
            self.step(unit);
        }
        panic!("the job never ends: {:?}", self.note());
    }

    fn install(&self, version: &str) -> Result<(), Denied> {
        self.service.install_loader(&request(), "one", version)
    }

    fn shown(&self, unit: &Fake) -> LoaderStatus {
        let device = self.service.registry.device("one").unwrap();
        assert!(self.service.ask_loader(device, unit).is_ok());
        let inner = self.service.lock();
        self.service.loader_status(&inner, device).unwrap()
    }

    fn late(&mut self) {
        let limit = self.service.settings.loader_limit;
        self.run.as_mut().unwrap().since = Instant::now().checked_sub(limit).unwrap();
    }
}

#[test]
fn a_new_loader_is_written_tried_and_committed_from_slot_a() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    assert_eq!(bench.install("2026.10-2"), Ok(()));
    assert_eq!(bench.install("2026.10-2"), Err(Denied::Busy));
    assert_eq!(
        bench.service.install(&request(), "one", "1.1"),
        Err(Denied::Busy)
    );
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.stable(), (Slot::B, Some(build(2).manifest.b.id)));
    assert_eq!((unit.stages.get(), unit.tries.get()), (1, 1));
    assert_eq!(bench.install("2026.10-2"), Err(Denied::AlreadyRunning));
}

#[test]
fn a_panicking_loader_worker_stops_the_service_and_keeps_its_job() {
    let bench = Bench::new(&[1, 2]);
    assert_eq!(bench.install("2026.10-2"), Ok(()));
    let job = bench.job().unwrap();
    let service = &bench.service;
    thread::scope(|s| {
        let worker = s.spawn(|| {
            let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
            let device = service.registry.device("one").unwrap();
            let run = &mut None;
            let run = Run::follow(run, &job);
            service.watched("one", || {
                let _step = service.step_loader(device, &unit, &job, run, || {
                    panic!("the loader worker failed")
                });
            });
        });
        assert!(worker.join().is_err());
    });
    assert_eq!(
        service.wait_for_stop().as_deref(),
        Some("the worker of one panicked")
    );
    assert_eq!(bench.job(), Some(job));
    assert_eq!(bench.install("2026.10-2"), Err(Denied::Stopped));
    assert_eq!(
        bench.reopened().job().map(|j| j.version).as_deref(),
        Some("2026.10-2")
    );
}

#[test]
fn a_system_and_a_loader_update_at_the_same_moment_give_one_job() {
    const ROUNDS: usize = 200;
    let mut systems = 0;
    let mut loaders = 0;
    for _ in 0..ROUNDS {
        let bench = Bench::new(&[1, 2]);
        let service = &bench.service;
        let barrier = Barrier::new(2);
        let (system, loader) = thread::scope(|s| {
            let system = s.spawn(|| {
                let request = request();
                barrier.wait();
                service.install(&request, "one", "1.0")
            });
            let loader = s.spawn(|| {
                let request = request();
                barrier.wait();
                service.install_loader(&request, "one", "2026.10-2")
            });
            (system.join().unwrap(), loader.join().unwrap())
        });
        let jobs = |bench: &Bench| {
            let inner = bench.service.lock();
            (
                inner.journal.entries().job("one").is_some(),
                inner.loaders.entries().job("one").is_some(),
            )
        };
        let want = match (system, loader) {
            (Ok(()), Err(Denied::Busy)) => (true, false),
            (Err(Denied::Busy), Ok(())) => (false, true),
            both => panic!("{both:?}"),
        };
        assert_eq!(jobs(&bench), want);
        assert_eq!(service.install(&request(), "one", "1.0"), Err(Denied::Busy));
        assert_eq!(bench.install("2026.10-2"), Err(Denied::Busy));
        let bench = bench.reopened();
        assert_eq!(jobs(&bench), want);
        systems += usize::from(want.0);
        loaders += usize::from(want.1);
    }
    println!("the system update won {systems} times, the loader update {loaders} times");
}

#[test]
fn from_slot_b_the_running_build_is_proven_in_a_before_the_new_one_is_written() {
    let mut bench = Bench::new(&[1, 2, 3]);
    let unit = Fake::running(Slot::B, held(1, Slot::A), held(2, Slot::B));
    bench.install("2026.10-3").unwrap();
    bench.step(&unit);
    let sent = bench.job().unwrap().sent.unwrap();
    assert_eq!((sent.slot, sent.id), (Slot::A, build(2).manifest.a.id));
    assert_eq!(unit.stages.get(), 0);
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.stable(), (Slot::B, Some(build(3).manifest.b.id)));
    assert_eq!(unit.board.borrow().held[0], held(2, Slot::A));
    assert_eq!((unit.stages.get(), unit.tries.get()), (1, 2));
}

#[test]
fn an_existing_release_that_names_u_boot_is_offered_confirmed_and_copied() {
    let mut bench = Bench::new(&[1, 4, 5]);
    let old = build(usize::from(NAMES_U_BOOT));
    assert!(bootctl::uboot_fit::require_linux(&old.image).is_err());
    let bundles = &bench.service.loaders;
    assert_eq!(bundles.names(), ["2026.10-1", "2026.10-4", "2026.10-5"]);
    assert!(bundles.skipped().is_empty());
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    bench.install("2026.10-4").unwrap();
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.stable(), (Slot::B, Some(old.manifest.b.id)));
    bench.install("2026.10-5").unwrap();
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.board.borrow().held[0], held(4, Slot::A));
    assert_eq!(unit.stable(), (Slot::B, Some(build(5).manifest.b.id)));
}

#[test]
fn a_running_loader_without_its_bundle_is_never_copied() {
    let mut bench = Bench::new(&[3]);
    let unit = Fake::running(Slot::B, held(1, Slot::A), held(2, Slot::B));
    assert_eq!(bench.shown(&unit).note.as_deref(), Some(UNKNOWN));
    bench.install("2026.10-3").unwrap();
    assert_eq!(
        bench.finish(&unit).as_deref(),
        Some("running_loader_unknown")
    );
    assert_eq!((unit.stages.get(), unit.tries.get()), (0, 0));
}

#[test]
fn only_a_build_that_must_be_copied_needs_its_bundle() {
    let bench = Bench::new(&[2, 3]);
    let known = Fake::running(Slot::B, held(1, Slot::A), held(2, Slot::B));
    assert_eq!(bench.shown(&known).note, None);
    let on_a = Fake::running(Slot::A, held(1, Slot::A), held(2, Slot::B));
    assert_eq!(bench.shown(&on_a).note, None);
}

#[test]
fn a_build_that_is_no_longer_offered_can_still_be_copied() {
    let mut bench = Bench::new(&[2, 3]);
    let other = image(Slot::B, 2, "2026.10", 9, b"key");
    let manifest = Manifest::describe(&other, vec![sample::bl2()]).unwrap();
    let signed = sample::sign(&approver(), &manifest);
    let path = bench.dir.0.join(DIRECTORY).join("0.bundle");
    fs::write(path, [signed, other].concat()).unwrap();
    bench = bench.reopened();
    let bundles = &bench.service.loaders;
    assert_eq!(bundles.names(), ["2026.10-2", "2026.10-3"]);
    assert_eq!(bundles.skipped().len(), 1);
    assert_eq!(bundles.named("2026.10-2").unwrap().manifest, manifest);
    let unit = Fake::running(Slot::B, held(1, Slot::A), held(2, Slot::B));
    bench.install("2026.10-3").unwrap();
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.board.borrow().held[0], held(2, Slot::A));
}

#[test]
fn a_loader_that_falls_back_is_blocked_until_a_retry_is_allowed() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.board.borrow_mut().dead = vec![build(2).manifest.b.id];
    bench.install("2026.10-2").unwrap();
    assert_eq!(bench.finish(&unit).as_deref(), Some("trial_failed"));
    assert_eq!(bench.install("2026.10-2"), Err(Denied::BuildFailed));
    let retry = |version: &str| bench.service.allow_loader_retry(&request(), "one", version);
    assert_eq!(retry("2026.10-1"), Err(Denied::NotFailed));
    assert_eq!(retry("2026.10-9"), Err(Denied::UnknownBuild));
    assert_eq!(retry("2026.10-2"), Ok(()));
    unit.board.borrow_mut().dead.clear();
    bench.install("2026.10-2").unwrap();
    assert_eq!(bench.finish(&unit), None);
}

#[test]
fn a_failed_copy_into_a_ends_the_job_before_the_new_loader_is_written() {
    let mut bench = Bench::new(&[1, 2, 3]);
    let unit = Fake::running(Slot::B, held(1, Slot::A), held(2, Slot::B));
    unit.board.borrow_mut().dead = vec![build(2).manifest.a.id];
    bench.install("2026.10-3").unwrap();
    assert_eq!(bench.finish(&unit).as_deref(), Some("sync_failed"));
    assert_eq!(unit.stages.get(), 0);
    assert_eq!(unit.stable(), (Slot::B, Some(build(2).manifest.b.id)));
    unit.board.borrow_mut().dead.clear();
    bench.install("2026.10-3").unwrap();
    assert_eq!(bench.finish(&unit), None);
}

#[test]
fn an_unreachable_trial_is_never_confirmed() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.reachable.set(false);
    bench.install("2026.10-2").unwrap();
    for _ in 0..8 {
        bench.step(&unit);
    }
    assert_eq!(bench.note().as_deref(), Some("commit_unreachable"));
    assert!(matches!(unit.board.borrow().guard, Guard::Trial(Slot::B)));
    unit.expire();
    assert_eq!(bench.finish(&unit).as_deref(), Some("trial_failed"));
}

#[test]
fn a_trial_the_job_did_not_ask_for_is_never_confirmed() {
    let mut bench = Bench::new(&[1, 2, 3]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(3, Slot::B));
    {
        let mut board = unit.board.borrow_mut();
        board.guard = Guard::Trial(Slot::B);
        board.running = Some(build(3).manifest.b.id);
    }
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    assert_eq!(
        bench.note().as_deref(),
        Some("uboot_trial_of_another_loader")
    );
    bench.late();
    bench.step(&unit);
    assert_eq!(
        bench.last().as_deref(),
        Some("uboot_trial_of_another_loader")
    );
    assert!(matches!(unit.board.borrow().guard, Guard::Trial(Slot::B)));
}

#[test]
fn a_trial_without_the_expected_record_image_or_os_is_not_confirmed() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    unit.board.borrow_mut().os_committed = false;
    bench.step(&unit);
    assert_eq!(
        bench.note().as_deref(),
        Some("uboot_trial_without_committed_os")
    );
    {
        let mut board = unit.board.borrow_mut();
        board.os_committed = true;
        board.held[1] = Held::Broken([9; 32]);
    }
    bench.step(&unit);
    assert_eq!(bench.note().as_deref(), Some("uboot_trial_not_proven"));
    assert!(matches!(unit.board.borrow().guard, Guard::Trial(Slot::B)));
}

#[test]
fn a_lost_request_is_sent_again_in_the_same_boot_and_survives_a_restart() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.lose_the_try.set(true);
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    assert_eq!(unit.tries.get(), 1);
    assert!(bench.job().unwrap().sent.is_some());
    let mut bench = bench.reopened();
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.tries.get(), 2);
    assert_eq!(unit.stable().0, Slot::B);
}

#[test]
fn a_refused_request_followed_by_a_restart_is_no_failed_trial() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.refuse_the_try.set(true);
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    assert_eq!(unit.tries.get(), 1);
    assert!(bench.job().unwrap().sent.is_none());
    unit.restart();
    assert_eq!(bench.finish(&unit), None);
    assert_eq!(unit.stable(), (Slot::B, Some(build(2).manifest.b.id)));
}

#[test]
fn a_refusal_after_a_lost_answer_keeps_the_request() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.lose_the_try.set(true);
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    unit.refuse_the_try.set(true);
    bench.step(&unit);
    assert_eq!(unit.tries.get(), 2);
    assert!(bench.job().unwrap().sent.is_some());
}

#[test]
fn unusable_bundles_do_not_hide_the_others() {
    let bench = Bench::new(&[1, 2]);
    let dir = bench.dir.0.join(DIRECTORY);
    fs::copy(dir.join("1.bundle"), dir.join("9.bundle")).unwrap();
    fs::write(dir.join("0.bundle"), "nothing").unwrap();
    fs::create_dir(dir.join("d.bundle")).unwrap();
    let found = Bundles::load(&bench.dir.0, &approver().verifying_key()).unwrap();
    assert_eq!(found.names(), ["2026.10-1", "2026.10-2"]);
    assert_eq!(found.skipped().len(), 3);
    let other = Bundles::load(&bench.dir.0, &controller().verifying_key()).unwrap();
    assert!(other.is_empty());
    assert_eq!(other.skipped().len(), 5);
}

#[test]
fn a_restart_before_the_trial_ends_the_job_as_failed() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.lose_the_try.set(true);
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    unit.restart();
    assert_eq!(bench.finish(&unit).as_deref(), Some("trial_failed"));
}

#[test]
fn a_transfer_is_repeated_only_a_few_times() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.lose_the_image.set(true);
    bench.install("2026.10-2").unwrap();
    assert_eq!(bench.finish(&unit).as_deref(), Some("stage_failed"));
    assert_eq!((unit.stages.get(), unit.tries.get()), (STAGES, 0));
    assert_eq!(bench.install("2026.10-2"), Ok(()));
}

#[test]
fn nothing_is_written_before_the_system_is_settled() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    bench.install("2026.10-2").unwrap();
    bench.step_with(&unit, Some("device_restarting"));
    assert_eq!(unit.stages.get(), 0);
    assert_eq!(bench.note().as_deref(), Some("device_restarting"));
    unit.board.borrow_mut().os_committed = false;
    bench.step(&unit);
    assert_eq!(unit.stages.get(), 0);
    assert_eq!(bench.note().as_deref(), Some("uboot_needs_committed_os"));
}

#[test]
fn a_silent_or_unsupported_device_ends_the_job() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    unit.silent.set(true);
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    assert!(bench.job().is_some());
    bench.late();
    bench.step(&unit);
    assert_eq!(bench.last().as_deref(), Some("device_silent"));
    unit.silent.set(false);
    unit.refuse.set(Some("uboot-updates-unsupported"));
    bench.install("2026.10-2").unwrap();
    assert_eq!(
        bench.finish(&unit).as_deref(),
        Some("device_refused:uboot-updates-unsupported")
    );
}

#[test]
fn a_silent_trial_ends_as_unknown_and_blocks_the_build() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    bench.install("2026.10-2").unwrap();
    bench.step(&unit);
    bench.step(&unit);
    unit.silent.set(true);
    bench.step(&unit);
    bench.late();
    bench.step(&unit);
    assert_eq!(bench.last().as_deref(), Some("trial_unknown"));
    assert_eq!(bench.install("2026.10-2"), Err(Denied::BuildFailed));
}

#[test]
fn a_withdrawn_or_damaged_bundle_is_not_used() {
    let mut bench = Bench::new(&[1, 2]);
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    bench.install("2026.10-2").unwrap();
    let path = bench.dir.0.join(DIRECTORY).join("2.bundle");
    let mut raw = fs::read(&path).unwrap();
    let last = raw.len() / 2;
    raw[last] ^= 1;
    fs::write(&path, &raw).unwrap();
    let left = Bundles::load(&bench.dir.0, &approver().verifying_key()).unwrap();
    assert_eq!(left.names(), ["2026.10-1"]);
    assert_eq!(left.skipped().len(), 1);
    assert!(left.skipped()[0].starts_with("uboot/2.bundle is not used: "));
    bench.step(&unit);
    assert_eq!(bench.last().as_deref(), Some("build_not_available"));
    bench.install("2026.10-2").unwrap();
    fs::remove_file(&path).unwrap();
    let mut bench = bench.reopened();
    bench.step(&unit);
    assert_eq!(bench.last().as_deref(), Some("unknown_build"));
    assert_eq!(unit.stages.get(), 0);
}

#[test]
fn a_request_is_answered_once_and_never_changes_its_meaning() {
    let bench = Bench::new(&[1, 2]);
    let same = request();
    let service = &bench.service;
    assert_eq!(service.install_loader(&same, "one", "2026.10-2"), Ok(()));
    assert_eq!(service.install_loader(&same, "one", "2026.10-2"), Ok(()));
    assert_eq!(
        service.install_loader(&same, "one", "2026.10-1"),
        Err(Denied::RequestReused)
    );
    assert_eq!(
        service.install(&same, "one", "1.1"),
        Err(Denied::RequestReused)
    );
    assert_eq!(service.progress(&same), Some(super::super::Progress::Open));
}

#[test]
fn the_idle_controller_asks_once_per_boot_and_backs_off() {
    let bench = Bench::new(&[1]);
    let device = bench.service.registry.device("one").unwrap();
    let unit = Fake::running(Slot::A, held(1, Slot::A), held(1, Slot::B));
    let due = |boot: u8, later: Duration| {
        let inner = bench.service.lock();
        let heard = &inner.live["one"].loader;
        bench
            .service
            .loader_due(heard, &[boot; 16], Instant::now() + later)
    };
    let settings = bench.service.settings;
    assert!(due(1, Duration::ZERO));
    assert!(bench.service.ask_loader(device, &unit).is_ok());
    assert!(!due(1, settings.loader_retry));
    assert!(due(1, settings.loader_refresh));
    assert!(due(2, Duration::ZERO));
    unit.silent.set(true);
    assert!(bench.service.ask_loader(device, &unit).is_ok());
    assert!(!due(1, Duration::ZERO));
    assert!(!due(2, Duration::ZERO));
    assert!(due(2, settings.loader_retry));
}
