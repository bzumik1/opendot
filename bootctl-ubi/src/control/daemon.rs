use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bootctl::approved::{Approved, Package};
use bootctl::confirm::{Confirmer, DeviceKey, SigningKey, VerifyingKey};
use bootctl::identity::{BootId, BuildIdentity, hex};
use bootctl::txn::{
    self, AutoRepair, CommitLink, HealthCheck, LocalHealth, Proof, Refusal, TxnError,
};
use bootctl::uboot_ota::{Flash, Witness};
use bootctl::{BootReason, Order, RecordStore, RunningSystem, Seen, Slot, Snapshot, TrialRequest};

use super::listfile;
use super::loader::Loader;
use super::wire::{Reply, Request, plain};
use crate::UbiError;
use crate::maintenance::Approvals;

const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(60);
const RESTART_LIMIT: Duration = Duration::from_secs(90);
const LOADER_UNDECIDED: &str = "a-uboot-update-is-undecided";

pub trait Disk: RecordStore {
    fn verify(&self, slot: Slot, package: &Package, approvals: Approvals<'_>) -> io::Result<()>;

    fn authorize(
        &mut self,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approvals: Approvals<'_>,
        rollback: bool,
    ) -> io::Result<TrialRequest>;

    fn loaders<'a>(&'a mut self, running: &'a RunningSystem)
    -> io::Result<Option<impl Flash + 'a>>;
}

pub trait World {
    type Disk: Disk;

    fn open(&mut self, seen: &Seen) -> Result<Self::Disk, UbiError>;
    fn health(&mut self, running: &RunningSystem) -> Result<LocalHealth, HealthCheck>;
    fn link(&mut self) -> &mut dyn CommitLink;
    fn now(&mut self) -> Instant;
    fn uptime(&mut self) -> Duration;
    fn restart(&mut self, argument: &'static str) -> io::Result<()>;
    fn reach(&mut self, id: &BootId) -> io::Result<()>;
}

pub fn open_reason(error: &UbiError) -> &'static str {
    match error {
        UbiError::Busy => "busy",
        UbiError::ReadOnly => "store-read-only",
        UbiError::WrongBoard | UbiError::NotTheLab => "wrong-board",
        UbiError::Changed => "store-changed",
        _ => "store-unavailable",
    }
}

fn failed(error: &TxnError) -> Reply {
    let reason = format!("{error:?}");
    if error.outcome_uncertain() {
        Reply::uncertain(&reason)
    } else {
        Reply::refused(&reason)
    }
}

fn unreadable(error: &io::Error) -> Reply {
    let reason = plain(&error.to_string());
    Reply::refused(if reason.is_empty() {
        "unknown"
    } else {
        &reason
    })
}

struct Held<D> {
    _store: D,
    argument: &'static str,
    again: Instant,
}

pub struct Daemon<W: World> {
    pub(super) world: W,
    pub(super) running: RunningSystem,
    pub(super) approver: VerifyingKey,
    pub(super) loader: Loader,
    key: SigningKey,
    confirmer: Confirmer,
    list: PathBuf,
    settled: bool,
    repair_failed: bool,
    auto_repair: AutoRepair,
    committed: bool,
    commit_tried: bool,
    trial_settled: bool,
    held: Option<Held<W::Disk>>,
    retry: Option<(Instant, Duration)>,
}

impl<W: World> Daemon<W> {
    pub fn new(
        world: W,
        running: RunningSystem,
        key: SigningKey,
        approver: VerifyingKey,
        controller: VerifyingKey,
        list: PathBuf,
    ) -> Self {
        Daemon {
            world,
            running,
            confirmer: Confirmer::new(key.clone(), controller),
            loader: Loader::new(Witness::new(key.clone(), controller)),
            key,
            approver,
            list,
            settled: false,
            repair_failed: false,
            auto_repair: AutoRepair::default(),
            committed: false,
            commit_tried: false,
            trial_settled: false,
            held: None,
            retry: None,
        }
    }

    pub fn restarting(&self) -> bool {
        self.held.is_some()
    }

    fn approvals(&self) -> Approvals<'_> {
        Approvals {
            approver: &self.approver,
            list: &self.list,
        }
    }

    fn open(&mut self) -> Result<W::Disk, Reply> {
        self.world
            .open(self.auto_repair.seen())
            .map_err(|e| Reply::refused(open_reason(&e)))
    }

    fn trial_boot(&self) -> bool {
        self.running.boot().reason == BootReason::Trial
    }

    pub(crate) fn pending(&self) -> bool {
        (!self.settled && !self.repair_failed)
            || (self.committed && self.trial_boot() && !self.trial_settled)
            || self.loader.pending(false)
    }

    pub(super) fn settled_store(&mut self) -> Result<W::Disk, Reply> {
        let mut store = self.open()?;
        self.settle(&mut store);
        if self.loader_restart() {
            let _ = self.restart(store, "normal");
            return Err(Reply::refused("restarting"));
        }
        Ok(store)
    }

    fn repair(&mut self, store: &mut W::Disk) {
        if self.settled || self.repair_failed {
            return;
        }
        let boot = *self.running.boot();
        let now = self.world.now();
        let result = if self.trial_boot() {
            txn::repair_trial(store, &self.running)
        } else {
            self.auto_repair.repair(store, &boot, now)
        };
        match result {
            Ok(_) => {
                let snap = Snapshot::load(store);
                self.settled = snap.fully_readable();
                self.committed =
                    snap.consistent() && snap.newest().is_some_and(|r| r.active == boot.slot);
            }
            Err(e) => {
                self.repair_failed = e.outcome_uncertain();
                if self.repair_failed {
                    self.settled = false;
                }
            }
        }
    }

    fn settle_trial(&mut self, store: &mut W::Disk) {
        if !self.committed || !self.trial_boot() || self.trial_settled {
            return;
        }
        match txn::settle_trial(store, &self.running, self.world.link()) {
            Ok(done) => self.trial_settled = done.settled.is_ok(),
            Err(e) => {
                if e.outcome_uncertain() {
                    self.settled = false;
                }
            }
        }
    }

