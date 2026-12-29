mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::chosen::{BootReason, ChosenError};
use bootctl::confirm::{
    CONFIRMATION_TTL, ConfirmError, Confirmer, RemoteConfirmation, SIGNED_STATEMENT_BYTES,
    STATEMENT_BYTES, SigningKey,
};
use bootctl::control::{ControlError, Controller, Item, Ledger, Order, Outcome, Recovery, Reply};
use bootctl::file::{FileStore, leb_path};
use bootctl::identity::{BuildIdentity, IdentityError, RunningSystem, SystemId};
use bootctl::mem::{Fault, MemStore};
use bootctl::record::LEB_SIZE;
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::{IoError, RecordStore};
use bootctl::txn::{self, CommitReport, OperatorApproval, Proof, Refusal, TxnError};
use bootctl::uboot::Key;
use common::{
    Content, Device, HealthyLink, SimStore, boot_id, build, chosen, confirm_by_hand,
    controller_key, device_key, health, identity, info, record, running_as, stage1, uuid,
};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("trial-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Disk {
    dir: PathBuf,
    store: Option<FileStore>,
}

impl Disk {
    fn create(dir: PathBuf, rec: &[u8]) -> Disk {
        let mut store = FileStore::create(&dir).unwrap();
        store.change(0, rec).unwrap();
        store.change(1, rec).unwrap();
        Disk {
            dir,
            store: Some(store),
        }
    }
}

impl RecordStore for Disk {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        self.store.as_mut().unwrap().read(lnum)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        self.store.as_mut().unwrap().change(lnum, data)
    }
}

impl SimStore for Disk {
    fn raw(&self, lnum: usize) -> Vec<u8> {
        fs::read(leb_path(&self.dir, lnum)).unwrap()[..LEB_SIZE].to_vec()
    }

    fn powered(&self) -> bool {
        self.store.as_ref().unwrap().powered()
    }

    fn ops(&self) -> u64 {
        self.store.as_ref().unwrap().ops()
    }

    fn cut_power(&mut self) {
        self.store.as_mut().unwrap().cut_power();
    }

    fn restart(&mut self) {
        self.store = None;
        self.store = Some(FileStore::open(&self.dir).unwrap());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Link {
    Up,
    Down,
    StatementLost,
    StatementCut,
    ConfirmationLost,
    ConfirmationCut,
}

#[derive(Debug)]
enum Exchange {
    Confirmed(RemoteConfirmation),
    Answered(Reply),
    Refused(ControlError),
    Dropped(ConfirmError),
    NoNetwork,
}

fn carry(message: &[u8], deliver: usize) -> Vec<u8> {
    let (mut from, mut to) = UnixStream::pair().unwrap();
    from.write_all(&message[..deliver]).unwrap();
    from.shutdown(Shutdown::Write).unwrap();
    let mut got = Vec::new();
    to.read_to_end(&mut got).unwrap();
    got
}

struct Unit {
    dir: PathBuf,
    dev: Device<Disk>,
    images: [BuildIdentity; 2],
    key: SigningKey,
    confirmer: Confirmer,
}

fn confirmer(key: &SigningKey) -> Confirmer {
    Confirmer::new(key.clone(), controller_key().verifying_key())
}

impl Unit {
    fn new(dir: &Path, n: u8, active: Slot) -> Unit {
        let dir = dir.join(format!("unit-{n}"));
        fs::create_dir_all(&dir).unwrap();
        let images = [identity(build(1)), identity(build(2))];
        let rec = record(4, active, [build(1), build(2)]).encode().unwrap();
        let slots = [1, 2].map(|b| Content::Image {
            build: build(b),
            healthy: true,
        });
        let mut dev = Device::with_store(Disk::create(dir.join("cache"), &rec), slots);
        dev.boot(Key::None);
        let key = device_key(n);
        Unit {
            dir,
            dev,
            images,
            confirmer: confirmer(&key),
            key,
        }
    }

    fn id(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    fn running(&self) -> RunningSystem {
        let boot = self.dev.boot.unwrap();
        let image = self.images[usize::from(boot.slot.index())];
        let id = boot_id(self.dev.boots);
        let props = self.dir.join("chosen");
        let _ = fs::remove_dir_all(&props);
        fs::create_dir(&props).unwrap();
        for (name, value) in chosen(&boot, &image.fit_sha256) {
            fs::write(props.join(name), value).unwrap();
        }
        fs::write(self.dir.join("boot_id"), format!("{}\n", uuid(&id))).unwrap();
        fs::write(
            self.dir.join("running-system"),
            stage1(boot.slot, &id, &image.system),
        )
        .unwrap();
        RunningSystem::read_from(
            &props,
            &self.dir.join("boot_id"),
            &self.dir.join("running-system"),
        )
        .unwrap()
    }

    fn started(&mut self) {
        self.confirmer = confirmer(&self.key);
        self.dev.boot(Key::None);
    }

    fn install(&mut self, new: &BuildIdentity) -> Order {
        let boot = self.dev.boot.unwrap();
        let target = boot.slot.other();
        let lease = txn::begin_update(&mut self.dev.store, &boot, target).unwrap();
        let t = usize::from(target.index());
        self.images[t] = *new;
        self.dev.slots[t] = Content::Image {
            build: new.system.build_id(),
            healthy: true,
        };
        let evidence = txn::ImageEvidence {
            manifest: *new,
            readback: *new,
            fit_system: new.system,
        };
        let rec = txn::mark_installed(&mut self.dev.store, &boot, lease, &evidence).unwrap();
        Order {
            device: self.id(),
            from_boot: *self.running().boot_id(),
            slot: target,
            seq: rec.seq,
            build: *new,
        }
    }

    fn try_it(&mut self, order: &Order) {
        let boot = self.dev.boot.unwrap();
        let request =
            txn::authorize_trial(&mut self.dev.store, &boot, order.slot, &order.build).unwrap();
        assert_eq!(
            (request.slot(), request.seq(), *request.build()),
            (order.slot, order.seq, order.build)
        );
        self.dev.reboot_try(&request);
        self.started();
        assert!(self.dev.boot.unwrap().trial);
    }

    fn statement(&mut self, nonce: [u8; 32], now: Instant) -> [u8; SIGNED_STATEMENT_BYTES] {
        let running = self.running();
        let snap = Snapshot::load(&mut self.dev.store);
        self.confirmer
            .statement(&running, &snap, nonce, now)
            .unwrap()
    }

    fn exchange(&mut self, controller: &mut Controller, link: Link, now: Instant) -> Exchange {
        if link == Link::Down {
            return Exchange::NoNetwork;
        }
        let device = self.id();
        let nonce = carry(&controller.query(&device, now).unwrap(), 32);
        let statement = self.statement(nonce.try_into().unwrap(), now);
        let deliver = match link {
            Link::StatementLost => return Exchange::NoNetwork,
            Link::StatementCut => STATEMENT_BYTES,
            _ => statement.len(),
        };
        let reply = match controller.receive(&device, &carry(&statement, deliver), now) {
            Ok(Reply::Confirm(c)) => c,
            Ok(other) => return Exchange::Answered(other),
            Err(e) => return Exchange::Refused(e),
        };
        let deliver = match link {
            Link::ConfirmationLost => return Exchange::NoNetwork,
            Link::ConfirmationCut => 40,
            _ => reply.len(),
        };
        match self.confirmer.accept(&carry(&reply, deliver), now) {
            Ok(c) => Exchange::Confirmed(c),
            Err(e) => Exchange::Dropped(e),
        }
    }

    fn confirmed(&mut self, controller: &mut Controller, now: Instant) -> RemoteConfirmation {
        match self.exchange(controller, Link::Up, now) {
            Exchange::Confirmed(c) => c,
            other => panic!("not confirmed: {other:?}"),
        }
    }

    fn commit(
        &mut self,
        remote: RemoteConfirmation,
        now: Instant,
    ) -> Result<CommitReport, TxnError> {
        let running = self.running();
        let proof = Proof {
            health: health(&running, now),
            remote,
        };
        let mut link = HealthyLink::new(&running, now);
        txn::commit_trial(&mut self.dev.store, &running, &proof, &mut link, 0)
    }

    fn files(&self) -> [Vec<u8>; 2] {
        [0, 1].map(|l| self.dev.store.raw(l))
    }
}

fn controller(dir: &Path) -> Controller {
    let path = dir.join("ledger");
    let ledger = match Ledger::create(&path) {
        Err(ControlError::Busy) => open_released(&path),
        created => created,
    };
    Controller::new(controller_key(), ledger.unwrap())
}

fn open_released(path: &Path) -> Result<Ledger, ControlError> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match Ledger::open(path) {
            Err(ControlError::Busy) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5))
            }
            result => return result,
        }
    }
}

fn reopened(dir: &Path, old: Controller) -> Controller {
    drop(old);
    Controller::new(
        controller_key(),
        open_released(&dir.join("ledger")).unwrap(),
    )
}

