use crate::{scratch::Scratch, source::Source};
use bootctl::{
    BuildIdentity, Order, Record, RecordStore, RunningSystem, Slot, Snapshot, SystemId,
    TrialRequest,
    approved::{Builds, Package, body, signed_message, with_signature},
    confirm::{DeviceKey, SigningKey},
    identity::{BootId, hex},
    mem::{Fault, MemStore, OpKind},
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
use ed25519_dalek::Signer;
use std::{
    cell::{Cell, RefCell},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

const ID: BootId = [7; 16];
const STEPS: usize = 24;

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

fn approver() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}

fn controller() -> SigningKey {
    SigningKey::from_bytes(&[0xc0; 32])
}

fn device() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

fn list(key: &SigningKey, sequence: u64, versions: &[u8]) -> Vec<u8> {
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
    with_signature(&text, &key.sign(&signed_message(&text)).to_bytes())
}

struct Disc {
    store: Rc<RefCell<MemStore>>,
}

impl RecordStore for Disc {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, bootctl::IoError> {
        self.store.borrow_mut().read(lnum)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), bootctl::IoError> {
        self.store.borrow_mut().change(lnum, data)
    }
}

struct Absent;

impl Flash for Absent {
    fn guard(&mut self) -> io::Result<String> {
        Err(io::Error::other("absent"))
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        Err(io::Error::other("absent"))
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Err(io::Error::other("absent"))
    }

    fn loader(&mut self, _: Slot) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn erase(&mut self, _: Slot, _: usize) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn put(&mut self, _: Slot, _: usize, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn put_misc(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn reserve(&mut self, _: usize) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn bl2(&mut self, _: u32) -> io::Result<[[u8; 32]; bootctl::uboot_ota::BL2_COPIES]> {
        Err(io::Error::other("absent"))
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Err(io::Error::other("absent"))
    }
}

impl Disk for Disc {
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
        Ok(None::<Absent>)
    }
}

struct Quiet;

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
        Err(HealthCheck::Unavailable)
    }
}

struct Log {
    base: Instant,
    ahead: Cell<Duration>,
    restarts: RefCell<Vec<&'static str>>,
    no_restart: Cell<bool>,
}

impl Log {
    fn new(base: Instant) -> Rc<Log> {
        Rc::new(Log {
            base,
            ahead: Cell::default(),
            restarts: RefCell::default(),
            no_restart: Cell::default(),
        })
    }
}

struct Fake {
    log: Rc<Log>,
    store: Rc<RefCell<MemStore>>,
    link: Quiet,
}

impl World for Fake {
    type Disk = Disc;

