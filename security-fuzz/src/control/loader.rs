use super::bench::{Fake, Log, ask, controller, daemon, device, records, running};
use crate::{
    scratch::Scratch,
    source::Source,
    uboot::{
        bundle::approver,
        receive::{Bundle, bundle},
    },
};
use bootctl::{
    Slot,
    bl2::{self, Bl2Record, Change, Phase, READ_LEN, RECORD_AT, RESERVES},
    confirm::{CONFIRMATION_TTL, SigningKey},
    identity::hex,
    mem::MemStore,
    uboot_bundle::sample,
    uboot_fit::SIZE,
    uboot_ota::{self, BL2_COPIES, Flash, Guard, Statement, Status, TRIAL_LIMIT},
};
use bootctl_ubi::control::{daemon::Daemon, wire::Reply};
use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

const STEPS: usize = 16;
const LEB: usize = SIZE / 4;
const BOOTS: usize = 4;
const RETRY: u64 = 61;
const SLOTS: [Slot; 2] = [Slot::A, Slot::B];

const RUN: usize = 0;
const NEXT: usize = 1;
const KEYS: usize = 3;
const LATER: usize = 4;
const BUILDS: usize = 5;

fn kit() -> &'static [Bundle; BUILDS] {
    static KIT: OnceLock<[Bundle; BUILDS]> = OnceLock::new();
    KIT.get_or_init(|| {
        [
            bundle(5, "run", 0x22, b"first key"),
            bundle(6, "next", 0x11, b"first key"),
            bundle(4, "older", 0x33, b"first key"),
            bundle(7, "keys", 0x44, b"second key"),
            bundle(7, "later", 0x66, b"first key"),
        ]
    })
}

fn image(build: usize, slot: Slot) -> &'static [u8] {
    match slot {
        Slot::A => &kit()[build].a,
        Slot::B => &kit()[build].b,
    }
}

fn id(build: usize, slot: Slot) -> [u8; 32] {
    match slot {
        Slot::A => kit()[build].manifest.a.id,
        Slot::B => kit()[build].manifest.b.id,
    }
}

fn index(slot: Slot) -> usize {
    usize::from(slot.index())
}

fn blank() -> Vec<u8> {
    vec![0xff; 4096]
}

fn write_failed() -> Guard {
    Guard::None("write-failed".to_owned())
}

enum Misc {
    Fails,
    Lands,
    Unread,
}

struct Board {
    loaders: [Vec<u8>; 2],
    misc: Vec<u8>,
    reserves: [Vec<u8>; RESERVES],
    guard: Guard,
    running: [u8; 32],
    committed: bool,
    dead: Option<usize>,
    misc_fault: Option<Misc>,
    blind: bool,
    reserves_fail: bool,
    writes: usize,
    put: [bool; 2],
}

impl Board {
    fn holds(&self, slot: Slot) -> Option<usize> {
        (0..BUILDS).find(|&n| self.loaders[index(slot)] == image(n, slot))
    }

    fn held_id(&self, slot: Slot) -> Option<[u8; 32]> {
        self.holds(slot).map(|n| id(n, slot))
    }

    fn succeeds(&self, trial: Slot) {
        let next = self
            .holds(trial)
            .expect("a slot without a loader was armed");
        let top = self
            .holds(trial.other())
            .expect("a loader was armed beside none");
        match trial {
            Slot::B => assert!(
                next != KEYS && kit()[next].manifest.sequence >= kit()[top].manifest.sequence,
                "loader b was armed and is no successor of loader a"
            ),
            Slot::A => assert_eq!(
                next, top,
                "loader a was armed and not derived from loader b"
            ),
        }
    }

    fn record(&self) -> Bl2Record {
        Bl2Record::strict(&self.misc).unwrap()
    }

    fn change(&mut self, change: Change) {
        let next = self.record().after(change);
        self.misc = bl2::patched(&self.misc, &next).unwrap();
    }

    fn start(&self, reserves: &mut [Vec<u8>; RESERVES]) -> Option<Slot> {
        for _ in 0..BOOTS {
            let seen = std::array::from_fn(|i| Some(&reserves[i][..]));
            let found = bl2::select(Some(&self.misc), seen);
            if let Some(record) = found.writes {
                reserves[0].fill(0);
                reserves[0][RECORD_AT..READ_LEN].copy_from_slice(&record.encode());
            }
            let slot = found.booted;
            if self.holds(slot).is_some_and(|n| Some(n) != self.dead) {
                return Some(slot);
            }
        }
        None
    }