fn trial(name: &str, active: Slot) -> (PathBuf, Unit, Controller, Order) {
    let dir = scratch(name);
    let mut unit = Unit::new(&dir, 1, active);
    let mut control = controller(&dir);
    let order = unit.install(&identity(build(9)));
    control.begin(&order).unwrap();
    unit.try_it(&order);
    (dir, unit, control, order)
}

fn last(control: &Controller) -> Outcome {
    control.ledger().attempts().last().unwrap().outcome
}

fn refused(r: Result<CommitReport, TxnError>) -> Refusal {
    match r {
        Err(TxnError::Refused(x)) => x,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_confirmed_trial_is_committed_in_both_directions() {
    for active in Slot::ALL {
        let (_, mut unit, mut control, order) = trial(&format!("good-{active}"), active);
        let now = Instant::now();
        let remote = unit.confirmed(&mut control, now);
        assert_eq!(*remote.seen(), unit.running());
        assert_eq!(last(&control), Outcome::Started);
        let report = unit.commit(remote, now).unwrap();
        assert_eq!(report.record.active, order.slot);
        assert!(matches!(
            unit.exchange(&mut control, Link::Up, now),
            Exchange::Answered(Reply::Committed)
        ));
        assert_eq!(last(&control), Outcome::Committed);
        unit.dev.reboot_orderly();
        unit.started();
        let boot = unit.dev.boot.unwrap();
        assert_eq!((boot.slot, boot.reason), (order.slot, BootReason::Normal));
        assert!(matches!(
            unit.exchange(&mut control, Link::Up, now),
            Exchange::Answered(Reply::Committed)
        ));
    }
}

#[test]
fn an_observation_is_verified_like_a_trial_and_changes_nothing() {
    let (_, mut unit, mut control, order) = trial("observe", Slot::A);
    let device = unit.id();
    let now = Instant::now();
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    let mut forged = statement;
    forged[100] ^= 1;
    assert!(matches!(
        control.observe(&device, &forged, now),
        Err(ControlError::BadStatement)
    ));
    let seen = control.observe(&device, &statement, now).unwrap();
    assert_eq!((seen.running, seen.committed), (unit.running(), false));
    assert!(matches!(
        control.observe(&device, &statement, now),
        Err(ControlError::NoQuery)
    ));
    assert!(matches!(
        control.receive(&device, &statement, now),
        Err(ControlError::NoQuery)
    ));
    assert_eq!(last(&control), Outcome::Started);
    assert!(matches!(
        control.admissible(&device, &identity(build(8))),
        Err(ControlError::AttemptOpen)
    ));
    assert!(control.admissible(&[9; 32], &order.build).is_ok());
    control.abandon(&device).unwrap();
    assert!(control.build_failed(&order.build));
    assert!(matches!(
        control.admissible(&[9; 32], &order.build),
        Err(ControlError::BuildFailed)
    ));
}

#[test]
fn a_trial_without_a_confirmation_commits_nothing_and_falls_back() {
    for link in [
        Link::Down,
        Link::StatementLost,
        Link::StatementCut,
        Link::ConfirmationLost,
        Link::ConfirmationCut,
    ] {
        let (_, mut unit, mut control, order) = trial("network", Slot::A);
        let before = unit.files();
        let now = Instant::now();
        for _ in 0..3 {
            match (link, unit.exchange(&mut control, link, now)) {
                (Link::StatementCut, Exchange::Refused(ControlError::BadStatement)) => {}
                (Link::ConfirmationCut, Exchange::Dropped(ConfirmError::BadSignature)) => {}
                (
                    Link::Down | Link::StatementLost | Link::ConfirmationLost,
                    Exchange::NoNetwork,
                ) => {}
                (_, other) => panic!("{other:?}"),
            }
        }
        assert_eq!(unit.files(), before);
        assert_eq!(last(&control), Outcome::Started);

        unit.dev.crash();
        unit.started();
        assert_eq!(unit.dev.running(), Slot::A);
        assert_eq!(unit.files(), before);
        assert!(matches!(
            unit.exchange(&mut control, Link::Up, now),
            Exchange::Answered(Reply::Failed)
        ));
        assert!(matches!(
            control.begin(&order),
            Err(ControlError::BuildFailed)
        ));
    }
}

#[test]
fn a_network_that_comes_back_within_the_trial_is_enough() {
    let (_, mut unit, mut control, _) = trial("network-back", Slot::B);
    let now = Instant::now();
    for link in [Link::StatementLost, Link::ConfirmationLost, Link::Down] {
        assert!(matches!(
            unit.exchange(&mut control, link, now),
            Exchange::NoNetwork
        ));
    }
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
}

#[test]
fn the_controller_returns_the_authenticated_trial_boot_for_reachability() {
    for active in [Slot::A, Slot::B] {
        let (_, mut unit, mut control, order) = trial(&format!("reach-{active}"), active);
        let now = Instant::now();
        let nonce = control.query(&order.device, now).unwrap();
        let mut bad = unit.statement(nonce, now);
        bad[SIGNED_STATEMENT_BYTES - 1] ^= 1;
        assert!(control.receive_with_boot(&order.device, &bad, now).is_err());

        let nonce = control.query(&order.device, now).unwrap();
        let signed = unit.statement(nonce, now);
        let (Reply::Confirm(signature), boot) = control
            .receive_with_boot(&order.device, &signed, now)
            .unwrap()
        else {
            panic!("expected confirmation for the running trial");
        };
        assert_ne!(boot, order.from_boot);
        assert_eq!(&boot, unit.running().boot_id());
        let proof = unit.confirmer.accept(&signature, now).unwrap();
        assert_eq!(&boot, proof.seen().boot_id());
        assert!(
            control
                .receive_with_boot(&order.device, &signed, now)
                .is_err()
        );
    }
}

#[test]
fn a_confirmation_expires_before_and_after_it_is_accepted() {
    let (_, mut unit, mut control, _) = trial("expired", Slot::A);
    let before = unit.files();
    let now = Instant::now();
    let last_moment = now + CONFIRMATION_TTL - Duration::from_millis(1);
    let device = unit.id();

    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    let Reply::Confirm(c) = control.receive(&device, &statement, now).unwrap() else {
        panic!();
    };
    assert_eq!(
        unit.confirmer.accept(&c, now + CONFIRMATION_TTL),
        Err(ConfirmError::Expired)
    );
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::NothingPending)
    );

    let remote = unit.confirmed(&mut control, now);
    assert_eq!(
        refused(unit.commit(remote, now + CONFIRMATION_TTL)),
        Refusal::ConfirmationExpired
    );
    assert_eq!(unit.files(), before);

    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    assert!(matches!(
        control.receive(&device, &statement, now + CONFIRMATION_TTL),
        Err(ControlError::QueryExpired)
    ));

    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, last_moment).unwrap();
}

fn late_confirmation(name: &str) -> (Unit, RemoteConfirmation, Instant) {
    let (_, mut unit, mut control, _) = trial(name, Slot::A);
    let queried = Instant::now();
    let issued = queried + Duration::from_secs(10);
    let accepted = issued + CONFIRMATION_TTL - Duration::from_millis(1);
    let device = unit.id();

    let nonce = control.query(&device, queried).unwrap();
    let statement = unit.statement(nonce, issued);
    let Reply::Confirm(c) = control.receive(&device, &statement, issued).unwrap() else {
        panic!();
    };
    let remote = unit.confirmer.accept(&c, accepted).unwrap();
    (unit, remote, issued)
}

#[test]
fn a_confirmation_expires_sixty_seconds_after_the_statement_was_issued() {
    let (mut unit, remote, issued) = late_confirmation("expires-from-issue");
    let before = unit.files();
    assert!(remote.expired(issued + CONFIRMATION_TTL));
    assert_eq!(
        refused(unit.commit(remote, issued + CONFIRMATION_TTL)),
        Refusal::ConfirmationExpired
    );
    assert_eq!(unit.files(), before);

    let (mut unit, remote, issued) = late_confirmation("valid-until-issue-ttl");
    let last_moment = issued + CONFIRMATION_TTL - Duration::from_millis(1);
    assert!(!remote.expired(last_moment));
    unit.commit(remote, last_moment).unwrap();
}

#[test]
fn nothing_can_be_replayed() {
    let (_, mut unit, mut control, _) = trial("replay", Slot::A);
    let before = unit.files();
    let now = Instant::now();
    let device = unit.id();
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    let Reply::Confirm(c) = control.receive(&device, &statement, now).unwrap() else {
        panic!();
    };
    assert!(matches!(
        control.receive(&device, &statement, now),
        Err(ControlError::NoQuery)
    ));
    control.query(&device, now).unwrap();
    assert!(matches!(
        control.receive(&device, &statement, now),
        Err(ControlError::AnotherNonce)
    ));

    unit.confirmer.accept(&c, now).unwrap();
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::NothingPending)
    );
    unit.statement(nonce, now);
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::BadSignature)
    );

    unit.confirmer = confirmer(&unit.key);
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::NothingPending)
    );
    unit.statement(nonce, now);
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::BadSignature)
    );
    assert_eq!(unit.files(), before);
}