    fn settle(&mut self, store: &mut W::Disk) {
        self.repair(store);
        self.settle_trial(store);
        let overdue = self.trial_overdue();
        self.settle_loader(store, overdue);
    }

    pub fn tick(&mut self) {
        let now = self.world.now();
        if let Some(held) = &mut self.held {
            if now >= held.again {
                held.again = now + RESTART_LIMIT;
                let _ = self.world.restart(held.argument);
            }
            return;
        }
        if !self.pending() && !self.trial_overdue() {
            return;
        }
        let delay = match self.retry {
            Some((at, _)) if now < at => return,
            Some((_, delay)) => (delay * 2).min(LAST_RETRY),
            None => FIRST_RETRY,
        };
        self.retry = Some((now + delay, delay));
        if self.settled_store().is_ok() && !self.pending() && !self.trial_overdue() {
            self.retry = None;
        }
    }

    pub fn handle(&mut self, request: Request, payload: &[u8]) -> Reply {
        if self.held.is_some() {
            return Reply::refused("restarting");
        }
        match request {
            Request::Reach(id) => self.reach(&id),
            Request::Statement(nonce) => self.statement(nonce),
            Request::Confirm(signature) => self.confirm(&signature),
            Request::Approve(length) => self.approve(length, payload),
            Request::Retained { from, slot, build } => self.retained(&from, slot, &build),
            Request::Try {
                from,
                slot,
                seq,
                build,
                rollback,
            } => self.trial(&from, slot, seq, build, rollback),
            Request::Reboot(from) => self.reboot(&from),
            Request::LoaderStatement(nonce) => self.loader_statement(nonce),
            Request::LoaderTry {
                from,
                slot,
                manifest,
            } => self.loader_trial(&from, slot, &manifest),
            Request::LoaderConfirm(signature) => self.loader_confirm(&signature),
        }
    }

    pub(super) fn same_boot(&self, from: &BootId) -> Result<(), Reply> {
        if from == self.running.boot_id() {
            Ok(())
        } else {
            Err(Reply::refused("another-boot"))
        }
    }

    fn reach(&mut self, id: &BootId) -> Reply {
        match self.world.reach(id) {
            Ok(()) => Reply::Ok(hex(id)),
            Err(_) => Reply::refused("unreachable"),
        }
    }

    fn statement(&mut self, nonce: [u8; 32]) -> Reply {
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        let snap = Snapshot::load(&mut store);
        let now = self.world.now();
        match self.confirmer.statement(&self.running, &snap, nonce, now) {
            Ok(statement) => Reply::Ok(hex(&statement)),
            Err(e) => Reply::refused(&format!("{e:?}")),
        }
    }

    fn confirm(&mut self, signature: &[u8; 64]) -> Reply {
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        let now = self.world.now();
        let remote = match self.confirmer.accept(signature, now) {
            Ok(remote) => remote,
            Err(e) => return Reply::refused(&format!("{e:?}")),
        };
        if self.commit_tried {
            return Reply::refused("commit-already-tried");
        }
        let health = match self.world.health(&self.running) {
            Ok(health) => health,
            Err(e) => return Reply::refused(&format!("{e:?}")),
        };
        let proof = Proof { health, remote };
        let result = txn::commit_trial(&mut store, &self.running, &proof, self.world.link(), 0);
        self.commit_tried = !matches!(result, Err(TxnError::Refused(_)));
        match result {
            Ok(done) => {
                self.committed = true;
                self.trial_settled = done.settled.is_ok();
                Reply::ok()
            }
            Err(e) => {
                if e.outcome_uncertain() {
                    self.settled = false;
                }
                failed(&e)
            }
        }
    }

    fn approve(&mut self, length: usize, list: &[u8]) -> Reply {
        match self.approval(length, list) {
            Ok(sequence) => Reply::Ok(sequence.to_string()),
            Err(reply) => reply,
        }
    }