    fn boot(&mut self) {
        let mut reserves = self.reserves.clone();
        let slot = self.start(&mut reserves).expect("no loader starts");
        self.reserves = reserves;
        self.running = self.held_id(slot).unwrap();
        let here = |slot| self.held_id(slot) == Some(self.running);
        self.guard = match self.record().phase() {
            Phase::Armed { trial } => match (here(trial), here(trial.other())) {
                (true, false) => Guard::Trial(trial),
                (false, true) => Guard::Failed(trial),
                _ => Guard::Unproven(trial),
            },
            Phase::Stable { top } if here(top) => Guard::Stable {
                slot: top,
                erased: false,
            },
            Phase::Stable { .. } => Guard::None("top-not-running".to_owned()),
            Phase::Other => Guard::None("misc-record".to_owned()),
        };
    }
}

#[derive(Clone)]
struct Chip(Rc<RefCell<Board>>);

impl Flash for Chip {
    fn guard(&mut self) -> io::Result<String> {
        Ok(format!("{}\n", self.0.borrow().guard))
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        Ok(Some(self.0.borrow().running))
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Ok(self.0.borrow().committed)
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().loaders[index(slot)].clone())
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        self.put(slot, leb, &vec![0xff; LEB])
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        let board = &mut *self.0.borrow_mut();
        let at = index(slot);
        assert!(
            matches!(&board.guard, Guard::Stable { slot: top, .. } if *top != slot),
            "loader {slot} was written in {}",
            board.guard
        );
        assert!(board.committed, "a loader was written on an uncommitted OS");
        assert!(
            leb == 0 || board.loaders[at][..LEB].iter().all(|&b| b == 0xff),
            "loader {slot} was changed behind a first block that can start"
        );
        board.loaders[at][leb * LEB..][..LEB].copy_from_slice(data);
        if leb == 0 && data.iter().any(|&b| b != 0xff) {
            assert!(
                board.holds(slot).is_some(),
                "loader {slot} got its first block before the image was complete"
            );
        }
        board.writes += 1;
        board.put[at] = true;
        Ok(())
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        let board = &mut *self.0.borrow_mut();
        if std::mem::take(&mut board.blind) {
            return Err(io::Error::other("misc"));
        }
        Ok(board.misc.clone())
    }

    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()> {
        let board = &mut *self.0.borrow_mut();
        if board.guard == write_failed() {
            return Err(io::Error::other("guarded"));
        }
        let old = board.record();
        let new = Bl2Record::strict(leb).expect("an invalid record was written");
        assert_eq!(
            bl2::patched(&board.misc, &new).ok().as_deref(),
            Some(leb),
            "misc was changed outside the record"
        );
        let is = |change| new == old.after(change);
        let next = match board.guard {
            Guard::Stable { slot, erased: true }
                if board.committed
                    && is(Change::Arm {
                        trial: slot.other(),
                    }) =>
            {
                board.succeeds(slot.other());
                Guard::Armed(slot.other())
            }
            Guard::Trial(slot) if board.committed && is(Change::Commit { trial: slot }) => {
                Guard::Stable {
                    slot,
                    erased: false,
                }
            }
            Guard::Armed(slot) | Guard::Failed(slot)
                if is(Change::Repair { top: slot.other() }) =>
            {
                Guard::Stable {
                    slot: slot.other(),
                    erased: false,
                }
            }
            Guard::Trial(slot) | Guard::Unproven(slot)
                if is(Change::Repair { top: slot.other() }) =>
            {
                Guard::Repaired {
                    slot: slot.other(),
                    erased: false,
                }
            }
            ref guard => panic!("misc was written in {guard}"),
        };
        board.writes += 1;
        match board.misc_fault.take() {
            Some(Misc::Unread) => board.blind = true,
            Some(fault) => {
                if matches!(fault, Misc::Lands) {
                    board.misc = leb.to_vec();
                }
                board.guard = write_failed();
                return Err(io::Error::other("misc"));
            }
            None => {}
        }
        board.misc = leb.to_vec();
        board.guard = next;
        Ok(())
    }

    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().reserves[index].clone())
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        let board = &mut *self.0.borrow_mut();
        if board.reserves_fail {
            return Err(io::Error::other("reserve"));
        }
        match &mut board.guard {
            Guard::Stable { erased, .. } | Guard::Repaired { erased, .. } => *erased = true,
            guard => panic!("the reserves were erased in {guard}"),
        }
        board.reserves = std::array::from_fn(|_| blank());
        board.writes += 1;
        Ok(())
    }

    fn bl2(&mut self, _: u32) -> io::Result<[[u8; 32]; BL2_COPIES]> {
        Ok([sample::bl2().sha256; BL2_COPIES])
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Ok(true)
    }
}