#[test]
fn a_confirmation_does_not_survive_a_restart_of_the_device() {
    let (_, mut unit, mut control, order) = trial("restart", Slot::A);
    let before = unit.files();
    let now = Instant::now();
    let remote = unit.confirmed(&mut control, now);
    let device = unit.id();
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    let Reply::Confirm(late) = control.receive(&device, &statement, now).unwrap() else {
        panic!();
    };

    unit.dev.crash();
    unit.started();
    assert_eq!(unit.dev.running(), Slot::A);
    unit.try_it(&order);
    assert_eq!(
        unit.confirmer.accept(&late, now),
        Err(ConfirmError::NothingPending)
    );
    unit.statement(nonce, now);
    assert_eq!(
        unit.confirmer.accept(&late, now),
        Err(ConfirmError::BadSignature)
    );
    assert_eq!(
        refused(unit.commit(remote, now)),
        Refusal::ConfirmationFromAnotherBoot
    );
    assert_eq!(unit.files(), before);
}

#[test]
fn a_confirmation_signed_over_any_other_value_is_refused() {
    let (_, mut unit, mut control, _) = trial("every-byte", Slot::A);
    let now = Instant::now();
    let device = unit.id();
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    for at in 0..STATEMENT_BYTES {
        let mut other = statement;
        other[at] ^= 1;
        assert_eq!(
            unit.confirmer
                .accept(&confirm_by_hand(&controller_key(), &other), now),
            Err(ConfirmError::BadSignature),
            "byte {at}"
        );
        assert!(
            matches!(
                control.receive(&device, &other, now),
                Err(ControlError::BadStatement)
            ),
            "byte {at}"
        );
    }
    let own_signature = &statement[STATEMENT_BYTES..];
    assert_eq!(
        unit.confirmer.accept(own_signature, now),
        Err(ConfirmError::BadSignature)
    );
    assert_eq!(
        unit.confirmer
            .accept(&confirm_by_hand(&device_key(1), &statement), now),
        Err(ConfirmError::BadSignature)
    );
    unit.confirmer
        .accept(&confirm_by_hand(&controller_key(), &statement), now)
        .unwrap();
}

#[test]
fn the_controller_confirms_only_the_ordered_trial() {
    let good = identity(build(9));
    let mut another_fit = good;
    another_fit.fit_sha256[0] ^= 1;
    let mut another_tail = good;
    another_tail.system.sha256[31] ^= 1;
    let mut another_length = good;
    another_length.system.bytes += 4096;
    let mismatch = |r: &Result<Reply, ControlError>, item: Item| matches!(r, Err(ControlError::Mismatch(i)) if *i == item);
    type Want<'a> = &'a dyn Fn(&Result<Reply, ControlError>) -> bool;
    let failed: Want = &|r| matches!(r, Ok(Reply::Failed));
    let confirm: Want = &|r| matches!(r, Ok(Reply::Confirm(_)));
    let cases: [(&str, Slot, BootReason, u32, u32, BuildIdentity, Want); 12] = [
        ("good", Slot::B, BootReason::Trial, 6, 2, good, confirm),
        (
            "slot",
            Slot::A,
            BootReason::Trial,
            6,
            2,
            identity(build(1)),
            failed,
        ),
        (
            "slot and record disagree",
            Slot::A,
            BootReason::Trial,
            6,
            2,
            good,
            &|r| matches!(r, Ok(Reply::Undecided)),
        ),
        ("older seq", Slot::B, BootReason::Trial, 5, 2, good, &|r| {
            mismatch(r, Item::Seq)
        }),
        ("newer seq", Slot::B, BootReason::Trial, 7, 2, good, &|r| {
            mismatch(r, Item::Seq)
        }),
        ("key", Slot::B, BootReason::Key, 6, 2, good, &|r| {
            mismatch(r, Item::BootReason)
        }),
        (
            "fallback",
            Slot::B,
            BootReason::Fallback,
            6,
            2,
            good,
            &|r| mismatch(r, Item::BootReason),
        ),
        ("boot id", Slot::B, BootReason::Trial, 6, 1, good, &|r| {
            mismatch(r, Item::BootId)
        }),
        ("fit", Slot::B, BootReason::Trial, 6, 2, another_fit, failed),
        (
            "rootfs tail",
            Slot::B,
            BootReason::Trial,
            6,
            2,
            another_tail,
            failed,
        ),
        (
            "length",
            Slot::B,
            BootReason::Trial,
            6,
            2,
            another_length,
            failed,
        ),
        ("not yet", Slot::A, BootReason::Normal, 4, 1, good, &|r| {
            matches!(r, Ok(Reply::NotYet))
        }),
    ];
    let order = Order {
        device: device_key(1).verifying_key().to_bytes(),
        from_boot: boot_id(1),
        slot: Slot::B,
        seq: 6,
        build: good,
    };
    let old = record(6, Slot::A, [build(1), build(9)]).encode().unwrap();
    let snap = Snapshot::load(&mut MemStore::with_copies(old.clone(), old));
    for (name, slot, reason, seq, boot, seen, want) in cases {
        let dir = scratch("ordered");
        let mut control = controller(&dir);
        control.begin(&order).unwrap();
        let now = Instant::now();
        let nonce = control.query(&order.device, now).unwrap();
        let running = running_as(&info(slot, reason, seq), &boot_id(boot), &seen);
        let statement = confirmer(&device_key(1))
            .statement(&running, &snap, nonce, now)
            .unwrap();
        let reply = control.receive(&order.device, &statement, now);
        assert!(want(&reply), "{name}: {reply:?}");
    }
}

#[test]
fn one_device_cannot_answer_for_another() {
    let (dir, mut one, mut control, _) = trial("devices", Slot::A);
    let mut two = Unit::new(&dir, 2, Slot::A);
    let order = two.install(&identity(build(9)));
    control.begin(&order).unwrap();
    two.try_it(&order);
    assert_eq!(one.running(), two.running());
    let now = Instant::now();

    let nonce = control.query(&one.id(), now).unwrap();
    let statement = two.statement(nonce, now);
    assert!(matches!(
        control.receive(&one.id(), &statement, now),
        Err(ControlError::BadStatement)
    ));

    let statement = one.statement(nonce, now);
    let Reply::Confirm(c) = control.receive(&one.id(), &statement, now).unwrap() else {
        panic!();
    };
    two.statement(nonce, now);
    assert_eq!(
        two.confirmer.accept(&c, now),
        Err(ConfirmError::BadSignature)
    );
    one.confirmer.accept(&c, now).unwrap();
}

#[test]
fn the_same_rootfs_under_another_kernel_is_another_build() {
    let (_, mut unit, mut control, order) = trial("kernel", Slot::A);
    let now = Instant::now();
    let before = unit.files();
    let remote = unit.confirmed(&mut control, now);
    unit.images[1].fit_sha256[0] ^= 1;
    assert_eq!(
        unit.running().build().system.build_id(),
        order.build.system.build_id()
    );
    assert_eq!(
        refused(unit.commit(remote, now)),
        Refusal::ConfirmationForAnotherSystem
    );
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Failed)
    ));
    assert_eq!(unit.files(), before);

    unit.dev.crash();
    unit.started();
    let order = unit.install(&order.build);
    assert!(matches!(
        control.begin(&order),
        Err(ControlError::BuildFailed)
    ));
    let mut fixed = order.build;
    fixed.fit_sha256[5] ^= 1;
    let order = unit.install(&fixed);
    control.begin(&order).unwrap();
    unit.try_it(&order);
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
}

#[test]
fn a_failed_build_is_not_tried_again_until_the_operator_allows_it() {
    let (dir, mut unit, mut control, order) = trial("failed-build", Slot::A);
    let now = Instant::now();
    unit.dev.crash();
    unit.started();
    assert!(matches!(
        control.begin(&order),
        Err(ControlError::AttemptOpen)
    ));
    let mut control = reopened(&dir, control);
    assert!(matches!(
        control.begin(&order),
        Err(ControlError::AttemptOpen)
    ));
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Failed)
    ));
    assert_eq!(last(&control), Outcome::Failed);

    let mut control = reopened(&dir, control);
    let mut two = Unit::new(&dir, 2, Slot::B);
    for order in [unit.install(&order.build), two.install(&identity(build(9)))] {
        assert!(matches!(
            control.begin(&order),
            Err(ControlError::BuildFailed)
        ));
    }
    assert!(matches!(
        control.allow_retry(&identity(build(8))),
        Err(ControlError::NoAttempt)
    ));

    control.allow_retry(&order.build).unwrap();
    let mut control = reopened(&dir, control);
    let order = unit.install(&order.build);
    control.begin(&order).unwrap();
    unit.try_it(&order);
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
}

#[test]
fn a_silent_device_is_closed_only_by_the_operator() {
    let (_, unit, mut control, order) = trial("silent", Slot::A);
    control.abandon(&unit.id()).unwrap();
    assert!(matches!(
        control.abandon(&unit.id()),
        Err(ControlError::NoAttempt)
    ));
    assert!(matches!(
        control.begin(&order),
        Err(ControlError::BuildFailed)
    ));
}

