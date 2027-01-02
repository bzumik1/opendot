use bootctl::{
    BuildIdentity, Order, Record, RecordStore, RunningSystem, Seen, Slot, SystemId, TrialRequest,
    approved::Package,
    confirm::{DeviceKey, SigningKey, VerifyingKey},
    identity::{BootId, hex},
    mem::MemStore,
    record::{FLAG_SLOT_A_BOOTABLE, FLAG_SLOT_B_BOOTABLE},
    supervisor::{Moment, SupervisorCheck, SupervisorLink},
    txn::{self, CommitLink, HealthCheck, LocalHealth},
    uboot_ota::Flash,
};
use bootctl_ubi::{
    UbiError,
    control::{
        daemon::{Daemon, Disk, World},
        serve,
        wire::{MAX_LINE, Reply},
    },
    maintenance::Approvals,
};
use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

pub fn identity(n: u8) -> BuildIdentity {
    BuildIdentity {
        fit_sha256: [n; 32],
        system: SystemId {
            sha256: [n; 32],
            bytes: 4096,
        },
    }
}

pub fn running(reason: &str, boot: u8) -> RunningSystem {
    let pair = hex(&[boot]);
    let id = [4, 2, 2, 2, 6].map(|bytes| pair.repeat(bytes)).join("-");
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
        &id,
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

pub fn records() -> Rc<RefCell<MemStore>> {
    let raw = record();
    Rc::new(RefCell::new(MemStore::with_copies(raw.clone(), raw)))
}

pub fn controller() -> SigningKey {
    SigningKey::from_bytes(&[0xc0; 32])
}

pub fn device() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

pub struct Disc<F> {
    store: Rc<RefCell<MemStore>>,
    seen: Seen,
    loaders: Option<F>,
}

impl<F> RecordStore for Disc<F> {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, bootctl::IoError> {
        let read = self.store.borrow_mut().read(lnum);
        self.seen.note(lnum, &read);
        read
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), bootctl::IoError> {
        self.store.borrow_mut().change(lnum, data)
    }
}

impl<F: Flash + Clone + 'static> Disk for Disc<F> {
    fn verify(&self, slot: Slot, package: &Package, _: Approvals<'_>) -> io::Result<()> {
        if slot == Slot::B && package.identity.fit_sha256 == [2; 32] {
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
        Ok(self.loaders.clone())
    }
}

pub struct Quiet(Rc<Log>);

impl SupervisorLink for Quiet {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Err(SupervisorCheck::NoClock)
    }

    fn ask(&mut self, _: &str) -> Result<(), SupervisorCheck> {
        Err(SupervisorCheck::Unreachable)
    }

    fn answer(&mut self, _: Duration) -> Result<String, SupervisorCheck> {
        Err(SupervisorCheck::NoReply)
    }
}

impl CommitLink for Quiet {
    fn check_local(&mut self, _: &RunningSystem) -> Result<(), HealthCheck> {
        if self.0.local.get() {
            Ok(())
        } else {
            Err(HealthCheck::Unavailable)
        }
    }
}

pub struct Log {
    base: Instant,
    pub ahead: Cell<Duration>,
    pub restarts: RefCell<Vec<&'static str>>,
    pub no_restart: Cell<bool>,
    pub local: Cell<bool>,
}

impl Log {
    pub fn new(base: Instant) -> Rc<Log> {
        Rc::new(Log {
            base,
            ahead: Cell::default(),
            restarts: RefCell::default(),
            no_restart: Cell::default(),
            local: Cell::default(),
        })
    }

    pub fn pass(&self, seconds: u64) {
        self.ahead
            .set(self.ahead.get() + Duration::from_secs(seconds));
    }
}

pub struct Fake<F> {
    log: Rc<Log>,
    store: Rc<RefCell<MemStore>>,
    loaders: Option<F>,
    link: Quiet,
}

impl<F: Flash + Clone + 'static> World for Fake<F> {
    type Disk = Disc<F>;

    fn open(&mut self, seen: &Seen) -> Result<Disc<F>, UbiError> {
        Ok(Disc {
            seen: seen.clone(),
            store: self.store.clone(),
            loaders: self.loaders.clone(),
        })
    }

    fn health(&mut self, _: &RunningSystem) -> Result<LocalHealth, HealthCheck> {
        Err(HealthCheck::Unavailable)
    }

    fn link(&mut self) -> &mut dyn CommitLink {
        &mut self.link
    }

    fn now(&mut self) -> Instant {
        self.log.base + self.log.ahead.get()
    }

    fn uptime(&mut self) -> Duration {
        self.log.ahead.get()
    }

    fn restart(&mut self, argument: &'static str) -> io::Result<()> {
        if self.log.no_restart.get() {
            return Err(io::Error::other("no"));
        }
        self.log.restarts.borrow_mut().push(argument);
        Ok(())
    }

    fn reach(&mut self, _: &BootId) -> io::Result<()> {
        Ok(())
    }
}

pub fn daemon<F: Flash + Clone + 'static>(
    store: &Rc<RefCell<MemStore>>,
    loaders: Option<F>,
    running: RunningSystem,
    approver: VerifyingKey,
    path: &Path,
    log: &Rc<Log>,
) -> Daemon<Fake<F>> {
    Daemon::new(
        Fake {
            log: log.clone(),
            store: store.clone(),
            loaders,
            link: Quiet(log.clone()),
        },
        running,
        device(),
        approver,
        controller().verifying_key(),
        path.to_path_buf(),
    )
}

pub fn ask<W: World>(daemon: &mut Daemon<W>, bytes: &[u8]) -> Reply {
    let reply = serve::answer(daemon, bytes);
    let line = reply.line();
    assert!(line.len() <= MAX_LINE, "a reply is longer than a line");
    assert_eq!(Reply::parse(&line), Some(reply.clone()), "{line}");
    reply
}