enum Asked {
    Statement([u8; 32]),
    Try {
        slot: Slot,
        manifest: Option<usize>,
        here: bool,
        bytes: Vec<u8>,
    },
    Confirm([u8; 64]),
    Tick,
}

struct Before {
    held: bool,
    guard: Guard,
    record: Bl2Record,
    writes: usize,
    restarts: usize,
    holds: [Option<usize>; 2],
}

struct Pending {
    statement: usize,
    at: Duration,
    spent: bool,
}

struct Rig {
    board: Rc<RefCell<Board>>,
    store: Rc<RefCell<MemStore>>,
    path: PathBuf,
    base: Instant,
    boot: u8,
    log: Rc<Log>,
    daemon: Daemon<Fake<Chip>>,
    statements: Vec<Statement>,
    pending: Option<Pending>,
}

fn start(
    board: &Rc<RefCell<Board>>,
    store: &Rc<RefCell<MemStore>>,
    path: &std::path::Path,
    boot: u8,
    log: &Rc<Log>,
) -> Daemon<Fake<Chip>> {
    daemon(
        store,
        Some(Chip(board.clone())),
        running("normal", boot),
        approver().verifying_key(),
        path,
        log,
    )
}

fn unhex_all(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

impl Rig {
    fn daemon_restart(&mut self) {
        self.daemon = start(&self.board, &self.store, &self.path, self.boot, &self.log);
        self.pending = None;
    }

    fn device_restart(&mut self, committed: bool) {
        {
            let mut board = self.board.borrow_mut();
            board.boot();
            board.committed = committed;
        }
        let log = Log::new(self.base);
        log.local.set(self.log.local.get());
        log.no_restart.set(self.log.no_restart.get());
        self.log = log;
        self.boot = self.boot.wrapping_add(1);
        self.daemon_restart();
    }

    fn calm(&mut self) {
        let mut board = self.board.borrow_mut();
        board.misc_fault = None;
        board.reserves_fail = false;
        self.log.no_restart.set(false);
    }

    fn status(&self) -> Status {
        Status::read(&mut Chip(self.board.clone())).unwrap()
    }

    fn on_trial(&self) -> bool {
        matches!(self.board.borrow().guard, Guard::Trial(_))
    }

    fn line(&self, asked: &Asked) -> Option<String> {
        Some(match asked {
            Asked::Statement(nonce) => format!("uboot-statement {}\n", hex(nonce)),
            Asked::Try {
                slot, here, bytes, ..
            } => {
                let mut from = [self.boot; 16];
                if !here {
                    from[15] ^= 0x80;
                }
                format!("uboot-try {} {slot} {}\n", hex(&from), hex(bytes))
            }
            Asked::Confirm(signature) => format!("uboot-confirm {}\n", hex(signature)),
            Asked::Tick => return None,
        })
    }

    fn expects(&mut self, asked: &Asked) -> Option<bool> {
        let held = self.daemon.restarting();
        match asked {
            Asked::Try {
                slot,
                manifest,
                here,
                ..
            } => {
                let board = self.board.borrow();
                let staged = board.holds(Slot::B);
                let fits = manifest.is_some_and(|m| {
                    staged == Some(m)
                        && match slot {
                            Slot::B => {
                                m != KEYS
                                    && board.holds(Slot::A).is_some_and(|now| {
                                        kit()[m].manifest.sequence >= kit()[now].manifest.sequence
                                    })
                            }
                            Slot::A => board.running == id(m, Slot::B),
                        }
                });
                let possible = !held
                    && *here
                    && fits
                    && board.committed
                    && board.misc_fault.is_none()
                    && !board.reserves_fail
                    && !self.log.no_restart.get();
                match board.guard {
                    Guard::Stable { slot: top, .. } if top == slot.other() => Some(possible),
                    Guard::Armed(armed) | Guard::Failed(armed) if possible && armed == *slot => {
                        None
                    }
                    _ => Some(false),
                }
            }
            Asked::Confirm(signature) => {
                let status = self.status();
                let board = self.board.borrow();
                let ahead = self.log.ahead.get();
                let local = self.log.local.get();
                let Some(pending) = &mut self.pending else {
                    return Some(false);
                };
                let statement = &self.statements[pending.statement];
                let right = statement.confirm(&controller()) == *signature;
                let expected = right
                    && !pending.spent
                    && !held
                    && local
                    && board.committed
                    && board.misc_fault.is_none()
                    && matches!(board.guard, Guard::Trial(_))
                    && statement.status == status
                    && ahead < TRIAL_LIMIT
                    && ahead - pending.at < CONFIRMATION_TTL;
                pending.spent |= right && local;
                Some(expected)
            }
            Asked::Statement(_) | Asked::Tick => None,
        }
    }

    fn request(&mut self, asked: Asked) -> Reply {
        let expected = self.expects(&asked);
        let before = {
            let mut board = self.board.borrow_mut();
            board.put = [false; 2];
            Before {
                held: self.daemon.restarting(),
                guard: board.guard.clone(),
                record: board.record(),
                writes: board.writes,
                restarts: self.log.restarts.borrow().len(),
                holds: SLOTS.map(|slot| board.holds(slot)),
            }
        };
        let reply = match self.line(&asked) {
            Some(line) => ask(&mut self.daemon, line.as_bytes()),
            None => {
                self.daemon.tick();
                Reply::ok()
            }
        };
        if let Some(expected) = expected {
            assert_eq!(
                matches!(reply, Reply::Ok(_)),
                expected,
                "{reply:?} from {} to {}",
                before.guard,
                self.board.borrow().guard
            );
        }
        self.kept(&before, &asked, &reply);
        self.answered(&before, asked, &reply);
        reply
    }

    fn kept(&self, before: &Before, asked: &Asked, reply: &Reply) {
        let board = self.board.borrow();
        assert!(!board.put[index(Slot::B)], "the service wrote loader b");
        if board.put[index(Slot::A)] {
            let source = board
                .holds(Slot::B)
                .expect("loader a was made from nothing");
            assert_eq!(
                board.holds(Slot::A),
                Some(source),
                "loader a was not derived"
            );
            assert_eq!(board.running, id(source, Slot::B));
            assert!(
                before.holds[index(Slot::A)].is_none()
                    || !before.record.a.successful
                    || matches!(asked, Asked::Try { slot: Slot::A, .. }),
                "the proven loader in slot a was rewritten"
            );
        }
        let record = board.record();
        for slot in SLOTS {
            if record.entry(slot).successful && !before.record.entry(slot).successful {
                assert!(
                    matches!(asked, Asked::Confirm(_)) && !matches!(reply, Reply::Refused(_)),
                    "loader {slot} was committed without a confirmation"
                );
            }
        }
        if matches!(record.phase(), Phase::Armed { .. }) && before.record.phase() != record.phase()
        {
            assert!(
                matches!(asked, Asked::Try { here: true, manifest: Some(_), slot, .. }
                    if record.top() == *slot),
                "a loader was armed without being asked for"
            );
        }
    }

    fn answered(&mut self, before: &Before, asked: Asked, reply: &Reply) {
        match asked {
            Asked::Statement(nonce) => {
                self.pending = None;
                let Reply::Ok(text) = reply else { return };
                let statement =
                    Statement::open(&device().verifying_key(), &nonce, &unhex_all(text))
                        .expect("a statement the device did not sign for this nonce");
                assert_eq!(statement.boot_id, [self.boot; 16]);
                assert_eq!(statement.status, self.status());
                self.pending = Some(Pending {
                    statement: self.statements.len(),
                    at: self.log.ahead.get(),
                    spent: false,
                });
                self.statements.push(statement);
            }
            Asked::Try {
                slot,
                manifest,
                here,
                ..
            } => {
                let board = self.board.borrow();
                if !here || manifest.is_none() {
                    assert!(!matches!(reply, Reply::Ok(_)));
                    assert_eq!(board.writes, before.writes, "a foreign request wrote");
                    if before.held {
                        assert_eq!(*reply, Reply::refused("restarting"));
                    } else if !here {
                        assert_eq!(*reply, Reply::refused("another-boot"));
                    }
                }
                if matches!(reply, Reply::Ok(_)) {
                    assert_eq!(board.guard, Guard::Armed(slot));
                    assert_eq!(board.holds(slot), manifest);
                    assert!(self.daemon.restarting());
                    assert!(self.log.restarts.borrow().len() > before.restarts);
                } else {
                    drop(board);
                    if !self.daemon.restarting() {
                        self.disarmed();
                    }
                }
            }
            Asked::Confirm(_) => {
                if matches!(reply, Reply::Ok(_)) {
                    let Guard::Trial(slot) = before.guard else {
                        panic!("a commit outside a trial");
                    };
                    let board = self.board.borrow();
                    assert!(matches!(board.guard, Guard::Stable { slot: top, .. } if top == slot));
                    assert!(board.record().entry(slot).successful);
                }
            }
            Asked::Tick => {}
        }
    }

    fn armed_guard(&self) -> bool {
        matches!(self.board.borrow().guard, Guard::Armed(_))
    }

    fn disarmed(&mut self) {
        if !self.armed_guard() {
            return;
        }
        self.calm();
        self.request(Asked::Tick);
        if self.armed_guard() {
            self.log.pass(RETRY);
            self.request(Asked::Tick);
        }
        assert!(!self.armed_guard(), "a refused try left the loader armed");
    }

    fn expire(&mut self) {
        self.calm();
        for _ in 0..3 {
            if !self.on_trial() {
                break;
            }
            self.request(Asked::Tick);
            if self.on_trial() {
                self.log.pass(RETRY);
            }
        }
        assert!(!self.on_trial(), "a trial outlived its deadline");
        assert!(
            self.daemon.restarting(),
            "an expired trial did not restart the device"
        );
    }
}

fn scene(source: &mut Source) -> Board {
    let scene = source.below(6);
    let other = source.pick(&[NEXT, LATER]);
    let (a, b) = match scene {
        0 => (Some(RUN), RUN),
        1 => (Some(RUN), source.below(BUILDS)),
        2 | 3 => (Some(RUN), other),
        4 => (Some(other), other),
        _ => (None, other),
    };
    let mut dead = source.pick(&[None, Some(NEXT), Some(LATER), None]);
    if scene >= 3 && dead == Some(other) {
        dead = None;
    }
    let mut misc = vec![7; LEB];
    misc[RECORD_AT..READ_LEN].copy_from_slice(&[0, 0x41, 0x42, 0x42, 1, 0x8f, 0x3e, 0]);
    let mut board = Board {
        loaders: [
            a.map_or_else(|| vec![0xff; SIZE], |n| image(n, Slot::A).to_vec()),
            image(b, Slot::B).to_vec(),
        ],
        misc,
        reserves: std::array::from_fn(|_| blank()),
        guard: Guard::None("not-attached".to_owned()),
        running: [0; 32],
        committed: true,
        dead,
        misc_fault: None,
        blind: false,
        reserves_fail: false,
        writes: 0,
        put: [false; 2],
    };
    if scene >= 2 {
        board.change(Change::Arm { trial: Slot::B });
    }
    if scene >= 3 {
        board.change(Change::Commit { trial: Slot::B });
    }
    if scene == 4 {
        board.change(Change::Arm { trial: Slot::A });
    }
    board.boot();
    board
}

fn manifest(source: &mut Source, staged: Option<usize>) -> (Option<usize>, Vec<u8>) {
    match source.below(8) {
        0..=3 => {
            let n = staged.unwrap_or(RUN);
            (Some(n), kit()[n].signed.clone())
        }
        4 => {
            let n = source.below(BUILDS);
            (Some(n), kit()[n].signed.clone())
        }
        5 => (None, kit()[staged.unwrap_or(RUN)].forged.clone()),
        6 => {
            let mut bytes = kit()[staged.unwrap_or(RUN)].signed.clone();
            bytes.truncate(1 + source.below(bytes.len() - 1));
            (None, bytes)
        }
        _ => {
            let bundle = &kit()[staged.unwrap_or(RUN)];
            let mut bytes = bundle.signed.clone();
            let at = source.below(bundle.manifest.body().len());
            bytes[at] ^= 1 << source.below(8);
            (None, bytes)
        }
    }
}

fn signature(source: &mut Source, rig: &Rig) -> [u8; 64] {
    let choice = source.below(8);
    let last = rig
        .pending
        .as_ref()
        .map(|p| &rig.statements[p.statement])
        .or_else(|| rig.statements.last());
    let Some(last) = last else {
        return [source.byte(); 64];
    };
    match choice {
        0..=3 => last.confirm(&controller()),
        4 => rig.statements[source.below(rig.statements.len())].confirm(&controller()),
        5 => {
            let mut other = last.clone();
            other.controller_nonce[source.below(32)] ^= 1;
            other.confirm(&controller())
        }
        6 if source.bool() => last.confirm(&approver()),
        6 => last.confirm(&SigningKey::from_bytes(&[4; 32])),
        _ => [source.byte(); 64],
    }
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = Scratch::new().unwrap();
    let path = scratch.path().join("approved");
    let board = Rc::new(RefCell::new(scene(&mut source)));
    let store = records();
    let base = Instant::now();
    let log = Log::new(base);
    log.local.set(true);
    let mut rig = Rig {
        daemon: start(&board, &store, &path, 1, &log),
        board,
        store,
        path,
        base,
        boot: 1,
        log,
        statements: Vec::new(),
        pending: None,
    };
    for _ in 0..STEPS {
        if source.is_empty() {
            break;
        }
        let held = rig.daemon.restarting();
        match source.below(16) {
            0 => {
                let n = source.below(BUILDS);
                let mut chip = Chip(rig.board.clone());
                let _ = uboot_ota::stage(&mut chip, &kit()[n].manifest, &kit()[n].b);
            }
            1 | 2 => {
                rig.request(Asked::Statement([source.byte(); 32]));
            }
            3 | 4 => {
                let (slot, staged) = {
                    let board = rig.board.borrow();
                    let right = match board.guard {
                        Guard::Stable { slot, .. } => slot.other(),
                        _ => Slot::B,
                    };
                    let slot = if source.below(4) == 3 {
                        right.other()
                    } else {
                        right
                    };
                    (slot, board.holds(Slot::B))
                };
                let here = source.below(8) != 7;
                let (manifest, bytes) = manifest(&mut source, staged);
                rig.request(Asked::Try {
                    slot,
                    manifest,
                    here,
                    bytes,
                });
            }
            5 | 6 => {
                let signature = signature(&mut source, &rig);
                rig.request(Asked::Confirm(signature));
            }
            7 => {
                rig.request(Asked::Tick);
            }
            8 => rig
                .log
                .pass(source.pick(&[1, 6, 59, 61, 600, 839, 840, 4000])),
            9 => rig.device_restart(source.below(8) != 7),
            10 => rig.daemon_restart(),
            11 => {
                let fault = match source.below(3) {
                    0 => Misc::Fails,
                    1 => Misc::Lands,
                    _ => Misc::Unread,
                };
                rig.board.borrow_mut().misc_fault = Some(fault);
            }
            12 => {
                let mut board = rig.board.borrow_mut();
                board.reserves_fail = !board.reserves_fail;
            }
            13 => rig.log.no_restart.set(!rig.log.no_restart.get()),
            14 => rig.log.local.set(!rig.log.local.get()),
            _ => {
                rig.request(Asked::Statement([source.byte(); 32]));
                let signature = signature(&mut source, &rig);
                rig.request(Asked::Confirm(signature));
            }
        }
        if !held && rig.daemon.restarting() && !source.bool() {
            rig.device_restart(true);
        }
        let mut reserves = rig.board.borrow().reserves.clone();
        assert!(
            rig.board.borrow().start(&mut reserves).is_some(),
            "a restart from here ends in no running loader"
        );
        if rig.on_trial() && rig.log.ahead.get() >= TRIAL_LIMIT {
            rig.expire();
        }
    }
}