#[test]
fn a_committed_build_that_falls_back_counts_as_failed() {
    let (_, mut unit, mut control, order) = trial("late-failure", Slot::A);
    let now = Instant::now();
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Committed)
    ));
    for _ in 0..4 {
        unit.dev.crash();
        unit.started();
    }
    let boot = unit.dev.boot.unwrap();
    assert_eq!((boot.slot, boot.reason), (Slot::A, BootReason::Fallback));
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Failed)
    ));
    assert!(matches!(
        control.begin(&order),
        Err(ControlError::BuildFailed)
    ));

    let device = unit.id();
    let expected = Recovery {
        boot_id: *unit.running().boot_id(),
        slot: Slot::A,
        build: identity(build(1)),
    };
    for (wrong, item) in [
        (
            Recovery {
                boot_id: boot_id(99),
                ..expected
            },
            Item::BootId,
        ),
        (
            Recovery {
                slot: Slot::B,
                ..expected
            },
            Item::Slot,
        ),
        (
            Recovery {
                build: order.build,
                ..expected
            },
            Item::Build,
        ),
    ] {
        let nonce = control.query(&device, now).unwrap();
        let statement = unit.statement(nonce, now);
        assert!(matches!(
            control.confirm_recovery(&device, &wrong, &statement, now),
            Err(ControlError::Mismatch(i)) if i == item
        ));
    }
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    let c = control
        .confirm_recovery(&device, &expected, &statement, now)
        .unwrap();
    let remote = unit.confirmer.accept(&c, now).unwrap();
    let running = unit.running();
    let proof = Proof {
        health: health(&running, now),
        remote,
    };
    let approval = OperatorApproval {
        boot_id: *running.boot_id(),
    };
    let mut link = HealthyLink::new(&running, now);
    let report = txn::adopt_running(
        &mut unit.dev.store,
        &running,
        &approval,
        &proof,
        &mut link,
        0,
    )
    .unwrap();
    assert_eq!(report.record.active, Slot::A);
}

#[test]
fn a_recovery_confirmation_is_never_given_to_a_trial() {
    let (_, mut unit, mut control, order) = trial("recovery-trial", Slot::A);
    let now = Instant::now();
    let device = unit.id();
    let expected = Recovery {
        boot_id: *unit.running().boot_id(),
        slot: order.slot,
        build: order.build,
    };
    let nonce = control.query(&device, now).unwrap();
    let statement = unit.statement(nonce, now);
    assert!(matches!(
        control.confirm_recovery(&device, &expected, &statement, now),
        Err(ControlError::Mismatch(Item::BootReason))
    ));
}

#[test]
fn a_damaged_missing_or_shared_ledger_stops_the_controller() {
    let (dir, _, control, order) = trial("ledger", Slot::A);
    let path = dir.join("ledger");
    assert!(matches!(Ledger::open(&path), Err(ControlError::Busy)));
    drop(control);
    let good = fs::read_to_string(&path).unwrap();
    let line = good.lines().nth(1).unwrap();
    assert!(open_released(&path).is_ok());
    for bad in [
        String::new(),
        "opendot-trial-ledger 2\n".into(),
        good.trim_end().into(),
        good[..good.len() - 9].into(),
        format!("{good}\n"),
        format!("{good}{line}\n"),
        good.replace("started", "begun"),
        good.replace(" b 6 ", " b 06 "),
        good.replace(" 73728 ", " +73728 "),
    ] {
        assert_ne!(bad, good);
        fs::write(&path, bad).unwrap();
        assert!(matches!(open_released(&path), Err(ControlError::Corrupt)));
        assert!(matches!(Ledger::create(&path), Err(ControlError::Io(_))));
    }
    fs::remove_file(&path).unwrap();
    assert!(matches!(open_released(&path), Err(ControlError::Io(_))));

    let mut control = controller(&dir);
    fs::create_dir(dir.join("ledger.new")).unwrap();
    assert!(matches!(control.begin(&order), Err(ControlError::Io(_))));
    assert!(control.ledger().attempts().is_empty());
    fs::remove_dir(dir.join("ledger.new")).unwrap();
    assert!(matches!(control.begin(&order), Err(ControlError::Unusable)));
    let mut control = reopened(&dir, control);
    control.begin(&order).unwrap();
}

#[test]
fn an_incomplete_build_is_never_ordered() {
    let dir = scratch("incomplete");
    let mut unit = Unit::new(&dir, 1, Slot::A);
    let mut control = controller(&dir);
    let order = unit.install(&identity(build(9)));
    let mut no_fit = order;
    no_fit.build.fit_sha256 = [0; 32];
    let mut no_system = order;
    no_system.build.system.sha256 = [0; 32];
    let mut no_length = order;
    no_length.build.system.bytes = 0;
    for bad in [no_fit, no_system, no_length] {
        assert!(matches!(
            control.begin(&bad),
            Err(ControlError::IncompleteBuild)
        ));
    }
}

#[test]
fn the_watchdog_latch_and_the_commit_stay_apart() {
    let (_, mut unit, mut control, _) = trial("latch", Slot::A);
    let run = unit.dir.join("run/opendot");
    fs::create_dir_all(&run).unwrap();
    let latch = run.join(["reach", "able"].concat());
    let before = unit.files();
    let now = Instant::now();

    fs::write(&latch, "").unwrap();
    assert!(matches!(
        unit.exchange(&mut control, Link::Down, now),
        Exchange::NoNetwork
    ));
    assert_eq!(unit.files(), before);
    assert_eq!(last(&control), Outcome::Started);

    fs::remove_file(&latch).unwrap();
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
    assert!(!latch.exists());
}

const SYSTEM: &str = include_str!("data/running-system");
const BOOT_ID: &str = "01020304-0506-4708-890a-0b0c0d0e0f10\n";