    fn approval(&mut self, length: usize, list: &[u8]) -> Result<u64, Reply> {
        let refuse = |reason: &str| Reply::refused(reason);
        if list.len() != length {
            return Err(refuse("approval-interrupted"));
        }
        let offered =
            Approved::open(&self.approver, list).map_err(|e| refuse(&format!("approval-{e}")))?;
        let not_stored = |_| refuse("approval-not-stored");
        let held = match self.approvals().authorize() {
            Ok(held) => Some(held),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                None
            }
            Err(_) => return Err(refuse("approval-list-unreadable")),
        };
        if let Some((stored, held)) = &held {
            if offered.sequence < held.sequence {
                return Err(refuse("approval-older"));
            }
            if offered.sequence == held.sequence {
                if stored != list {
                    return Err(refuse("approval-conflicts"));
                }
                listfile::sync_parent(&self.list).map_err(not_stored)?;
                return Ok(held.sequence);
            }
        }
        let build = *self.running.build();
        if offered
            .builds
            .by_fit(&build.fit_sha256)
            .is_none_or(|p| p.identity != build)
        {
            return Err(refuse("approval-drops-the-running-build"));
        }
        if let Some((_, held)) = &held
            && held
                .builds
                .iter()
                .any(|b| !offered.builds.holds(&b.package))
        {
            self.keeps_retained(held, &offered)?;
        }
        let new = listfile::stage(&self.list, list).map_err(not_stored)?;
        listfile::publish(&new, &self.list).map_err(not_stored)?;
        Ok(offered.sequence)
    }

    fn keeps_retained(&mut self, held: &Approved, offered: &Approved) -> Result<(), Reply> {
        let unknown = || Reply::refused("approval-retained-unknown");
        if self.trial_boot() && !self.committed {
            return Err(Reply::refused("approval-in-a-trial"));
        }
        let mut store = self.open()?;
        let snap = Snapshot::load(&mut store);
        if !snap.consistent() {
            return Err(unknown());
        }
        let other = self.running.boot().slot.other();
        let wanted = match snap.newest() {
            None => None,
            Some(record) if record.is_bootable(other) => {
                Some(record.build_id[usize::from(other.index())])
            }
            Some(_) => return Ok(()),
        };
        let mut found = Vec::new();
        for build in held.builds.iter() {
            let package = &build.package;
            if wanted.is_some_and(|id| package.identity.system.build_id() != id) {
                continue;
            }
            if store.verify(other, package, self.approvals()).is_ok() {
                found.push(*package);
            }
        }
        if found.is_empty() {
            return Err(unknown());
        }
        if found.iter().any(|p| !offered.builds.holds(p)) {
            return Err(Reply::refused("approval-drops-the-retained-build"));
        }
        Ok(())
    }

    fn retained(&mut self, from: &BootId, slot: Slot, build: &BuildIdentity) -> Reply {
        if let Err(reply) = self.same_boot(from) {
            return reply;
        }
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        if self.loader_undecided(&mut store) {
            return Reply::refused(LOADER_UNDECIDED);
        }
        let boot = *self.running.boot();
        if slot == boot.slot {
            return failed(&TxnError::Refused(Refusal::TargetIsRunning));
        }
        if boot.trial {
            return failed(&TxnError::Refused(Refusal::TrialBoot));
        }
        let package = match self.approvals().authorize() {
            Ok((_, approved)) => approved
                .builds
                .by_fit(&build.fit_sha256)
                .filter(|p| p.identity == *build)
                .copied(),
            Err(_) => None,
        };
        let held = Reply::refused("the-slot-holds-another-build");
        let Some(package) = package else {
            return held;
        };
        if store.verify(slot, &package, self.approvals()).is_err() {
            return held;
        }
        match txn::authorize_trial(&mut store, &boot, slot, build) {
            Ok(request) => Reply::Ok(request.seq().to_string()),
            Err(e) => failed(&e),
        }
    }

    fn trial(
        &mut self,
        from: &BootId,
        slot: Slot,
        seq: u32,
        build: BuildIdentity,
        rollback: bool,
    ) -> Reply {
        if let Err(reply) = self.same_boot(from) {
            return reply;
        }
        let mut store = match self.settled_store() {
            Ok(store) => store,
            Err(reply) => return reply,
        };
        if self.loader_undecided(&mut store) {
            return Reply::refused(LOADER_UNDECIDED);
        }
        let device = self.key.verifying_key().to_bytes();
        let order = Order {
            device,
            from_boot: *from,
            slot,
            seq,
            build,
        };
        let approvals = Approvals {
            approver: &self.approver,
            list: &self.list,
        };
        let request = match store.authorize(&device, &self.running, &order, approvals, rollback) {
            Ok(request) => request,
            Err(e) => return unreadable(&e),
        };
        self.restart(store, request.reboot_argument())
    }

    fn reboot(&mut self, from: &BootId) -> Reply {
        if let Err(reply) = self.same_boot(from) {
            return reply;
        }
        match self.open() {
            Ok(store) => self.restart(store, "normal"),
            Err(reply) => reply,
        }
    }

    fn restart(&mut self, store: W::Disk, argument: &'static str) -> Reply {
        match self.world.restart(argument) {
            Ok(()) => {
                self.hold(store, argument);
                Reply::ok()
            }
            Err(_) => Reply::uncertain("restart-not-started"),
        }
    }

    pub(super) fn hold(&mut self, store: W::Disk, argument: &'static str) {
        self.held = Some(Held {
            _store: store,
            argument,
            again: self.world.now() + RESTART_LIMIT,
        });
    }
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod loader_tests;

#[cfg(test)]
mod tests {
    use super::loader_tests::{Board, Chip};
    use super::*;
    use bootctl::Record;
    use bootctl::approved::{Builds, body, signed_message, with_signature};
    use bootctl::identity::SystemId;
    use bootctl::mem::{Fault, MemStore};
    use bootctl::record::{FLAG_SLOT_A_BOOTABLE, FLAG_SLOT_B_BOOTABLE};
    use bootctl::supervisor::{Moment, SupervisorCheck, SupervisorLink};
    use ed25519_dalek::Signer;
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::rc::Rc;

    pub(super) const ID: BootId = [7; 16];

    type Verified = Rc<RefCell<Vec<(Slot, [u8; 32])>>>;