    fn open(&mut self) -> Result<Disc, UbiError> {
        Ok(Disc {
            store: self.store.clone(),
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

struct Rig {
    store: Rc<RefCell<MemStore>>,
    path: PathBuf,
    reason: &'static str,
    base: Instant,
    log: Rc<Log>,
    daemon: Daemon<Fake>,
}

fn build(store: &Rc<RefCell<MemStore>>, path: &Path, reason: &str, log: &Rc<Log>) -> Daemon<Fake> {
    Daemon::new(
        Fake {
            log: log.clone(),
            store: store.clone(),
            link: Quiet,
        },
        running(reason),
        device(),
        approver().verifying_key(),
        controller().verifying_key(),
        path.to_path_buf(),
    )
}

impl Rig {
    fn restart(&mut self) {
        self.store.borrow_mut().power_on();
        self.log = Log::new(self.base);
        self.daemon = build(&self.store, &self.path, self.reason, &self.log);
    }

    fn changes(&self) -> usize {
        self.store
            .borrow()
            .log
            .iter()
            .filter(|op| op.kind != OpKind::Read)
            .count()
    }

    fn stored(&self) -> Option<Vec<u8>> {
        fs::read(&self.path).ok()
    }

    fn ask(&mut self, bytes: &[u8]) -> Reply {
        let reply = serve::answer(&mut self.daemon, bytes);
        let line = reply.line();
        assert!(line.len() <= MAX_LINE, "a reply is longer than a line");
        assert_eq!(Reply::parse(&line), Some(reply.clone()), "{line}");
        reply
    }
}

fn slot_name(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "a",
        Slot::B => "b",
    }
}

fn fault(source: &mut Source) -> Fault {
    let offset = source.below(64);
    let xor = source.byte() | 1;
    match source.below(9) {
        0 => Fault::PowerCutBefore,
        1 => Fault::PowerCutTorn(source.below(128)),
        2 => Fault::PowerCutAfter,
        3 => Fault::WriteFails,
        4 => Fault::WriteFailsLanded,
        5 => Fault::WriteLandsCorrupt { offset, xor },
        6 => Fault::ReadFails,
        7 => Fault::ReadCorrupt { offset, xor },
        _ => Fault::ReadShort(source.below(128)),
    }
}

fn versions(source: &mut Source) -> &'static [u8] {
    source.pick(&[
        &[1u8][..],
        &[1, 2][..],
        &[1, 2, 3][..],
        &[2][..],
        &[2, 3][..],
        &[1, 3][..],
    ])
}

fn approve(line_length: isize, payload: &[u8]) -> Vec<u8> {
    let mut bytes = format!(
        "approve {}\n",
        payload.len().saturating_add_signed(line_length)
    )
    .into_bytes();
    bytes.extend_from_slice(payload);
    bytes
}

fn identity_fields(n: u8) -> String {
    format!("{} 4096 {}", hex(&[n; 32]), hex(&[n; 32]))
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = Scratch::new().unwrap();
    let path = scratch.path().join("approved");
    let reason = source.pick(&["normal", "normal", "trial"]);
    let mut valid: Vec<(u64, Vec<u8>)> = Vec::new();
    if source.bool() {
        let held = list(&approver(), 1, &[1, 2]);
        fs::write(&path, &held).unwrap();
        valid.push((1, held));
    }
    let raw = record();
    let store = Rc::new(RefCell::new(MemStore::with_copies(raw.clone(), raw)));
    let base = Instant::now();
    let log = Log::new(base);
    let mut rig = Rig {
        daemon: build(&store, &path, reason, &log),
        store,
        path,
        reason,
        base,
        log,
    };
    let mut last_sequence = valid.first().map_or(0, |(sequence, _)| *sequence);
    let mut armed = false;
    for _ in 0..STEPS {
        if source.is_empty() {
            break;
        }
        let before_list = rig.stored();
        let before_changes = rig.changes();
        let before_restarts = rig.log.restarts.borrow().len();
        let fired = rig.store.borrow().fired;
        let held = rig.daemon.restarting();
        let mut expect_quiet = false;
        let mut foreign = false;
        let mut payload: Option<Vec<u8>> = None;
        let mut running_slot = false;
        let reply = match source.below(16) {
            0 | 1 => {
                let sequence = source.pick(&[1u64, 2, 3, 3, 5]);
                let text = list(&approver(), sequence, versions(&mut source));
                valid.push((sequence, text.clone()));
                payload = Some(text.clone());
                rig.ask(&approve(0, &text))
            }
            2 => {
                let sequence = source.pick(&[1u64, 2, 3, 5]);
                let mut text = list(&approver(), sequence, versions(&mut source));
                let pristine = text.clone();
                match source.below(5) {
                    0 => {
                        let at = source.below(text.len());
                        text[at] ^= 1 << source.below(8);
                    }
                    1 => text = list(&SigningKey::from_bytes(&[4; 32]), sequence, &[1, 2]),
                    2 => text.truncate(text.len() - source.below(text.len()).max(1)),
                    3 => text.extend_from_slice(source.block()),
                    _ => {}
                }
                let shift = source.pick(&[0isize, 0, 1, -1]);
                if text == pristine {
                    valid.push((sequence, text.clone()));
                }
                payload = Some(text.clone());
                rig.ask(&approve(shift, &text))
            }
            3 => {
                let nonce = source.array::<32>();
                rig.ask(format!("statement {}\n", hex(&nonce)).as_bytes())
            }
            4 => {
                let signature = source.array::<64>();
                let before = rig.changes();
                let reply = rig.ask(format!("confirm {}\n", hex(&signature)).as_bytes());
                assert!(
                    !matches!(reply, Reply::Ok(_)),
                    "a random signature confirmed a trial"
                );
                assert_eq!(rig.changes(), before, "a refused confirmation wrote");
                reply
            }
            5 => {
                let slot = source.pick(&[Slot::A, Slot::B, Slot::B]);
                let n = source.pick(&[1u8, 2, 3]);
                running_slot = slot == Slot::A;
                rig.ask(
                    format!(
                        "retained {} {} {}\n",
                        hex(&ID),
                        slot_name(slot),
                        identity_fields(n)
                    )
                    .as_bytes(),
                )
            }
            6 => {
                let slot = source.pick(&[Slot::A, Slot::B, Slot::B]);
                let seq = source.pick(&[5u32, 5, 4, 6]);
                let n = source.pick(&[1u8, 2, 3]);
                let verb = source.pick(&["try", "try", "try-retained"]);
                running_slot = slot == Slot::A;
                rig.ask(
                    format!(
                        "{verb} {} {} {seq} {}\n",
                        hex(&ID),
                        slot_name(slot),
                        identity_fields(n)
                    )
                    .as_bytes(),
                )
            }
            7 => rig.ask(format!("reboot {}\n", hex(&ID)).as_bytes()),
            8 => {
                foreign = true;
                let mut other = ID;
                other[source.below(16)] ^= source.byte() | 1;
                let slot = slot_name(source.pick(&[Slot::A, Slot::B]));
                let n = source.pick(&[1u8, 2]);
                let line = match source.below(3) {
                    0 => format!("reboot {}\n", hex(&other)),
                    1 => format!("retained {} {slot} {}\n", hex(&other), identity_fields(n)),
                    _ => format!("try {} {slot} 5 {}\n", hex(&other), identity_fields(n)),
                };
                rig.ask(line.as_bytes())
            }
            9 => {
                let id = source.array::<16>();
                let reply = rig.ask(format!("reach {}\n", hex(&id)).as_bytes());
                assert_eq!(
                    reply,
                    if held {
                        Reply::refused("restarting")
                    } else {
                        Reply::Ok(hex(&id))
                    }
                );
                reply
            }
            10 => {
                rig.daemon.tick();
                Reply::ok()
            }
            11 => {
                let step = source.pick(&[1u64, 6, 30, 100, 400, 4000]);
                let now = rig.log.ahead.get();
                rig.log.ahead.set(now + Duration::from_secs(step));
                Reply::ok()
            }
            12 => {
                let at = rig.store.borrow().ops() + source.below(6) as u64;
                let fault = fault(&mut source);
                rig.store.borrow_mut().inject(at, fault);
                armed = true;
                continue;
            }
            13 => {
                rig.restart();
                Reply::ok()
            }
            14 => {
                rig.log.no_restart.set(source.bool());
                Reply::ok()
            }
            _ => {
                expect_quiet = true;
                let line = match source.below(3) {
                    0 => format!("uboot-statement {}\n", hex(&source.array::<32>())),
                    1 => format!("uboot-try {} b {}\n", hex(&ID), hex(source.block())),
                    _ => format!("uboot-confirm {}\n", hex(&source.array::<64>())),
                };
                rig.ask(line.as_bytes())
            }
        };
        let faulted = armed && rig.store.borrow().fired != fired;
        armed = false;
        rig.store.borrow_mut().clear_faults();
        if expect_quiet {
            assert!(!matches!(reply, Reply::Ok(_)), "a loader request worked");
            assert_eq!(rig.changes(), before_changes);
        }
        if foreign {
            let answer = if held { "restarting" } else { "another-boot" };
            assert_eq!(reply, Reply::refused(answer));
            assert_eq!(
                rig.changes(),
                before_changes,
                "another boot changed the record"
            );
            assert_eq!(rig.log.restarts.borrow().len(), before_restarts);
        }
        if running_slot {
            assert!(
                !matches!(reply, Reply::Ok(_)),
                "the running slot was offered for a trial"
            );
            assert_eq!(rig.log.restarts.borrow().len(), before_restarts);
        }
        let after_list = rig.stored();
        match payload {
            Some(text) if matches!(reply, Reply::Ok(_)) => {
                assert_eq!(
                    after_list.as_deref(),
                    Some(&text[..]),
                    "an approval was not stored"
                );
            }
            Some(_) => assert_eq!(after_list, before_list, "a refused approval wrote"),
            None => assert_eq!(after_list, before_list, "a request changed the list"),
        }
        if let Some(stored) = &after_list {
            let found = valid.iter().find(|(_, text)| text == stored);
            let (sequence, _) = found.expect("a list without the approver's signature was stored");
            assert!(
                *sequence >= last_sequence,
                "an older list replaced a newer one"
            );
            last_sequence = *sequence;
        }
        let snapshot = {
            let mut store = rig.store.borrow_mut();
            store.power_on();
            Snapshot::load(&mut *store)
        };
        if let Some(newest) = snapshot.newest() {
            assert_eq!(
                newest.build_id[0],
                identity(1).system.build_id(),
                "the running slot was rewritten"
            );
            assert!(newest.seq >= 5);
        }
        if faulted || !rig.store.borrow().powered {
            let probe_log = Log::new(base);
            rig.store.borrow_mut().power_on();
            let mut probe = build(&rig.store, &rig.path, rig.reason, &probe_log);
            let reach = serve::answer(&mut probe, format!("reach {}\n", hex(&ID)).as_bytes());
            assert_eq!(reach, Reply::Ok(hex(&ID)));
            let reboot = serve::answer(&mut probe, format!("reboot {}\n", hex(&ID)).as_bytes());
            assert_eq!(
                reboot,
                Reply::ok(),
                "a fresh daemon does not answer after a failed write"
            );
            rig.restart();
        }
    }
}