fn parse(
    change: impl FnOnce(&mut Vec<(&'static str, Vec<u8>)>),
    boot_id: &str,
    system: &str,
) -> Result<RunningSystem, IdentityError> {
    let mut props = chosen(&info(Slot::B, BootReason::Trial, 6), &[0x5a; 32]);
    change(&mut props);
    RunningSystem::from_parts(
        |name| {
            props
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.as_slice())
        },
        boot_id,
        system,
    )
}

#[test]
fn the_file_stage_1_writes_is_the_one_userspace_reads() {
    let running = parse(|_| {}, BOOT_ID, SYSTEM).unwrap();
    assert_eq!(running.boot().slot, Slot::B);
    assert_eq!(running.boot_id()[..4], [1, 2, 3, 4]);
    assert_eq!(running.build().system.bytes, 73728);
    assert_eq!(running.build().fit_sha256, [0x5a; 32]);
    let manifest: String = SYSTEM
        .lines()
        .filter(|l| !l.starts_with("boot-id ") && !l.starts_with("slot "))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(
        SystemId::from_manifest(&manifest).unwrap(),
        running.build().system
    );
    assert!(matches!(
        SystemId::from_manifest(&manifest.replace("uboot", "stock-loader")),
        Err(IdentityError::NotBoundToUboot)
    ));
    assert!(matches!(
        SystemId::from_manifest(SYSTEM),
        Err(IdentityError::MalformedManifest)
    ));
}

#[test]
fn missing_or_malformed_handover_leaves_no_identity() {
    use IdentityError as E;
    let drop_prop = |name: &'static str| move |p: &mut Vec<_>| p.retain(|(n, _)| *n != name);
    let set_fit = |v: Vec<u8>| move |p: &mut Vec<(&str, Vec<u8>)>| p.last_mut().unwrap().1 = v;

    assert!(matches!(
        parse(drop_prop("opendot,fit-sha256"), BOOT_ID, SYSTEM),
        Err(E::NoFitIdentity)
    ));
    for bad in [vec![], vec![0; 32], vec![1; 31], vec![1; 33]] {
        assert!(matches!(
            parse(set_fit(bad), BOOT_ID, SYSTEM),
            Err(E::MalformedFitIdentity)
        ));
    }
    assert!(matches!(
        parse(drop_prop("opendot,slot"), BOOT_ID, SYSTEM),
        Err(E::Chosen(ChosenError::NotOpenDotUboot))
    ));
    for name in [
        "opendot,boot-reason",
        "opendot,trial",
        "opendot,fail-count",
        "opendot,record-seq",
    ] {
        assert!(matches!(
            parse(drop_prop(name), BOOT_ID, SYSTEM),
            Err(E::Chosen(ChosenError::Missing(n))) if n == name
        ));
    }
    for bad in ["", "\n", "01020304", &BOOT_ID.to_uppercase()] {
        assert!(matches!(
            parse(|_| {}, bad, SYSTEM),
            Err(E::MalformedBootId)
        ));
    }
    assert!(matches!(
        parse(|_| {}, &BOOT_ID.replace("0f10", "0f11"), SYSTEM),
        Err(E::StaleStage1Identity)
    ));
    assert!(matches!(
        parse(|_| {}, BOOT_ID, &SYSTEM.replace("slot b", "slot a")),
        Err(E::SlotMismatch { .. })
    ));
    assert!(matches!(
        parse(|_| {}, BOOT_ID, &SYSTEM.replace("uboot", "stock-loader")),
        Err(E::NotBoundToUboot)
    ));
    let without = |n: usize| -> String {
        SYSTEM
            .lines()
            .enumerate()
            .filter(|(i, _)| *i != n)
            .map(|(_, l)| format!("{l}\n"))
            .collect()
    };
    let mut malformed: Vec<String> = (0..6).map(without).collect();
    malformed.extend([
        String::new(),
        SYSTEM.trim_end().into(),
        format!("{SYSTEM}\n"),
        SYSTEM.replace("format 1", "format 2"),
        SYSTEM.replace("slot b", "slot c"),
        SYSTEM.replace("73728", "73729"),
        SYSTEM.replace("73728", "073728"),
        SYSTEM.replace("73728", "0"),
        SYSTEM.replace("73728", "4096000000"),
        SYSTEM.replace("sha256 c", "sha256 C"),
        SYSTEM.replace("sha256 c", "sha256 "),
    ]);
    for bad in malformed {
        assert_ne!(bad, SYSTEM);
        assert!(
            matches!(
                parse(|_| {}, BOOT_ID, &bad),
                Err(E::MalformedStage1Identity)
            ),
            "{bad}"
        );
    }

    let dir = scratch("handover");
    let unit = Unit::new(&dir, 1, Slot::A);
    unit.running();
    let read = || {
        RunningSystem::read_from(
            &unit.dir.join("chosen"),
            &unit.dir.join("boot_id"),
            &unit.dir.join("running-system"),
        )
    };
    read().unwrap();
    fs::remove_file(unit.dir.join("running-system")).unwrap();
    assert!(matches!(read(), Err(E::NoStage1Identity)));
    fs::remove_dir_all(unit.dir.join("chosen")).unwrap();
    assert!(matches!(read(), Err(E::Io(..))));
}

const COMMIT_READS: u64 = 2;
const FIRST_WRITE: u64 = COMMIT_READS;
const SECOND_WRITE: u64 = COMMIT_READS + 2;
const FINAL_READS: u64 = COMMIT_READS + 4;

fn interrupt(unit: &mut Unit, control: &mut Controller, at: u64, fault: Fault) -> TxnError {
    let now = Instant::now();
    let remote = unit.confirmed(control, now);
    let store = unit.dev.store.store.as_mut().unwrap();
    store.inject(store.ops() + at, fault);
    let error = unit.commit(remote, now).unwrap_err();
    unit.dev.store.store.as_mut().unwrap().clear_faults();
    error
}

fn names(unit: &Unit) -> [Option<Slot>; 2] {
    unit.files()
        .map(|raw| bootctl::record::parse(&raw).ok().map(|r| r.active))
}

fn answered(unit: &mut Unit, control: &mut Controller) -> Reply {
    match unit.exchange(control, Link::Up, Instant::now()) {
        Exchange::Answered(reply) => reply,
        other => panic!("{other:?}"),
    }
}

fn repair(unit: &mut Unit) -> txn::RepairReport {
    let boot = unit.dev.boot.unwrap();
    txn::repair(&mut unit.dev.store, &boot).unwrap()
}

#[test]
fn one_written_copy_is_neither_committed_nor_failed_until_it_is_repaired() {
    for active in Slot::ALL {
        for fault in [
            Fault::WriteFails,
            Fault::PowerCutBefore,
            Fault::PowerCutTorn(9),
        ] {
            let (dir, mut unit, mut control, order) = trial(&format!("first-{active}"), active);
            let error = interrupt(&mut unit, &mut control, SECOND_WRITE, fault);
            assert!(error.outcome_uncertain(), "{error:?}");
            let mut named = names(&unit);
            named.sort();
            let mut both = [Some(active), Some(order.slot)];
            both.sort();
            assert_eq!(named, both);
            if fault == Fault::WriteFails {
                for _ in 0..3 {
                    assert!(matches!(
                        answered(&mut unit, &mut control),
                        Reply::Undecided
                    ));
                }
            }
            assert_eq!(last(&control), Outcome::Started);

            unit.dev.power_cut();
            unit.started();
            control = reopened(&dir, control);
            let boot = unit.dev.boot.unwrap();
            assert_eq!((boot.slot, boot.reason), (order.slot, BootReason::Normal));
            assert!(matches!(
                answered(&mut unit, &mut control),
                Reply::Undecided
            ));
            assert_eq!(last(&control), Outcome::Started);

            assert!(matches!(
                repair(&mut unit),
                txn::RepairReport::Repaired { .. }
            ));
            assert!(matches!(
                answered(&mut unit, &mut control),
                Reply::Committed
            ));
            assert_eq!(last(&control), Outcome::Committed);
        }
    }
}

#[test]
fn an_old_slot_that_boots_beside_one_new_copy_is_not_a_failed_trial() {
    for active in Slot::ALL {
        let (_, mut unit, mut control, order) = trial(&format!("beside-{active}"), active);
        interrupt(&mut unit, &mut control, SECOND_WRITE, Fault::PowerCutBefore);
        let newest = names(&unit)
            .iter()
            .position(|n| *n == Some(order.slot))
            .unwrap();
        unit.dev.power_cut();
        unit.dev.uboot_unreadable = Some(newest);
        unit.started();
        assert_eq!(unit.dev.running(), active);
        assert!(matches!(
            answered(&mut unit, &mut control),
            Reply::Undecided
        ));
        repair(&mut unit);
        assert_eq!(names(&unit), [Some(order.slot); 2]);
        assert!(matches!(
            answered(&mut unit, &mut control),
            Reply::CommittedNotRunning
        ));
        assert_eq!(last(&control), Outcome::Started);
        unit.dev.reboot_orderly();
        unit.started();
        assert_eq!(unit.dev.running(), order.slot);
        assert!(matches!(
            answered(&mut unit, &mut control),
            Reply::Committed
        ));
    }
}

#[test]
fn both_copies_decide_even_when_their_last_reading_or_the_answer_is_lost() {
    for (at, fault) in [
        (SECOND_WRITE, Fault::WriteFailsLanded),
        (SECOND_WRITE, Fault::PowerCutAfter),
        (FINAL_READS, Fault::ReadFails),
        (FINAL_READS + 1, Fault::ReadCorrupt { offset: 3, xor: 1 }),
        (FINAL_READS, Fault::PowerCutBefore),
    ] {
        let (_, mut unit, mut control, order) = trial("both", Slot::A);
        let error = interrupt(&mut unit, &mut control, at, fault);
        assert!(error.outcome_uncertain(), "{error:?}");
        assert_eq!(names(&unit), [Some(order.slot); 2]);
        assert_eq!(last(&control), Outcome::Started);
        if !unit.dev.store.powered() {
            unit.dev.power_cut();
            unit.started();
        }
        assert!(matches!(
            answered(&mut unit, &mut control),
            Reply::Committed
        ));
    }
}

#[test]
fn nothing_written_leaves_the_trial_open_and_ends_in_a_fallback() {
    for fault in [
        Fault::WriteFails,
        Fault::PowerCutBefore,
        Fault::PowerCutTorn(9),
    ] {
        let (_, mut unit, mut control, order) = trial("nothing", Slot::A);
        let before = unit.files();
        assert!(interrupt(&mut unit, &mut control, FIRST_WRITE, fault).outcome_uncertain());
        assert_eq!(unit.files(), before);
        unit.dev.power_cut();
        unit.started();
        assert_eq!(unit.dev.running(), Slot::A);
        assert!(matches!(answered(&mut unit, &mut control), Reply::Failed));
        assert!(matches!(
            control.begin(&order),
            Err(ControlError::BuildFailed)
        ));
    }
}

#[test]
fn a_copy_that_cannot_be_read_is_never_a_verdict() {
    for lnum in 0..2 {
        let (_, mut unit, mut control, _) = trial("unread", Slot::A);
        let now = Instant::now();
        for committed in [false, true] {
            if committed {
                let remote = unit.confirmed(&mut control, now);
                unit.commit(remote, now).unwrap();
            }
            let store = unit.dev.store.store.as_mut().unwrap();
            store.inject(store.ops() + lnum, Fault::ReadFails);
            assert!(matches!(
                answered(&mut unit, &mut control),
                Reply::Undecided
            ));
            assert_eq!(last(&control), Outcome::Started);
        }
        assert!(matches!(
            answered(&mut unit, &mut control),
            Reply::Committed
        ));
    }
}

#[test]
fn committed_requires_the_ordered_transition_and_current_agreement() {
    for slot in Slot::ALL {
        for seq in [6, 0xffff_fffe] {
            let dir = scratch("ordered-successor");
            let mut control = controller(&dir);
            let order = Order {
                device: device_key(1).verifying_key().to_bytes(),
                from_boot: boot_id(1),
                slot,
                seq,
                build: identity(build(9)),
            };
            control.begin(&order).unwrap();
            let next = bootctl::seq::next(seq);
            let new = record(next, slot, [build(9); 2]).encode().unwrap();
            let old = record(seq, slot.other(), [build(9); 2]).encode().unwrap();
            let report = |control: &mut Controller, reason, at, a: &Vec<u8>, b: &Vec<u8>| {
                let running = running_as(&info(slot, reason, at), &boot_id(2), &order.build);
                let snap = Snapshot::load(&mut MemStore::with_copies(a.clone(), b.clone()));
                let now = Instant::now();
                let nonce = control.query(&order.device, now).unwrap();
                let statement = confirmer(&device_key(1))
                    .statement(&running, &snap, nonce, now)
                    .unwrap();
                control.receive(&order.device, &statement, now)
            };
            for build_id in [[0; 8], build(8)] {
                let wrong = record(next, slot, [build_id; 2]).encode().unwrap();
                assert_eq!(
                    report(&mut control, BootReason::Normal, next, &wrong, &wrong).unwrap(),
                    Reply::Undecided
                );
                assert_eq!(last(&control), Outcome::Started);
            }
            for (reason, at, item) in [
                (BootReason::Trial, next, Item::Seq),
                (BootReason::Normal, seq, Item::Seq),
                (BootReason::Normal, bootctl::seq::next(next), Item::Seq),
                (BootReason::BothFailing, next, Item::BootReason),
                (BootReason::Key, seq, Item::BootReason),
            ] {
                let result = report(&mut control, reason, at, &new, &new);
                assert!(
                    matches!(result, Err(ControlError::Mismatch(i)) if i == item),
                    "{reason:?} {at}: {result:?}"
                );
                assert_eq!(last(&control), Outcome::Started);
            }
            assert_eq!(
                report(&mut control, BootReason::Normal, next, &new, &new).unwrap(),
                Reply::Committed
            );
            let mut control = reopened(&dir, control);
            for (a, b) in [(&new, &old), (&old, &old)] {
                assert_eq!(
                    report(&mut control, BootReason::Normal, next, a, b).unwrap(),
                    Reply::Undecided
                );
            }
            assert!(matches!(
                report(&mut control, BootReason::BothFailing, next, &new, &new),
                Err(ControlError::Mismatch(Item::BootReason))
            ));
            assert_eq!(last(&control), Outcome::Committed);
            assert_eq!(
                report(&mut control, BootReason::Normal, next, &new, &new).unwrap(),
                Reply::Committed
            );
        }
    }
}

#[test]
fn a_changed_record_between_confirmation_and_commit_never_gets_written() {
    for active in Slot::ALL {
        let (_, mut unit, mut control, _) = trial("changed-after-answer", active);
        let now = Instant::now();
        let remote = unit.confirmed(&mut control, now);
        let mut changed = bootctl::record::parse(&unit.files()[0]).unwrap();
        changed.max_fail = if changed.max_fail == 3 { 4 } else { 3 };
        let raw = changed.encode().unwrap();
        for n in 0..2 {
            unit.dev.store.change(n, &raw).unwrap();
        }
        let before = unit.files();
        let ops = unit.dev.store.ops();
        assert!(matches!(
            unit.commit(remote, now),
            Err(TxnError::Refused(_))
        ));
        assert_eq!(unit.dev.store.ops(), ops + 2);
        assert_eq!(unit.files(), before);
        assert_eq!(last(&control), Outcome::Started);
        let fresh = unit.confirmed(&mut control, now);
        assert_eq!(
            unit.commit(fresh, now).unwrap().record.max_fail,
            changed.max_fail
        );
    }
}

#[test]
fn the_current_record_must_match_the_order_even_with_a_correct_handoff() {
    for active in Slot::ALL {
        let (_, mut unit, mut control, order) = trial("wrong-current", active);
        let mut rec = bootctl::record::parse(&unit.files()[0]).unwrap();
        let next = bootctl::seq::next(order.seq);
        let mut report = |control: &mut Controller, rec: &bootctl::Record| {
            for n in 0..2 {
                unit.dev.store.change(n, &rec.encode().unwrap()).unwrap();
            }
            unit.exchange(control, Link::Up, Instant::now())
        };
        for (slot, seq) in [
            (active, next),
            (order.slot, order.seq),
            (order.slot, bootctl::seq::next(next)),
        ] {
            rec.active = slot;
            rec.seq = seq;
            let response = report(&mut control, &rec);
            assert!(
                matches!(
                    response,
                    Exchange::Refused(ControlError::Mismatch(Item::Seq))
                ),
                "{response:?}"
            );
            assert_eq!(last(&control), Outcome::Started);
        }
        rec.active = active;
        rec.seq = order.seq;
        let index = usize::from(order.slot.index());
        let build = rec.build_id[index];
        rec.build_id[index] = [0; 8];
        assert!(matches!(
            report(&mut control, &rec),
            Exchange::Refused(ControlError::Mismatch(Item::Build))
        ));
        rec.build_id[index] = build;
        rec.flags &= !order.slot.bootable_flag();
        assert!(matches!(report(&mut control, &rec), Exchange::Refused(_)));
        rec.flags |= order.slot.bootable_flag();
        assert!(matches!(report(&mut control, &rec), Exchange::Confirmed(_)));
        assert_eq!(last(&control), Outcome::Started);
    }
}

#[test]
fn the_controller_checks_repaired_copies_before_requesting_a_reboot() {
    for active in Slot::ALL {
        let (_, _, mut control, order) = trial("repaired-order", active);
        let next = bootctl::seq::next(order.seq);
        let report = |control: &mut Controller, slot, at, seq, target| {
            let mut builds = [build(1); 2];
            builds[usize::from(order.slot.index())] = target;
            let raw = record(seq, order.slot, builds).encode().unwrap();
            let running = running_as(
                &info(slot, BootReason::Normal, at),
                &boot_id(99),
                &identity(builds[usize::from(slot.index())]),
            );
            let snap = Snapshot::load(&mut MemStore::with_copies(raw.clone(), raw));
            let now = Instant::now();
            let nonce = control.query(&order.device, now).unwrap();
            let message = confirmer(&device_key(1))
                .statement(&running, &snap, nonce, now)
                .unwrap();
            control.receive(&order.device, &message, now)
        };
        for at in [order.seq, next] {
            assert!(matches!(
                report(&mut control, active, at, order.seq, build(9)),
                Err(ControlError::Mismatch(Item::Seq))
            ));
            assert!(matches!(
                report(&mut control, active, at, next, build(8)),
                Err(ControlError::Mismatch(Item::Build))
            ));
            assert_eq!(
                report(&mut control, active, at, next, build(9)).unwrap(),
                Reply::CommittedNotRunning
            );
            assert_eq!(last(&control), Outcome::Started);
        }
        assert_eq!(
            report(&mut control, order.slot, next, next, build(9)).unwrap(),
            Reply::Committed
        );
        assert_eq!(
            report(
                &mut control,
                order.slot,
                next,
                bootctl::seq::next(next),
                build(9)
            )
            .unwrap(),
            Reply::Committed
        );
    }
}

#[test]
fn version_two_requires_consistent_signed_record_bytes() {
    use ed25519_dalek::Signer;
    let (_, mut unit, mut control, order) = trial("version-two", Slot::A);
    let now = Instant::now();
    let nonce = control.query(&order.device, now).unwrap();
    let signed = unit.statement(nonce, now);
    assert_eq!(signed.len(), 320);
    assert_eq!(&signed[192..256], &unit.files()[0][..64]);
    let sign = |body: &[u8], context: &[u8]| {
        let signature = device_key(1).sign(&[context, body].concat());
        [body, signature.to_bytes().as_slice()].concat()
    };
    let rejected = |control: &mut Controller, bytes: &[u8]| {
        assert!(matches!(
            control.receive(&order.device, bytes, now),
            Err(ControlError::BadStatement)
        ));
        assert_eq!(last(control), Outcome::Started);
    };
    let body = &signed[..256];
    let legacy = b"opendot device statement 1\0";
    rejected(&mut control, &sign(&body[..192], legacy));
    rejected(&mut control, &sign(body, legacy));
    for at in [115, 188, 192, 252] {
        let mut bad = body.to_vec();
        bad[at] ^= 1;
        rejected(&mut control, &sign(&bad, b"opendot device statement 2\0"));
    }
    let mut missing = body.to_vec();
    missing[192..].fill(0);
    rejected(
        &mut control,
        &sign(&missing, b"opendot device statement 2\0"),
    );
    let old = controller_key().sign(&[b"opendot trial confirmation 1\0".as_slice(), body].concat());
    assert_eq!(
        unit.confirmer.accept(&old.to_bytes(), now),
        Err(ConfirmError::BadSignature)
    );
    let Reply::Confirm(answer) = control.receive(&order.device, &signed, now).unwrap() else {
        panic!()
    };
    unit.confirmer.accept(&answer, now).unwrap();
}

#[test]
fn an_absent_record_allows_explicit_recovery_but_never_a_trial_commit() {
    let (_, mut unit, mut control, order) = trial("missing-record", Slot::A);
    let now = Instant::now();
    let empty = Snapshot::load(&mut MemStore::erased());
    let mut device = confirmer(&device_key(1));
    let nonce = control.query(&order.device, now).unwrap();
    let trial = device
        .statement(&unit.running(), &empty, nonce, now)
        .unwrap();
    assert_eq!(&trial[192..256], &[0; 64]);
    assert_eq!(
        control.receive(&order.device, &trial, now).unwrap(),
        Reply::Undecided
    );
    let unbound = device
        .accept(&confirm_by_hand(&controller_key(), &trial), now)
        .unwrap();
    let before = unit.files();
    assert_eq!(
        refused(unit.commit(unbound, now)),
        Refusal::ConfirmationForAnotherRecord
    );
    assert_eq!(unit.files(), before);
    let recovery = Recovery {
        boot_id: boot_id(99),
        slot: Slot::A,
        build: identity(build(1)),
    };
    let running = running_as(
        &info(Slot::A, BootReason::NoRecord, 0),
        &recovery.boot_id,
        &recovery.build,
    );
    let nonce = control.query(&order.device, now).unwrap();
    let statement = device.statement(&running, &empty, nonce, now).unwrap();
    let reply = control
        .confirm_recovery(&order.device, &recovery, &statement, now)
        .unwrap();
    assert_eq!(device.accept(&reply, now).unwrap().seen(), &running);
    assert_eq!(last(&control), Outcome::Started);
}

#[test]
fn recreation_requires_two_readable_invalid_copies_at_confirmation() {
    let (_, _, mut control, order) = trial("recovery-matrix", Slot::A);
    let now = Instant::now();
    let mut device = confirmer(&device_key(1));
    let valid = record(6, Slot::B, [build(1), build(2)]).encode().unwrap();
    for slot in Slot::ALL {
        let expected = Recovery {
            boot_id: boot_id(99),
            slot,
            build: identity(build(1)),
        };
        let running = running_as(
            &info(slot, BootReason::NoRecord, 0),
            &expected.boot_id,
            &expected.build,
        );
        for left in 0..4 {
            for right in 0..4 {
                let mut store = MemStore::erased();
                for (i, kind) in [left, right].into_iter().enumerate() {
                    match kind {
                        0 => (),
                        1 => store.lebs[i] = valid.clone(),
                        2 => store.inject(i as u64, Fault::ReadFails),
                        _ => store.lebs[i].truncate(64),
                    }
                }
                let nonce = control.query(&order.device, now).unwrap();
                let msg = device
                    .statement(&running, &Snapshot::load(&mut store), nonce, now)
                    .unwrap();
                let allowed = slot == Slot::A && left == 0 && right == 0;
                assert_eq!(msg[188], u8::from(allowed));
                let response = control.confirm_recovery(&order.device, &expected, &msg, now);
                if allowed {
                    device.accept(&response.unwrap(), now).unwrap();
                } else {
                    assert!(matches!(
                        response,
                        Err(ControlError::Mismatch(Item::Record))
                    ));
                    if slot == Slot::A {
                        let remote = device
                            .accept(&confirm_by_hand(&controller_key(), &msg), now)
                            .unwrap();
                        let proof = Proof {
                            health: health(&running, now),
                            remote,
                        };
                        let mut target = MemStore::erased();
                        let before = target.lebs.clone();
                        assert_eq!(
                            refused(txn::recreate(
                                &mut target,
                                &running,
                                &proof,
                                &mut HealthyLink::new(&running, now),
                                0
                            )),
                            Refusal::ConfirmationForAnotherRecord
                        );
                        assert_eq!(target.lebs, before);
                    }
                }
            }
        }
    }
}

#[test]
fn adoption_requires_the_other_slot_to_be_active_and_the_running_build_to_match() {
    let (_, _, mut control, order) = trial("adopt-matrix", Slot::A);
    let now = Instant::now();
    let mut device = confirmer(&device_key(1));
    for reason in [BootReason::Fallback, BootReason::BothFailing] {
        for slot in Slot::ALL {
            let expected = Recovery {
                boot_id: boot_id(99),
                slot,
                build: identity(build(1)),
            };
            let running = running_as(&info(slot, reason, 6), &expected.boot_id, &expected.build);
            let good = record(6, slot.other(), [build(1); 2]);
            for (case, item) in [
                (0, Item::Record),
                (1, Item::Record),
                (2, Item::Seq),
                (3, Item::Slot),
                (4, Item::Build),
            ] {
                let mut rec = good;
                match case {
                    0 => rec.active = slot,
                    1 => (),
                    2 => rec.seq += 1,
                    3 => rec.flags &= !slot.bootable_flag(),
                    _ => rec.build_id[usize::from(slot.index())] = build(2),
                }
                let enc = rec.encode().unwrap();
                let mut store = MemStore::with_copies(enc.clone(), enc);
                if case == 1 {
                    store.lebs[0].fill(0);
                }
                let nonce = control.query(&order.device, now).unwrap();
                let msg = device
                    .statement(&running, &Snapshot::load(&mut store), nonce, now)
                    .unwrap();
                assert!(
                    matches!(control.confirm_recovery(&order.device,&expected,&msg,now),Err(ControlError::Mismatch(i)) if i==item)
                );
            }
        }
    }
}

#[test]
fn recreation_marker_requires_a_canonical_no_record_statement() {
    use ed25519_dalek::Signer;
    let (_, _, mut control, order) = trial("recovery-wire", Slot::A);
    let now = Instant::now();
    let mut device = confirmer(&device_key(1));
    let expected = Recovery {
        boot_id: boot_id(99),
        slot: Slot::A,
        build: identity(build(1)),
    };
    let running = running_as(
        &info(Slot::A, BootReason::NoRecord, 0),
        &expected.boot_id,
        &expected.build,
    );
    let nonce = control.query(&order.device, now).unwrap();
    let msg = device
        .statement(
            &running,
            &Snapshot::load(&mut MemStore::erased()),
            nonce,
            now,
        )
        .unwrap();
    let sign = |body: &[u8]| {
        let sig = device_key(1).sign(&[b"opendot device statement 2\0".as_slice(), body].concat());
        [body, sig.to_bytes().as_slice()].concat()
    };
    for (offset, value) in [(112, 1), (116, 1), (188, 2), (189, 1), (190, 1), (191, 1)] {
        let mut body = msg[..STATEMENT_BYTES].to_vec();
        body[offset] = value;
        assert!(matches!(
            control.confirm_recovery(&order.device, &expected, &sign(&body), now),
            Err(ControlError::BadStatement)
        ));
    }
    let mut old = msg[..STATEMENT_BYTES].to_vec();
    old[188] = 0;
    assert!(matches!(
        control.confirm_recovery(&order.device, &expected, &sign(&old), now),
        Err(ControlError::Mismatch(Item::Record))
    ));
}

fn fallen_back(name: &str, active: Slot, crashes: usize) -> (PathBuf, Unit, Controller, Order) {
    let (dir, mut unit, mut control, order) = trial(name, active);
    let now = Instant::now();
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Committed)
    ));
    for _ in 0..crashes {
        unit.dev.crash();
        unit.started();
    }
    assert_eq!(unit.running().boot().slot, active);
    (dir, unit, control, order)
}