    fn identity(n: u8) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: [n; 32],
            system: SystemId {
                sha256: [n; 32],
                bytes: 4096,
            },
        }
    }

    fn running(reason: &str) -> RunningSystem {
        let id = "07070707-0707-0707-0707-070707070707";
        let trial = u32::from(reason == "trial").to_be_bytes();
        let reason = format!("{reason}\0");
        let seq = 5u32.to_be_bytes();
        let fail = 0u32.to_be_bytes();
        let fit = [1u8; 32];
        RunningSystem::from_parts(
            |name| match name {
                "opendot,slot" => Some(b"a\0".as_slice()),
                "opendot,boot-reason" => Some(reason.as_bytes()),
                "opendot,trial" => Some(&trial),
                "opendot,fail-count" => Some(&fail),
                "opendot,record-seq" => Some(&seq),
                "opendot,fit-sha256" => Some(&fit),
                _ => None,
            },
            id,
            &format!(
                "format 1\nboot-id {id}\nslot a\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
                hex(&[1; 32])
            ),
        )
        .unwrap()
    }

    fn record() -> Vec<u8> {
        Record {
            seq: 5,
            active: Slot::A,
            flags: FLAG_SLOT_A_BOOTABLE | FLAG_SLOT_B_BOOTABLE,
            max_fail: 3,
            commit_time: 0,
            build_id: [identity(1).system.build_id(), identity(2).system.build_id()],
        }
        .encode()
        .unwrap()
    }

    pub(super) struct Disc {
        board: Option<Rc<RefCell<Board>>>,
        store: Rc<RefCell<MemStore>>,
        seen: Seen,
        verified: Verified,
        slot_b: u8,
    }

    impl RecordStore for Disc {
        fn read(&mut self, lnum: usize) -> Result<Vec<u8>, bootctl::IoError> {
            let read = self.store.borrow_mut().read(lnum);
            self.seen.note(lnum, &read);
            read
        }

        fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), bootctl::IoError> {
            self.store.borrow_mut().change(lnum, data)
        }
    }

    impl Disk for Disc {
        fn verify(&self, slot: Slot, package: &Package, _: Approvals<'_>) -> io::Result<()> {
            let fit = package.identity.fit_sha256;
            self.verified.borrow_mut().push((slot, fit));
            if slot == Slot::B && fit == [self.slot_b; 32] {
                Ok(())
            } else {
                Err(io::Error::other("no"))
            }
        }

        fn authorize(
            &mut self,
            device: &DeviceKey,
            running: &RunningSystem,
            order: &Order,
            _: Approvals<'_>,
            rollback: bool,
        ) -> io::Result<TrialRequest> {
            if rollback
                || order.seq != 5
                || device != &order.device
                || running.boot_id() != &order.from_boot
            {
                return Err(io::Error::other("refused"));
            }
            txn::authorize_trial(self, running.boot(), order.slot, &order.build)
                .map_err(|_| io::Error::other("refused"))
        }

        fn loaders<'a>(&'a mut self, _: &'a RunningSystem) -> io::Result<Option<impl Flash + 'a>> {
            Ok(self.board.clone().map(Chip))
        }
    }

    #[derive(Default)]
    struct Quiet {
        healthy: bool,
        settles: bool,
        asked: String,
    }

    impl SupervisorLink for Quiet {
        fn now(&mut self) -> Result<Moment, SupervisorCheck> {
            if !self.settles {
                return Err(SupervisorCheck::NoClock);
            }
            Ok(Moment {
                monotonic: Instant::now(),
                uptime: Duration::from_secs(201),
            })
        }

        fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
            request.clone_into(&mut self.asked);
            Ok(())
        }

        fn answer(&mut self, _: Duration) -> Result<String, SupervisorCheck> {
            let nonce = self
                .asked
                .strip_prefix("committed ")
                .ok_or(SupervisorCheck::NoReply)?;
            Ok(format!(
                "reply {nonce}\nformat 2\nboot-id 07070707-0707-0707-0707-070707070707\nslot a\n\
                 trial 1\nchecked 201.00\nalive 1\nnetwork 1\nfeed 1\nkeepalive ok\n\
                 keepalive-failures 0\nfed 201.00\ndeadline 300\nconfirmed 26.10\n\
                 commit-deadline 900\ncommitted 201.00\nexpired 0\nend\n"
            ))
        }
    }

    impl CommitLink for Quiet {
        fn check_local(&mut self, _: &RunningSystem) -> Result<(), HealthCheck> {
            if self.healthy {
                Ok(())
            } else {
                Err(HealthCheck::Unavailable)
            }
        }
    }

    #[derive(Default)]
    pub(super) struct Log {
        opens: Cell<u32>,
        busy: Cell<bool>,
        pub(super) restarts: RefCell<Vec<&'static str>>,
        pub(super) no_restart: Cell<bool>,
        pub(super) ahead: Cell<Duration>,
        pub(super) uptime: Cell<Duration>,
        reaches: Cell<u32>,
    }

    pub(super) struct Fake {
        board: Option<Rc<RefCell<Board>>>,
        log: Rc<Log>,
        store: Rc<RefCell<MemStore>>,
        verified: Verified,
        link: Quiet,
    }

    impl World for Fake {
        type Disk = Disc;

        fn open(&mut self, seen: &Seen) -> Result<Disc, UbiError> {
            self.log.opens.set(self.log.opens.get() + 1);
            if self.log.busy.get() {
                return Err(UbiError::Busy);
            }
            Ok(Disc {
                store: self.store.clone(),
                seen: seen.clone(),
                verified: self.verified.clone(),
                slot_b: 2,
                board: self.board.clone(),
            })
        }

        fn health(&mut self, _: &RunningSystem) -> Result<LocalHealth, HealthCheck> {
            Err(HealthCheck::Unavailable)
        }

        fn link(&mut self) -> &mut dyn CommitLink {
            &mut self.link
        }

        fn now(&mut self) -> Instant {
            Instant::now() + self.log.ahead.get()
        }

        fn uptime(&mut self) -> Duration {
            self.log.uptime.get()
        }

        fn restart(&mut self, argument: &'static str) -> io::Result<()> {
            if self.log.no_restart.get() {
                return Err(io::Error::other("no"));
            }
            self.log.restarts.borrow_mut().push(argument);
            Ok(())
        }

        fn reach(&mut self, _: &BootId) -> io::Result<()> {
            self.log.reaches.set(self.log.reaches.get() + 1);
            Ok(())
        }
    }

    pub(super) struct Bench {
        pub(super) daemon: Daemon<Fake>,
        pub(super) log: Rc<Log>,
        store: Rc<RefCell<MemStore>>,
        verified: Verified,
        dir: std::path::PathBuf,
    }

    pub(super) fn approver() -> SigningKey {
        SigningKey::from_bytes(&[3; 32])
    }

    pub(super) fn controller() -> SigningKey {
        SigningKey::from_bytes(&[0xc0; 32])
    }

    pub(super) fn device() -> SigningKey {
        SigningKey::from_bytes(&[9; 32])
    }

    pub(super) fn list(sequence: u64, versions: &[u8]) -> Vec<u8> {
        let mut builds = Builds::default();
        for n in versions {
            builds
                .add(&[
                    &format!("v{n}"),
                    "4096",
                    &hex(&[*n; 32]),
                    "4096",
                    &hex(&[*n; 32]),
                ])
                .unwrap();
        }
        let text = body(sequence, &builds);
        with_signature(&text, &approver().sign(&signed_message(&text)).to_bytes())
    }

    fn bench(name: &str, reason: &str, held: Option<Vec<u8>>) -> Bench {
        with_loaders(name, reason, held, None)
    }

    pub(super) fn with_loaders(
        name: &str,
        reason: &str,
        held: Option<Vec<u8>>,
        board: Option<Rc<RefCell<Board>>>,
    ) -> Bench {
        let dir = std::env::temp_dir().join(format!("daemon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("approved");
        if let Some(held) = held {
            fs::write(&path, held).unwrap();
        }
        let raw = record();
        let store = Rc::new(RefCell::new(MemStore::with_copies(raw.clone(), raw)));
        let verified: Verified = Rc::default();
        let log = Rc::<Log>::default();
        let world = Fake {
            log: log.clone(),
            store: store.clone(),
            verified: verified.clone(),
            link: Quiet {
                healthy: board.is_some(),
                ..Quiet::default()
            },
            board,
        };
        let daemon = Daemon::new(
            world,
            running(reason),
            device(),
            approver().verifying_key(),
            controller().verifying_key(),
            path,
        );
        Bench {
            daemon,
            log,
            store,
            verified,
            dir,
        }
    }

    impl Bench {
        pub(super) fn ask(&mut self, request: Request, payload: &[u8]) -> String {
            self.daemon.handle(request, payload).line()
        }

        fn stored(&self) -> Vec<u8> {
            fs::read(self.dir.join("approved")).unwrap()
        }

        fn changes(&self) -> usize {
            use bootctl::mem::OpKind;
            self.store
                .borrow()
                .log
                .iter()
                .filter(|op| op.kind != OpKind::Read)
                .count()
        }
    }

    fn approve(bench: &mut Bench, list: &[u8]) -> String {
        bench.ask(Request::Approve(list.len()), list)
    }

    pub(super) fn trial(slot: Slot, seq: u32, n: u8, rollback: bool) -> Request {
        Request::Try {
            from: ID,
            slot,
            seq,
            build: identity(n),
            rollback,
        }
    }

    #[test]
    fn approvals_follow_the_model_rules() {
        let mut b = bench("approve", "normal", Some(list(5, &[1, 2])));
        let held = b.stored();
        assert_eq!(
            approve(&mut b, &list(4, &[1, 2])),
            "refused approval-older\n"
        );
        assert_eq!(
            approve(&mut b, &list(5, &[1])),
            "refused approval-conflicts\n"
        );
        assert_eq!(approve(&mut b, &held), "ok 5\n");
        assert_eq!(
            approve(&mut b, &list(6, &[2])),
            "refused approval-drops-the-running-build\n"
        );
        assert_eq!(approve(&mut b, b"junk"), "refused approval-not-signed\n");
        let mut forged = list(6, &[1, 2]);
        let last = forged.len() - 3;
        forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
        assert!(approve(&mut b, &forged).starts_with("refused approval-"));
        assert_eq!(
            b.ask(Request::Approve(3), b"ab"),
            "refused approval-interrupted\n"
        );
        assert_eq!(b.stored(), held);
        assert_eq!(b.log.opens.get(), 0);
        let more = list(6, &[1, 2, 3]);
        assert_eq!(approve(&mut b, &more), "ok 6\n");
        assert_eq!(b.stored(), more);
        assert!(!b.dir.join("approved.new").exists());
        assert_eq!(b.log.opens.get(), 0);
        assert_eq!(
            fs::metadata(b.dir.join("approved"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn dropping_a_build_requires_the_retained_one_to_stay() {
        let mut b = bench("drops", "normal", Some(list(5, &[1, 2, 3])));
        assert_eq!(
            approve(&mut b, &list(6, &[1, 3])),
            "refused approval-drops-the-retained-build\n"
        );
        assert!(b.verified.borrow().iter().all(|(slot, _)| *slot == Slot::B));
        assert_eq!(approve(&mut b, &list(6, &[1, 2])), "ok 6\n");
        assert_eq!(b.log.opens.get(), 2);
        let mut b = bench("unknown", "normal", Some(list(5, &[1, 3])));
        assert_eq!(
            approve(&mut b, &list(6, &[1])),
            "refused approval-retained-unknown\n"
        );
        b.store.borrow_mut().lebs[0][3] ^= 1;
        let mut b2 = bench("torn", "normal", Some(list(5, &[1, 2])));
        b2.store.borrow_mut().lebs[0][3] ^= 1;
        assert_eq!(
            approve(&mut b2, &list(6, &[1])),
            "refused approval-retained-unknown\n"
        );
        let mut busy = bench("busy", "normal", Some(list(5, &[1, 2])));
        busy.log.busy.set(true);
        assert_eq!(approve(&mut busy, &list(6, &[1])), "refused busy\n");
        assert_eq!(busy.stored(), list(5, &[1, 2]));
        let mut none = bench("nolist", "normal", None);
        assert_eq!(approve(&mut none, &list(1, &[1])), "ok 1\n");
        assert_eq!(none.stored(), list(1, &[1]));
    }

    #[test]
    fn the_first_list_after_a_boot_needs_the_approver_and_the_running_build() {
        let mut b = bench("first", "normal", None);
        assert_eq!(approve(&mut b, b"junk"), "refused approval-not-signed\n");
        let mut forged = list(4, &[1, 2]);
        let last = forged.len() - 3;
        forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
        assert!(approve(&mut b, &forged).starts_with("refused approval-"));
        assert_eq!(
            approve(&mut b, &list(4, &[2])),
            "refused approval-drops-the-running-build\n"
        );
        assert!(!b.dir.join("approved").exists());
        assert_eq!(approve(&mut b, &list(4, &[1, 2])), "ok 4\n");
        assert_eq!(b.stored(), list(4, &[1, 2]));
        assert_eq!(
            approve(&mut b, &list(3, &[1, 2])),
            "refused approval-older\n"
        );
        assert_eq!(b.log.opens.get(), 0);
        let mut damaged = bench("damaged", "normal", Some(b"junk".to_vec()));
        assert_eq!(approve(&mut damaged, &list(4, &[1, 2])), "ok 4\n");
        assert_eq!(damaged.stored(), list(4, &[1, 2]));
        let mut absent = bench("directory", "normal", None);
        fs::create_dir(absent.dir.join("approved")).unwrap();
        assert_eq!(
            approve(&mut absent, &list(4, &[1, 2])),
            "refused approval-not-stored\n"
        );
    }

    #[test]
    fn a_restart_that_does_not_happen_is_ordered_again() {
        let mut b = bench("again", "normal", Some(list(5, &[1, 2])));
        assert_eq!(b.ask(trial(Slot::B, 5, 2, false), &[]), "ok\n");
        b.log.ahead.set(RESTART_LIMIT - Duration::from_secs(5));
        b.daemon.tick();
        assert_eq!(*b.log.restarts.borrow(), ["try-b"]);
        b.log.ahead.set(RESTART_LIMIT + Duration::from_secs(1));
        b.daemon.tick();
        b.daemon.tick();
        assert_eq!(*b.log.restarts.borrow(), ["try-b", "try-b"]);
        assert!(b.daemon.restarting());
        b.log.no_restart.set(true);
        b.log.ahead.set(RESTART_LIMIT * 3);
        b.daemon.tick();
        assert!(b.daemon.restarting());
        b.log.no_restart.set(false);
        b.log.ahead.set(RESTART_LIMIT * 5);
        b.daemon.tick();
        assert_eq!(b.log.restarts.borrow().len(), 3);
    }

    #[test]
    fn an_unconfirmed_trial_spends_no_time_on_slot_checks() {
        let mut b = bench("intrial", "trial", Some(list(5, &[1, 2, 3])));
        assert_eq!(
            approve(&mut b, &list(6, &[1, 2])),
            "refused approval-in-a-trial\n"
        );
        assert_eq!(b.stored(), list(5, &[1, 2, 3]));
        assert_eq!(approve(&mut b, &list(6, &[1, 2, 3])), "ok 6\n");
        assert!(b.verified.borrow().is_empty());
    }

    #[test]
    fn the_record_is_settled_once_and_a_busy_cache_is_reported() {
        let mut b = bench("settle", "normal", Some(list(5, &[1, 2])));
        let nonce = [5; 32];
        let first = b.ask(Request::Statement(nonce), &[]);
        assert!(first.starts_with("ok ") && first.len() > 600, "{first}");
        assert_eq!(b.log.opens.get(), 1);
        b.ask(Request::Statement(nonce), &[]);
        b.daemon.tick();
        assert_eq!(b.log.opens.get(), 2);
        assert_eq!(b.changes(), 0);
        assert!(!b.daemon.pending());
        b.log.busy.set(true);
        for request in [
            Request::Statement(nonce),
            Request::Confirm([0; 64]),
            Request::Reboot(ID),
            trial(Slot::B, 5, 2, false),
            Request::Retained {
                from: ID,
                slot: Slot::B,
                build: identity(2),
            },
        ] {
            assert_eq!(b.ask(request, &[]), "refused busy\n");
        }
        assert!(b.log.restarts.borrow().is_empty());
        b.daemon.tick();
        assert_eq!(b.ask(Request::Reach(ID), &[]), format!("ok {}\n", hex(&ID)));
    }

    #[test]
    fn a_restarted_daemon_settles_a_committed_trial_with_unknown_flags() {
        let mut b = bench("settle-flags", "trial", Some(list(5, &[1, 2])));
        let mut raw = record();
        raw[8..12].copy_from_slice(&6u32.to_le_bytes());
        raw[13] |= 8;
        let crc = bootctl::crc::crc32(&raw[..60]);
        raw[60..64].copy_from_slice(&crc.to_le_bytes());
        b.store.borrow_mut().lebs = [raw.clone(), raw.clone()];
        b.daemon.world.link.settles = true;
        b.daemon.tick();
        assert!(b.daemon.world.link.asked.starts_with("committed "));
        assert!(b.daemon.trial_settled);
        assert!(!b.daemon.pending());
        assert_eq!(b.changes(), 0);
        assert_eq!(b.store.borrow().lebs, [raw.clone(), raw]);
    }

    fn older_copy_with_unknown_flags() -> Vec<u8> {
        let mut raw = record();
        raw[8..12].copy_from_slice(&4u32.to_le_bytes());
        raw[13] |= 8;
        let crc = bootctl::crc::crc32(&raw[..60]);
        raw[60..64].copy_from_slice(&crc.to_le_bytes());
        raw
    }

    impl Bench {
        fn tick_at(&mut self, seconds: u64, unreadable: Option<u64>) {
            self.tick_with(seconds, unreadable.map(|lnum| (lnum, Fault::ReadFails)));
        }

        fn tick_with(&mut self, seconds: u64, fault: Option<(u64, Fault)>) {
            self.log.ahead.set(Duration::from_secs(seconds));
            if let Some((read, fault)) = fault {
                let mut store = self.store.borrow_mut();
                let next = store.ops() + read;
                store.inject(next, fault);
            }
            let before = self.log.opens.get();
            self.daemon.tick();
            assert_eq!(self.log.opens.get(), before + 1);
        }
    }

    #[test]
    fn a_failed_read_in_a_retry_does_not_undo_a_refused_repair() {
        let mut b = bench("refused-stays", "normal", Some(list(5, &[1, 2])));
        let lebs = [record(), older_copy_with_unknown_flags()];
        b.store.borrow_mut().lebs = lebs.clone();
        b.tick_at(0, None);
        for seconds in [100, 200, 300, 400, 500, 600] {
            b.tick_at(seconds, Some(1));
            assert!(b.daemon.pending());
        }
        assert_eq!(b.changes(), 0);
        assert_eq!(b.store.borrow().lebs, lebs);
    }

    #[test]
    fn one_failed_read_in_the_first_pass_does_not_start_a_repair() {
        let mut b = bench("one-read", "normal", Some(list(5, &[1, 2])));
        let lebs = [record(), older_copy_with_unknown_flags()];
        b.store.borrow_mut().lebs = lebs.clone();
        b.tick_at(0, Some(1));
        b.tick_at(100, Some(1));
        b.tick_at(200, None);
        for seconds in [300, 400, 500, 600] {
            b.tick_at(seconds, Some(1));
        }
        assert!(b.daemon.pending());
        assert_eq!(b.changes(), 0);
        assert_eq!(b.store.borrow().lebs, lebs);
    }

    #[test]
    fn flags_read_while_the_other_copy_failed_are_not_overwritten() {
        let mut flagged = record();
        flagged[13] |= 8;
        let crc = bootctl::crc::crc32(&flagged[..60]);
        flagged[60..64].copy_from_slice(&crc.to_le_bytes());
        let mut b = bench("flags-seen", "normal", Some(list(5, &[1, 2])));
        let lebs = [flagged, record()];
        b.store.borrow_mut().lebs = lebs.clone();
        b.tick_at(0, Some(1));
        for seconds in [5, 15, 35, 75, 135] {
            b.tick_at(seconds, Some(0));
            assert!(b.daemon.pending());
        }
        assert_eq!(b.changes(), 0);
        assert_eq!(b.store.borrow().lebs, lebs);
    }

    #[test]
    fn a_passing_bad_checksum_does_not_undo_a_refused_repair() {
        let mut b = bench("bad-checksum", "normal", Some(list(5, &[1, 2])));
        let lebs = [record(), older_copy_with_unknown_flags()];
        b.store.borrow_mut().lebs = lebs.clone();
        let bad = Fault::ReadCorrupt { offset: 20, xor: 1 };
        b.tick_with(0, Some((1, bad)));
        b.tick_at(5, None);
        for seconds in [15, 35, 75, 135] {
            b.tick_with(seconds, Some((1, bad)));
            assert!(b.daemon.pending());
        }
        assert_eq!(b.changes(), 0);
        assert_eq!(b.store.borrow().lebs, lebs);
    }

    #[test]
    fn flags_read_by_another_request_are_not_overwritten() {
        let requests: [(&str, fn(&mut Bench) -> String, u64, &str); 3] = [
            (
                "approve",
                |b| {
                    let offered = list(6, &[1]);
                    b.ask(Request::Approve(offered.len()), &offered)
                },
                0,
                "refused approval-retained-unknown\n",
            ),
            (
                "statement",
                |b| b.ask(Request::Statement([1; 32]), &[]),
                2,
                "ok ",
            ),
            (
                "try",
                |b| {
                    let from = *b.daemon.running.boot_id();
                    let request = Request::Try {
                        from,
                        slot: Slot::B,
                        seq: 5,
                        build: identity(2),
                        rollback: false,
                    };
                    b.ask(request, &[])
                },
                2,
                "refused refused\n",
            ),
        ];
        for (name, request, reads, answer) in requests {
            let mut b = bench(&format!("flags-{name}"), "normal", Some(list(5, &[1, 2])));
            let lebs = [record(), older_copy_with_unknown_flags()];
            b.store.borrow_mut().lebs = lebs.clone();
            b.tick_at(0, Some(1));
            b.log.ahead.set(Duration::from_secs(2));
            if reads > 0 {
                let mut store = b.store.borrow_mut();
                let next = store.ops() + 1;
                store.inject(next, Fault::ReadFails);
            }
            let before = b.store.borrow().ops();
            let reply = request(&mut b);
            assert_eq!(
                b.store.borrow().ops(),
                before + reads + 2,
                "{name}: {reply}"
            );
            assert!(reply.starts_with(answer), "{name}: {reply}");
            b.tick_with(5, Some((1, Fault::ReadCorrupt { offset: 20, xor: 1 })));
            for seconds in [15, 35, 75, 135] {
                b.tick_at(seconds, Some(1));
                assert!(b.daemon.pending());
            }
            assert_eq!(b.changes(), 0, "{name}");
            assert_eq!(b.store.borrow().lebs, lebs, "{name}");
        }
    }

    #[test]
    fn a_copy_that_stays_unreadable_is_repaired_in_the_third_pass() {
        for lnum in 0..2 {
            let name = format!("unreadable-{lnum}");
            let mut b = bench(&name, "normal", Some(list(5, &[1, 2])));
            b.store.borrow_mut().lebs[lnum] = vec![0; bootctl::record::LEB_SIZE];
            for seconds in [0, 5] {
                b.tick_at(seconds, Some(lnum as u64));
                assert!(b.daemon.pending());
                assert_eq!(b.changes(), 0);
            }
            b.tick_at(15, Some(lnum as u64));
            assert!(!b.daemon.pending());
            assert_eq!(b.store.borrow().lebs, [record(), record()]);
        }
    }

    #[test]
    fn a_failed_read_after_the_repair_does_not_hide_a_commit() {
        for lnum in 0..2 {
            let name = format!("hidden-commit-{lnum}");
            let mut b = bench(&name, "trial", Some(list(5, &[1, 2])));
            let mut raw = record();
            raw[8..12].copy_from_slice(&6u32.to_le_bytes());
            let crc = bootctl::crc::crc32(&raw[..60]);
            raw[60..64].copy_from_slice(&crc.to_le_bytes());
            b.store.borrow_mut().lebs = [raw.clone(), raw.clone()];
            b.daemon.world.link.settles = true;
            b.tick_at(0, Some(2 + lnum));
            assert!(b.daemon.pending());
            b.tick_at(5, None);
            assert!(b.daemon.trial_settled);
            assert!(!b.daemon.pending());
            assert_eq!(b.changes(), 0);
        }
    }

    #[test]
    fn a_pending_settle_is_retried_with_a_backoff() {
        let mut b = bench("retry", "normal", Some(list(5, &[1, 2])));
        b.log.busy.set(true);
        b.daemon.tick();
        b.daemon.tick();
        assert_eq!(b.log.opens.get(), 1);
        b.log.busy.set(false);
        b.daemon.tick();
        assert_eq!(b.log.opens.get(), 1);
        b.daemon.retry = Some((Instant::now() - Duration::from_secs(1), FIRST_RETRY));
        b.daemon.tick();
        assert_eq!(b.log.opens.get(), 2);
        assert!(!b.daemon.pending());
        assert!(b.daemon.retry.is_none());
    }

    #[test]
    fn a_trial_starts_the_restart_and_then_everything_waits() {
        let mut b = bench("try", "normal", Some(list(5, &[1, 2])));
        assert_eq!(b.ask(trial(Slot::B, 5, 2, false), &[]), "ok\n");
        assert_eq!(*b.log.restarts.borrow(), ["try-b"]);
        assert!(b.daemon.restarting());
        let opens = b.log.opens.get();
        for request in [
            Request::Statement([1; 32]),
            Request::Reach(ID),
            Request::Reboot(ID),
            Request::Confirm([0; 64]),
            trial(Slot::B, 5, 2, false),
        ] {
            assert_eq!(b.ask(request, &[]), "refused restarting\n");
        }
        assert_eq!(approve(&mut b, &list(6, &[1, 2])), "refused restarting\n");
        b.daemon.tick();
        assert_eq!(b.log.opens.get(), opens);
        assert_eq!(b.log.restarts.borrow().len(), 1);
        assert_eq!(b.log.reaches.get(), 0);
        assert_eq!(b.changes(), 0);
    }

    #[test]
    fn a_trial_is_refused_for_other_boots_slots_and_stale_orders() {
        let mut b = bench("refuse", "normal", Some(list(5, &[1, 2])));
        let other = Request::Try {
            from: [8; 16],
            slot: Slot::B,
            seq: 5,
            build: identity(2),
            rollback: false,
        };
        assert_eq!(b.ask(other, &[]), "refused another-boot\n");
        assert_eq!(b.log.opens.get(), 0);
        for request in [
            trial(Slot::A, 5, 1, false),
            trial(Slot::B, 4, 2, false),
            trial(Slot::B, 5, 3, false),
        ] {
            assert!(b.ask(request, &[]).starts_with("refused "));
        }
        assert!(b.log.restarts.borrow().is_empty());
        assert!(!b.daemon.restarting());
        assert_eq!(b.ask(trial(Slot::B, 5, 2, false), &[]), "ok\n");
    }

    #[test]
    fn a_restart_that_does_not_start_is_uncertain_and_leaves_the_daemon_usable() {
        let mut b = bench("nostart", "normal", Some(list(5, &[1, 2])));
        b.log.no_restart.set(true);
        assert_eq!(
            b.ask(trial(Slot::B, 5, 2, false), &[]),
            "uncertain restart-not-started\n"
        );
        assert_eq!(
            b.ask(Request::Reboot(ID), &[]),
            "uncertain restart-not-started\n"
        );
        assert!(!b.daemon.restarting());
        b.log.no_restart.set(false);
        assert_eq!(b.ask(Request::Reboot(ID), &[]), "ok\n");
        assert_eq!(*b.log.restarts.borrow(), ["normal"]);
        assert!(b.daemon.restarting());
    }

    #[test]
    fn a_reboot_names_this_boot() {
        let mut b = bench("reboot", "normal", None);
        assert_eq!(
            b.ask(Request::Reboot([8; 16]), &[]),
            "refused another-boot\n"
        );
        assert_eq!(b.log.opens.get(), 0);
        assert!(b.log.restarts.borrow().is_empty());
    }

    #[test]
    fn a_retained_slot_is_hashed_before_its_seq_is_given() {
        let mut b = bench("retained", "normal", Some(list(5, &[1, 2])));
        let ask = |b: &mut Bench, slot, n| {
            b.ask(
                Request::Retained {
                    from: ID,
                    slot,
                    build: identity(n),
                },
                &[],
            )
        };
        assert_eq!(ask(&mut b, Slot::B, 2), "ok 5\n");
        assert_eq!(b.verified.borrow().as_slice(), [(Slot::B, [2; 32])]);
        assert_eq!(
            ask(&mut b, Slot::B, 3),
            "refused the-slot-holds-another-build\n"
        );
        assert_eq!(
            ask(&mut b, Slot::B, 1),
            "refused the-slot-holds-another-build\n"
        );
        assert!(ask(&mut b, Slot::A, 1).starts_with("refused "));
        let other = Request::Retained {
            from: [8; 16],
            slot: Slot::B,
            build: identity(2),
        };
        assert_eq!(b.ask(other, &[]), "refused another-boot\n");
        assert_eq!(b.changes(), 0);
    }

    #[test]
    fn a_confirmation_needs_a_statement_and_a_signature() {
        let mut b = bench("confirm", "normal", Some(list(5, &[1, 2])));
        assert_eq!(
            b.ask(Request::Confirm([0; 64]), &[]),
            "refused NothingPending\n"
        );
        let reply = b.ask(Request::Statement([5; 32]), &[]);
        assert!(reply.starts_with("ok "));
        assert_eq!(
            b.ask(Request::Confirm([0; 64]), &[]),
            "refused BadSignature\n"
        );
        assert!(!b.daemon.commit_tried);
        assert_eq!(b.changes(), 0);
    }

    #[test]
    fn open_failures_become_fixed_words() {
        let words = [
            (UbiError::Busy, "busy"),
            (UbiError::ReadOnly, "store-read-only"),
            (UbiError::WrongBoard, "wrong-board"),
            (UbiError::Changed, "store-changed"),
            (
                UbiError::Io(io::Error::other("x /dev/ubi")),
                "store-unavailable",
            ),
            (UbiError::Unclear("/x".into()), "store-unavailable"),
        ];
        for (error, word) in words {
            assert_eq!(open_reason(&error), word);
        }
    }

    #[test]
    fn transaction_errors_keep_refusals_apart_from_uncertain_outcomes() {
        assert_eq!(
            failed(&TxnError::Refused(Refusal::TargetIsRunning)).line(),
            "refused Refused-TargetIsRunning-\n"
        );
        assert!(
            failed(&TxnError::VerifyMismatch)
                .line()
                .starts_with("uncertain ")
        );
    }
}