fn approve_fallback(
    unit: &mut Unit,
    control: &mut Controller,
    now: Instant,
) -> Result<RemoteConfirmation, ControlError> {
    let running = unit.running();
    let expected = Recovery {
        boot_id: *running.boot_id(),
        slot: running.boot().slot,
        build: *running.build(),
    };
    let nonce = control.query(&unit.id(), now)?;
    let msg = unit.statement(nonce, now);
    let signature = control.confirm_recovery(&unit.id(), &expected, &msg, now)?;
    Ok(unit.confirmer.accept(&signature, now).unwrap())
}

#[test]
fn direct_adoption_persists_the_failed_build_before_the_device_writes() {
    for active in Slot::ALL {
        for crashes in [3, 7] {
            let (dir, mut unit, mut control, order) =
                fallen_back(&format!("direct-{active}-{crashes}"), active, crashes);
            let now = Instant::now();
            let running = unit.running();
            let before = unit.files();
            let _lost = approve_fallback(&mut unit, &mut control, now).unwrap();
            let mut control = reopened(&dir, control);
            assert_eq!(last(&control), Outcome::Failed);
            assert_eq!(unit.files(), before);
            assert!(matches!(
                control.admissible(&[8; 32], &order.build),
                Err(ControlError::BuildFailed)
            ));
            let remote = approve_fallback(&mut unit, &mut control, now).unwrap();
            let proof = Proof {
                health: health(&running, now),
                remote,
            };
            let approval = OperatorApproval {
                boot_id: *running.boot_id(),
            };
            txn::adopt_running(
                &mut unit.dev.store,
                &running,
                &approval,
                &proof,
                &mut HealthyLink::new(&running, now),
                0,
            )
            .unwrap();
            unit.dev.reboot_orderly();
            unit.started();
            assert_eq!(unit.running().boot().reason, BootReason::Normal);
            assert!(matches!(
                unit.exchange(&mut control, Link::Up, now),
                Exchange::Answered(Reply::Failed)
            ));
            control.allow_retry(&order.build).unwrap();
            control.admissible(&order.device, &order.build).unwrap();
        }
    }
}

#[test]
fn direct_adoption_requires_a_durable_failure() {
    let (dir, mut unit, mut control, _) = fallen_back("direct-io", Slot::A, 3);
    let now = Instant::now();
    fs::create_dir(dir.join("ledger.new")).unwrap();
    assert!(matches!(
        approve_fallback(&mut unit, &mut control, now),
        Err(ControlError::Io(_))
    ));
    assert_eq!(last(&control), Outcome::Committed);
    fs::remove_dir(dir.join("ledger.new")).unwrap();
    assert!(matches!(
        approve_fallback(&mut unit, &mut control, now),
        Err(ControlError::Unusable)
    ));
    let mut control = reopened(&dir, control);
    approve_fallback(&mut unit, &mut control, now).unwrap();
    assert_eq!(last(&control), Outcome::Failed);
}

#[test]
fn monitoring_consumes_one_verified_fallback_and_preserves_operator_retry() {
    let (dir, mut unit, mut control, order) = fallen_back("monitor", Slot::B, 7);
    let now = Instant::now();
    let nonce = control.query(&order.device, now).unwrap();
    let msg = unit.statement(nonce, now);
    control.observe(&order.device, &msg, now).unwrap();
    assert_eq!(last(&control), Outcome::Committed);
    assert!(matches!(
        control.monitor(&order.device, &msg, now),
        Err(ControlError::NoQuery)
    ));
    let nonce = control.query(&order.device, now).unwrap();
    let msg = unit.statement(nonce, now);
    let mut bad = msg;
    bad[100] ^= 1;
    assert!(matches!(
        control.monitor(&order.device, &bad, now),
        Err(ControlError::BadStatement)
    ));
    assert_eq!(last(&control), Outcome::Committed);
    let (seen, mismatch) = control.monitor(&order.device, &msg, now).unwrap();
    assert_eq!(mismatch, None);
    assert_eq!(seen.running, unit.running());
    assert_eq!(seen.running.boot().reason, BootReason::BothFailing);
    assert!(matches!(
        control.monitor(&order.device, &msg, now),
        Err(ControlError::NoQuery)
    ));
    let mut control = reopened(&dir, control);
    assert_eq!(last(&control), Outcome::Failed);
    control.allow_retry(&order.build).unwrap();
    let nonce = control.query(&order.device, now).unwrap();
    control
        .monitor(&order.device, &unit.statement(nonce, now), now)
        .unwrap();
    approve_fallback(&mut unit, &mut control, now).unwrap();
    assert_eq!(last(&control), Outcome::RetryAllowed);
}

#[test]
fn a_wrong_operator_choice_does_not_discard_verified_fallback_evidence() {
    let (_, mut unit, mut control, order) = fallen_back("wrong-recovery", Slot::A, 3);
    let now = Instant::now();
    let wrong = Recovery {
        boot_id: boot_id(99),
        slot: Slot::A,
        build: *unit.running().build(),
    };
    let nonce = control.query(&order.device, now).unwrap();
    let msg = unit.statement(nonce, now);
    assert!(matches!(
        control.confirm_recovery(&order.device, &wrong, &msg, now),
        Err(ControlError::Mismatch(Item::BootId))
    ));
    assert_eq!(last(&control), Outcome::Failed);
}

#[test]
fn monitoring_preserves_open_attempts_and_reports_unrelated_boot_mismatches() {
    let (_, mut unit, mut control, order) = trial("monitor-mismatch", Slot::A);
    let now = Instant::now();
    let nonce = control.query(&order.device, now).unwrap();
    let (_, mismatch) = control
        .monitor(&order.device, &unit.statement(nonce, now), now)
        .unwrap();
    assert_eq!(mismatch, None);
    assert_eq!(last(&control), Outcome::Started);
    let remote = unit.confirmed(&mut control, now);
    unit.commit(remote, now).unwrap();
    assert!(matches!(
        unit.exchange(&mut control, Link::Up, now),
        Exchange::Answered(Reply::Committed)
    ));
    let snapshot = Snapshot::load(&mut unit.dev.store);
    for (slot, reason, build, item) in [
        (Slot::A, BootReason::Normal, identity(build(1)), Item::Slot),
        (
            Slot::A,
            BootReason::FallbackLoadFailed,
            identity(build(1)),
            Item::Slot,
        ),
        (
            Slot::B,
            BootReason::BothFailing,
            order.build,
            Item::BootReason,
        ),
        (Slot::B, BootReason::Normal, identity(build(8)), Item::Build),
    ] {
        let running = running_as(&info(slot, reason, order.seq + 1), &boot_id(99), &build);
        let nonce = control.query(&order.device, now).unwrap();
        let msg = unit
            .confirmer
            .statement(&running, &snapshot, nonce, now)
            .unwrap();
        let (seen, mismatch) = control.monitor(&order.device, &msg, now).unwrap();
        assert_eq!(seen.running, running);
        assert_eq!(mismatch, Some(item));
        assert_eq!(last(&control), Outcome::Committed);
    }
}

#[test]
fn refusal_requires_the_open_order_and_fresh_evidence_of_the_original_boot() {
    let dir = scratch("refused-before-boot");
    let mut unit = Unit::new(&dir, 1, Slot::A);
    let mut control = controller(&dir);
    let order = unit.install(&identity(build(9)));
    control.begin(&order).unwrap();
    let now = Instant::now();
    let query =
        |c: &mut Controller, u: &mut Unit| u.statement(c.query(&order.device, now).unwrap(), now);
    let signed = query(&mut control, &mut unit);
    let mut forged = signed;
    forged[0] ^= 1;
    assert!(control.record_refusal(&order, &forged, now).is_err());
    let signed = query(&mut control, &mut unit);
    assert!(
        control
            .record_refusal(&order, &signed, now + CONFIRMATION_TTL)
            .is_err()
    );
    let signed = query(&mut control, &mut unit);
    assert!(
        control
            .record_refusal(
                &Order {
                    seq: order.seq + 1,
                    ..order
                },
                &signed,
                now
            )
            .is_err()
    );
    let original = unit.files();
    let mut record = bootctl::record::parse(&original[0]).unwrap();
    record.seq += 1;
    for copy in 0..2 {
        unit.dev
            .store
            .change(copy, &record.encode().unwrap())
            .unwrap();
        let signed = query(&mut control, &mut unit);
        assert!(control.record_refusal(&order, &signed, now).is_err());
        assert_eq!(last(&control), Outcome::Started);
    }
    for (copy, data) in original.iter().enumerate() {
        unit.dev.store.change(copy, data).unwrap();
    }
    let signed = query(&mut control, &mut unit);
    fs::create_dir(dir.join("ledger.new")).unwrap();
    assert!(matches!(
        control.record_refusal(&order, &signed, now),
        Err(ControlError::Io(_))
    ));
    assert_eq!(last(&control), Outcome::Started);
    fs::remove_dir(dir.join("ledger.new")).unwrap();
    let mut control = reopened(&dir, control);
    assert_eq!(last(&control), Outcome::Started);
    let signed = query(&mut control, &mut unit);
    control.record_refusal(&order, &signed, now).unwrap();
    let mut control = reopened(&dir, control);
    assert_eq!(last(&control), Outcome::NotStarted);
    assert!(!control.build_failed(&order.build));
    control.begin(&order).unwrap();
    assert!(control.record_refusal(&order, &signed, now).is_err());
    unit.try_it(&order);
    let signed = query(&mut control, &mut unit);
    assert!(matches!(
        control.record_refusal(&order, &signed, now),
        Err(ControlError::Mismatch(Item::BootId))
    ));
    assert_eq!(last(&control), Outcome::Started);
}

#[test]
fn refusal_diagnostics_are_bounded_and_only_valid_on_not_started_entries() {
    let dir = scratch("refusal-details");
    let mut unit = Unit::new(&dir, 1, Slot::A);
    let mut control = controller(&dir);
    let order = unit.install(&identity(build(9)));
    let now = Instant::now();
    for (reported, saved) in [
        ("trial-pair-unverified", "trial-pair-unverified"),
        (
            "the-slot-holds-another-build",
            "the-slot-holds-another-build",
        ),
        ("unrecognized detail\ncommitted", "other"),
    ] {
        control.begin(&order).unwrap();
        let signed = unit.statement(control.query(&order.device, now).unwrap(), now);
        control
            .record_refusal_with_reason(&order, &signed, now, Some(reported))
            .unwrap();
        control = reopened(&dir, control);
        let last = control.ledger().attempts().last().unwrap();
        assert_eq!(last.outcome, Outcome::NotStarted);
        assert_eq!(last.reported_refusal, Some(saved));
        assert!(!control.build_failed(&order.build));
    }
    drop(control);
    let path = dir.join("ledger");
    let good = fs::read_to_string(&path).unwrap();
    assert!(!good.contains("unrecognized"));
    for bad in [
        good.replace(" other\n", " bad-code\n"),
        good.replace(" other\n", " other other\n"),
        good.replace("not-started ", "committed "),
        good.replace("not-started ", "failed "),
    ] {
        assert_ne!(bad, good);
        fs::write(&path, bad).unwrap();
        assert!(matches!(open_released(&path), Err(ControlError::Corrupt)));
    }
}
