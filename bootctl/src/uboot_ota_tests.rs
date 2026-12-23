use super::*;
use crate::bl2::{Entry, select};
use crate::uboot_bundle::sample::bl2;
use crate::uboot_fit::sample::image;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

type Id = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Good,
    Unloadable,
    Hangs,
    Unreachable,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Newest,
    Oldest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Before,
    After,
    Torn,
}

struct Build {
    manifest: Manifest,
    image: Vec<u8>,
    derived: Vec<u8>,
}

fn build(n: u8) -> &'static Build {
    static BUILDS: [OnceLock<Build>; 6] = [const { OnceLock::new() }; 6];
    BUILDS[usize::from(n)].get_or_init(|| {
        let image = image(
            Slot::B,
            u32::from(n) + 1,
            &format!("2026.10-{n}"),
            n,
            b"key",
        );
        let manifest = Manifest::describe(&image, vec![bl2()]).unwrap();
        let derived = Fit::open(&image).unwrap().variant(&image, Slot::A).unwrap();
        Build {
            manifest,
            image,
            derived,
        }
    })
}

#[derive(Clone)]
struct Board {
    loaders: [[Option<Vec<u8>>; LEBS]; 2],
    misc: Vec<u8>,
    stale_misc: Option<Vec<u8>>,
    reserves: [Vec<u8>; RESERVES],
    guard: Guard,
    running: Option<Id>,
    linux: bool,
    committed: bool,
    bl2_good: bool,
    coprocessors: bool,
    worn: bool,
    fates: BTreeMap<Id, Fate>,
    proven: BTreeSet<Id>,
    seen: Seen,
    cut: Option<usize>,
    kind: Cut,
    torn: BTreeSet<(Slot, usize)>,
    ops: usize,
    boots: usize,
    untested_runs: usize,
}

fn blank() -> Vec<u8> {
    vec![0xff; 4096]
}

fn misc_leb(a: u8, b: u8) -> Vec<u8> {
    let mut leb: Vec<u8> = (0..LEB).map(|i| (i % 251) as u8).collect();
    leb[RECORD_AT..READ_LEN].copy_from_slice(&[0, 0x41, 0x42, 0x42, 1, a, b, 0]);
    leb
}

fn split(image: &[u8]) -> [Option<Vec<u8>>; LEBS] {
    std::array::from_fn(|i| Some(image[i * LEB..(i + 1) * LEB].to_vec()))
}

fn power_cut() -> io::Error {
    io::Error::other("power cut")
}

impl Board {
    fn new() -> Board {
        let first = build(0);
        let mut board = Board {
            loaders: [split(&first.derived), split(&first.image)],
            misc: misc_leb(0x8f, 0x3e),
            stale_misc: None,
            reserves: std::array::from_fn(|_| blank()),
            guard: Guard::None("not-attached".into()),
            running: None,
            linux: false,
            committed: true,
            bl2_good: true,
            coprocessors: true,
            worn: false,
            fates: BTreeMap::new(),
            proven: BTreeSet::from([first.manifest.a.id, first.manifest.b.id]),
            seen: Seen::Newest,
            cut: None,
            kind: Cut::Before,
            torn: BTreeSet::new(),
            ops: 0,
            boots: 0,
            untested_runs: 0,
        };
        board.boot();
        assert_eq!(board.stable(), Some(Slot::A));
        board
    }

    fn stable(&self) -> Option<Slot> {
        match self.guard {
            Guard::Stable { slot, .. } => Some(slot),
            _ => None,
        }
    }

    fn image(&self, slot: Slot) -> Vec<u8> {
        self.loaders[usize::from(slot.index())]
            .iter()
            .enumerate()
            .flat_map(|(at, leb)| {
                let mut data = leb.clone().unwrap_or_else(|| vec![0xff; LEB]);
                if self.torn.contains(&(slot, at)) {
                    data[LEB / 2..].fill(0xff);
                }
                data
            })
            .collect()
    }

    fn op(&mut self, apply: impl FnOnce(&mut Board)) -> io::Result<()> {
        assert!(self.linux, "an operation without power");
        let now = self.ops;
        self.ops += 1;
        if self.cut == Some(now) {
            if self.kind == Cut::After {
                apply(self);
            }
            self.linux = false;
            return Err(power_cut());
        }
        apply(self);
        Ok(())
    }

    fn matches(&self, slot: Slot) -> bool {
        Stamped::of(&self.image(slot)).is_some_and(|id| Some(id) == self.running)
    }

    fn classify(&self) -> Guard {
        let Ok(record) = Bl2Record::strict(&self.misc) else {
            return Guard::None("misc-record".into());
        };
        let top = record.top();
        if record.entry(top).successful {
            return if self.running.is_none() {
                Guard::None("no-build-id".into())
            } else if self.matches(top) {
                Guard::Stable {
                    slot: top,
                    erased: false,
                }
            } else {
                Guard::None("top-not-running".into())
            };
        }
        if record.phase() != (bl2::Phase::Armed { trial: top }) {
            return Guard::None("misc-record".into());
        }
        match (self.matches(top), self.matches(top.other())) {
            (true, false) => Guard::Trial(top),
            (false, true) => Guard::Failed(top),
            _ => Guard::Unproven(top),
        }
    }

    fn boot(&mut self) {
        self.linux = false;
        for _ in 0..6 {
            self.boots += 1;
            let misc = match (self.seen, &self.stale_misc) {
                (Seen::Oldest, Some(old)) => old.clone(),
                _ => self.misc.clone(),
            };
            let reserves: [Option<&[u8]>; RESERVES] =
                std::array::from_fn(|i| Some(&self.reserves[i][..]));
            let found = select(Some(&misc), reserves);
            if let Some(record) = found.writes {
                let mut page = blank();
                page[..READ_LEN].fill(0);
                page[RECORD_AT..READ_LEN].copy_from_slice(&record.encode());
                self.reserves[0] = page;
            }
            let image = self.image(found.booted);
            let Ok(fit) = Fit::open(&image) else { continue };
            let fate = self.fates.get(&fit.stamp.id).copied();
            match fate.unwrap_or(Fate::Good) {
                Fate::Unloadable | Fate::Hangs => continue,
                _ => {}
            }
            self.running = Some(fit.stamp.id);
            if !self.proven.contains(&fit.stamp.id) {
                self.untested_runs += 1;
            }
            self.stale_misc = None;
            self.linux = true;
            self.guard = self.classify();
            return;
        }
        panic!("no Linux after six boots: {:?}", self.fates);
    }

    fn is_trial(&self, trial: Slot, image: &[u8]) -> bool {
        Fit::open(image).is_ok_and(|fit| {
            fit.stamp.slot == trial
                && Some(fit.stamp.id) != self.running
                && (trial == Slot::B || fit.same_build(image, &self.image(Slot::B)))
        })
    }

    fn check_order(&self, slot: Slot, leb: usize) -> io::Result<()> {
        if leb > 0 && self.loaders[usize::from(slot.index())][0].is_some() {
            return Err(denied());
        }
        Ok(())
    }

    fn check_misc(&self, new: &[u8]) -> Option<Guard> {
        let old = Bl2Record::strict(&self.misc).ok()?;
        if new.len() != LEB
            || new[..RECORD_AT + 5] != self.misc[..RECORD_AT + 5]
            || new[READ_LEN - 1..] != self.misc[READ_LEN - 1..]
        {
            return None;
        }
        let next = Bl2Record::decode(new).ok()?;
        match self.guard {
            Guard::Stable { slot, erased } => {
                let trial = slot.other();
                let ok = next == old.after(Change::Arm { trial })
                    && erased
                    && self.committed
                    && self.is_trial(trial, &self.image(trial));
                ok.then_some(Guard::Armed(trial))
            }
            Guard::Armed(trial)
            | Guard::Trial(trial)
            | Guard::Failed(trial)
            | Guard::Unproven(trial) => {
                let top = trial.other();
                if next == old.after(Change::Repair { top }) {
                    let same = matches!(self.guard, Guard::Armed(_) | Guard::Failed(_));
                    return Some(if same {
                        Guard::Stable {
                            slot: top,
                            erased: false,
                        }
                    } else {
                        Guard::Repaired {
                            slot: top,
                            erased: false,
                        }
                    });
                }
                (matches!(self.guard, Guard::Trial(_))
                    && self.committed
                    && next == old.after(Change::Commit { trial }))
                .then_some(Guard::Stable {
                    slot: trial,
                    erased: false,
                })
            }
            _ => None,
        }
    }

    fn assert_safe(&self) {
        let record = Bl2Record::strict(&self.misc).unwrap();
        for slot in Slot::ALL {
            let Entry {
                priority,
                successful,
                ..
            } = record.entry(slot);
            if successful && priority == bl2::TOP {
                let id = Fit::open(&self.image(slot)).unwrap().stamp.id;
                assert!(self.proven.contains(&id), "an unproven build is committed");
            }
        }
        let fresh = misc_leb(0, 0);
        assert_eq!(self.misc[..RECORD_AT], fresh[..RECORD_AT]);
        assert_eq!(self.misc[READ_LEN..], fresh[READ_LEN..]);
    }
}

struct Stamped;

impl Stamped {
    fn of(image: &[u8]) -> Option<Id> {
        crate::uboot_fit::Stamp::find(image).ok().map(|s| s.id)
    }
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

impl Flash for Board {
    fn guard(&mut self) -> io::Result<String> {
        if !self.linux {
            return Err(power_cut());
        }
        Ok(format!("{}\n", self.guard))
    }

    fn running(&mut self) -> io::Result<Option<Id>> {
        Ok(self.running)
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Ok(self.committed)
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        if self.torn.iter().any(|(torn, _)| *torn == slot) {
            return Err(io::Error::from_raw_os_error(EBADMSG));
        }
        Ok(self.image(slot))
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        if self.stable() != Some(slot.other()) || !self.committed {
            return Err(denied());
        }
        self.check_order(slot, leb)?;
        self.op(|b| {
            b.loaders[usize::from(slot.index())][leb] = None;
            b.torn.remove(&(slot, leb));
        })
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        if self.stable() != Some(slot.other()) || !self.committed {
            return Err(denied());
        }
        self.check_order(slot, leb)?;
        if leb == 0 {
            let mut image = self.image(slot);
            image[..LEB].copy_from_slice(data);
            if !self.is_trial(slot, &image) {
                return Err(denied());
            }
        }
        let data = data.to_vec();
        let tears = self.kind == Cut::Torn && self.cut == Some(self.ops);
        let done = self.op(|b| b.loaders[usize::from(slot.index())][leb] = Some(data.clone()));
        if tears {
            self.loaders[usize::from(slot.index())][leb] = Some(data);
            self.torn.insert((slot, leb));
        }
        done
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.misc.clone())
    }

    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()> {
        let next = self.check_misc(leb).ok_or_else(denied)?;
        let new = leb.to_vec();
        self.op(|b| {
            b.stale_misc = Some(std::mem::replace(&mut b.misc, new));
            b.guard = next;
        })?;
        self.stale_misc = None;
        self.assert_safe();
        Ok(())
    }

    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>> {
        Ok(self.reserves[index].clone())
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        if !matches!(self.guard, Guard::Stable { .. } | Guard::Repaired { .. }) {
            return Err(denied());
        }
        if self.worn {
            return Err(io::Error::other("worn"));
        }
        for i in 0..RESERVES {
            self.op(|b| b.reserves[i] = blank())?;
            if self.stable().is_some() {
                self.op(|b| b.reserves[i] = vec![0x5a; 4096])?;
                self.op(|b| b.reserves[i] = blank())?;
            }
        }
        if let Guard::Stable { erased, .. } | Guard::Repaired { erased, .. } = &mut self.guard {
            *erased = true;
        }
        Ok(())
    }

    fn bl2(&mut self, bytes: u32) -> io::Result<[[u8; 32]; BL2_COPIES]> {
        assert_eq!(bytes, bl2().bytes);
        let mut copies = [bl2().sha256; BL2_COPIES];
        if !self.bl2_good {
            copies[2][31] ^= 1;
        }
        Ok(copies)
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Ok(self.coprocessors)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stage(u8),
    Arm(u8, Slot),
    Boot,
    Confirm,
    Repair,
    Settle,
}

const DEVICE: [u8; 32] = [21; 32];
const CONTROLLER: [u8; 32] = [22; 32];

fn witness() -> Witness {
    Witness::new(
        SigningKey::from_bytes(&DEVICE),
        SigningKey::from_bytes(&CONTROLLER).verifying_key(),
    )
}

fn confirmed(board: &mut Board) -> Result<Confirmed, Refusal> {
    let mut witness = witness();
    let now = Instant::now();
    let status = Status::read(board)?;
    let signed = witness
        .statement([1; 16], [2; 32], status, now)
        .expect("a statement");
    let device = SigningKey::from_bytes(&DEVICE).verifying_key();
    let statement = Statement::open(&device, &[2; 32], &signed).expect("a valid statement");
    let signature = statement.confirm(&SigningKey::from_bytes(&CONTROLLER));
    let status = Status::read(board)?;
    Ok(witness.accept(&signature, &status, now).unwrap())
}

impl Board {
    fn fate(&self) -> Fate {
        self.running
            .and_then(|id| self.fates.get(&id).copied())
            .unwrap_or(Fate::Good)
    }

    fn run(&mut self, step: Step) -> Result<(), Refusal> {
        match step {
            Step::Stage(n) => stage(self, &build(n).manifest, &build(n).image),
            Step::Arm(n, slot) => arm(self, &build(n).manifest, slot),
            Step::Boot => {
                self.boot();
                Ok(())
            }
            Step::Confirm => {
                if self.fate() != Fate::Good || matches!(self.guard, Guard::Failed(_)) {
                    return Ok(());
                }
                let seen = confirmed(self)?;
                self.proven.insert(self.running.unwrap());
                commit(self, &seen).map(|_| ())
            }
            Step::Repair => {
                if matches!(self.guard, Guard::Trial(_)) {
                    repair(self)?;
                    self.boot();
                }
                Ok(())
            }
            Step::Settle => {
                let done = settle(self);
                if let Some(problem) = done.problem {
                    return Err(problem);
                }
                if done.restart {
                    self.boot();
                }
                Ok(())
            }
        }
    }

    fn update(&mut self, from: u8, to: u8) -> Result<(), Refusal> {
        let mut steps = vec![Step::Settle];
        if self.stable() == Some(Slot::B) {
            steps.extend([
                Step::Arm(from, Slot::A),
                Step::Boot,
                Step::Confirm,
                Step::Repair,
                Step::Settle,
            ]);
        }
        steps.extend([
            Step::Stage(to),
            Step::Arm(to, Slot::B),
            Step::Boot,
            Step::Confirm,
            Step::Repair,
            Step::Settle,
        ]);
        for step in steps {
            self.run(step)?;
        }
        Ok(())
    }

    fn recover(&mut self) {
        self.boot();
        for _ in 0..4 {
            let _ = self.run(Step::Settle);
            match self.guard.clone() {
                Guard::Trial(_) => {
                    let _ = self.run(Step::Confirm);
                    let _ = self.run(Step::Repair);
                }
                Guard::Stable { .. } => return,
                _ => self.boot(),
            }
        }
        panic!("not stable: {:?}", self.guard);
    }
}

fn runs(board: &Board, n: u8, slot: Slot) -> bool {
    board.stable() == Some(slot) && board.running == Some(build(n).manifest.loader(slot).id)
}

#[test]
fn updates_alternate_between_the_slots_and_leave_no_record_behind() {
    let mut board = Board::new();
    for n in 1..5 {
        board.update(n - 1, n).unwrap();
        assert!(runs(&board, n, Slot::B));
        assert!(board.reserves.iter().all(|r| *r == blank()));
        assert_eq!(
            board.untested_runs,
            usize::from(n) * 2 - 1,
            "one trial per new image"
        );
        if n > 1 {
            assert_eq!(board.image(Slot::A), build(n - 1).derived);
        }
    }
}

#[test]
fn a_bad_loader_falls_back_and_is_repaired() {
    for fate in [
        Fate::Unloadable,
        Fate::Hangs,
        Fate::Unreachable,
        Fate::Unconfirmed,
    ] {
        let mut board = Board::new();
        board.fates.insert(build(1).manifest.b.id, fate);
        board.update(0, 1).unwrap();
        assert!(runs(&board, 0, Slot::A), "{fate:?}");
        let record = Bl2Record::strict(&board.misc).unwrap();
        assert_eq!(record.encode()[5..7], [0x8f, 0x0e]);
        assert!(board.reserves.iter().all(|r| *r == blank()));
        board.update(0, 2).unwrap();
        assert!(runs(&board, 2, Slot::B), "{fate:?}");
        board.fates.insert(build(2).manifest.a.id, fate);
        let result = board.update(2, 3);
        assert!(matches!(result, Err(Refusal::WrongSlot)), "{result:?}");
        assert!(runs(&board, 2, Slot::B), "{fate:?}");
        assert_eq!(board.image(Slot::A), build(2).derived);
    }
}

fn cut_everywhere(prepared: &Board, from: u8, fate: Fate) -> usize {
    let mut cuts = 0;
    for (seen, kind) in [
        (Seen::Newest, Cut::Before),
        (Seen::Newest, Cut::After),
        (Seen::Newest, Cut::Torn),
        (Seen::Oldest, Cut::Before),
        (Seen::Oldest, Cut::After),
    ] {
        for at in 0.. {
            let mut board = prepared.clone();
            board.ops = 0;
            board.seen = seen;
            board.kind = kind;
            board.fates.insert(build(2).manifest.b.id, fate);
            board.cut = Some(at);
            let run = board.update(from, 2);
            board.cut = None;
            if board.ops <= at {
                run.unwrap();
                break;
            }
            cuts += 1;
            assert!(run.is_err(), "cut {at}");
            board.recover();
            board.assert_safe();
            let ok = Slot::ALL
                .into_iter()
                .any(|s| (0..3).any(|n| runs(&board, n, s)));
            assert!(ok, "cut {at} {fate:?} {seen:?}");
            let last = if runs(&board, 2, Slot::B) { 2 } else { from };
            assert!(fate == Fate::Good || last == from);
            board.update(last, 3).unwrap();
            assert!(runs(&board, 3, Slot::B), "cut {at} {fate:?} {seen:?}");
        }
    }
    cuts
}

#[test]
fn every_power_cut_ends_in_a_running_proven_loader() {
    let mut later = Board::new();
    later.update(0, 1).unwrap();
    let cuts: usize = std::thread::scope(|scope| {
        let mut runs = Vec::new();
        for (from, start) in [(0, &Board::new()), (1, &later)] {
            for fate in [Fate::Good, Fate::Hangs, Fate::Unreachable] {
                let start = start.clone();
                runs.push(scope.spawn(move || cut_everywhere(&start, from, fate)));
            }
        }
        runs.into_iter().map(|run| run.join().unwrap()).sum()
    });
    assert!(cuts > 400, "{cuts} cuts");
    println!("{cuts} power cuts");
}

#[test]
fn a_record_left_in_the_reserves_never_reaches_a_trial() {
    let mut board = Board::new();
    board.update(0, 1).unwrap();
    let exhausted = Bl2Record::decode(&misc_leb(0x8e, 0x0f)).unwrap();
    let mut page = blank();
    page[RECORD_AT..READ_LEN].copy_from_slice(&exhausted.encode());
    board.reserves = std::array::from_fn(|_| page.clone());
    board.run(Step::Stage(2)).unwrap_err();
    board.run(Step::Arm(1, Slot::A)).unwrap();
    assert!(board.reserves.iter().all(|r| *r == blank()));
    board.boot();
    assert_eq!(board.guard, Guard::Trial(Slot::A));

    let mut skipped = Board::new();
    skipped.run(Step::Stage(1)).unwrap();
    let old = skipped.misc.clone();
    let record = Bl2Record::strict(&old).unwrap();
    let armed = bl2::patched(&old, &record.after(Change::Arm { trial: Slot::B })).unwrap();
    assert!(skipped.put_misc(&armed).is_err());
    skipped.erase_reserves().unwrap();
    skipped.put_misc(&armed).unwrap();
}

#[test]
fn the_board_is_checked_before_staging_and_again_before_arming() {
    type Break = fn(&mut Board);
    let cases: [(Break, &str); 6] = [
        (|b| b.committed = false, "os-not-committed"),
        (|b| b.bl2_good = false, "unsupported-bl2"),
        (|b| b.coprocessors = false, "coprocessor-slots-differ"),
        (|b| b.running = Some([9; 32]), "running-loader-not-verified"),
        (
            |b| b.guard = Guard::None("volumes".into()),
            "guard none volumes",
        ),
        (|b| b.guard = Guard::Trial(Slot::B), "guard trial b"),
    ];
    for (damage, want) in cases {
        let mut board = Board::new();
        damage(&mut board);
        let before = board.clone();
        for step in [Step::Stage(1), Step::Arm(1, Slot::B)] {
            assert_eq!(board.run(step).unwrap_err().to_string(), want);
        }
        assert_eq!(board.ops, before.ops, "{want}");
        let mut board = Board::new();
        board.run(Step::Stage(1)).unwrap();
        let ops = board.ops;
        damage(&mut board);
        assert_eq!(
            board.run(Step::Arm(1, Slot::B)).unwrap_err().to_string(),
            want
        );
        assert_eq!(board.ops, ops, "{want}");
    }
}

#[test]
fn only_a_newer_build_of_the_same_keys_is_staged() {
    let mut board = Board::new();
    board.update(0, 3).unwrap();
    board.run(Step::Arm(3, Slot::A)).unwrap();
    board.boot();
    board.run(Step::Confirm).unwrap();
    assert_eq!(board.stable(), Some(Slot::A));
    let refused = |board: &mut Board, step| board.run(step).unwrap_err().to_string();
    assert_eq!(
        refused(&mut board, Step::Stage(2)),
        "older-than-the-running-loader"
    );
    assert_eq!(refused(&mut board, Step::Stage(3)), "already-running");
    assert_eq!(
        refused(&mut board, Step::Arm(4, Slot::B)),
        "loader-not-staged"
    );
    assert_eq!(refused(&mut board, Step::Arm(3, Slot::A)), "wrong-slot");
    let other = image(Slot::B, 9, "2026.10-9", 9, b"another key");
    let manifest = Manifest::describe(&other, vec![bl2()]).unwrap();
    assert!(matches!(
        stage(&mut board, &manifest, &other),
        Err(Refusal::Keys)
    ));
    assert!(matches!(
        stage(&mut board, &build(4).manifest, &other),
        Err(Refusal::Bundle(BundleError::Mismatch(_)))
    ));
}

#[test]
fn a_foreign_loader_is_never_overwritten() {
    let mut board = Board::new();
    let mut vendor = build(5).image.clone();
    let at = Fit::open(&vendor).unwrap();
    let stamp = at.payload.start + at.stamp.at;
    vendor[stamp..stamp + 16].fill(0);
    board.loaders[1] = split(&vendor);
    assert!(matches!(
        board.run(Step::Stage(1)),
        Err(Refusal::ForeignLoader)
    ));
    assert_eq!(board.image(Slot::B), vendor);
    assert!(matches!(
        Status::read(&mut board).unwrap().b,
        Held::Foreign(_)
    ));
}

#[test]
fn a_wrong_derived_loader_is_not_armed() {
    let mut board = Board::new();
    board.update(0, 1).unwrap();
    let mut manifest = build(1).manifest.clone();
    manifest.a.sha256[0] ^= 1;
    assert!(matches!(
        arm(&mut board, &manifest, Slot::A),
        Err(Refusal::Derived)
    ));
    assert!(matches!(
        arm(&mut board, &build(2).manifest, Slot::A),
        Err(Refusal::AnotherRunningBuild)
    ));
    assert_eq!(board.stable(), Some(Slot::B));
}

#[test]
fn a_lost_a_slot_is_derived_again_without_a_trial() {
    let mut board = Board::new();
    board.update(0, 1).unwrap();
    board.loaders[0][2] = None;
    let done = settle(&mut board);
    assert!(done.derived && done.problem.is_none());
    assert_eq!(board.image(Slot::A), build(1).derived);
    assert_eq!(board.stable(), Some(Slot::B));
    let ops = board.ops;
    assert!(!settle(&mut board).derived);
    assert_eq!(board.ops, ops);
}

#[test]
fn an_unreadable_slot_is_written_again() {
    let mut board = Board::new();
    board.torn.insert((Slot::B, 2));
    assert_eq!(
        Status::read(&mut board).unwrap().held(Slot::B),
        &Held::Unreadable
    );
    board.update(0, 1).unwrap();
    assert!(runs(&board, 1, Slot::B));

    board.torn.insert((Slot::A, 0));
    let status = Status::read(&mut board).unwrap();
    assert_eq!(status.held(Slot::A), &Held::Unreadable);
    assert_eq!(Status::parse(&status.text()), Some(status));
    let done = settle(&mut board);
    assert!(done.derived && done.problem.is_none());
    assert_eq!(board.image(Slot::A), build(1).derived);

    board.torn.insert((Slot::A, 3));
    board.run(Step::Arm(1, Slot::A)).unwrap();
    board.torn.insert((Slot::A, 3));
    board.boot();
    assert_eq!(board.guard, Guard::Failed(Slot::A));
    assert_eq!(settle(&mut board).rejected, Some(Slot::A));
    assert_eq!(board.stable(), Some(Slot::B));
    assert_eq!(board.image(Slot::A), build(1).derived);
}

#[test]
fn worn_reserves_do_not_stop_the_repair_of_the_a_slot() {
    let mut board = Board::new();
    board.update(0, 1).unwrap();
    board.loaders[0][2] = None;
    board.worn = true;
    board.reserves[1] = vec![0; 4096];
    let done = settle(&mut board);
    assert!(done.derived && !done.cleaned);
    assert!(matches!(done.problem, Some(Refusal::Reserves(_))));
    assert_eq!(board.image(Slot::A), build(1).derived);

    board.worn = false;
    board.run(Step::Arm(1, Slot::A)).unwrap();
    board.fates.insert(build(1).manifest.a.id, Fate::Hangs);
    board.boot();
    assert_eq!(board.guard, Guard::Failed(Slot::A));
    board.worn = true;
    let done = settle(&mut board);
    assert_eq!(done.rejected, Some(Slot::A));
    assert!(done.derived && !done.cleaned);
    assert!(matches!(done.problem, Some(Refusal::Reserves(_))));
    assert_eq!(board.stable(), Some(Slot::B));
}

#[test]
fn an_armed_loader_without_an_identity_is_repaired() {
    for slot in Slot::ALL {
        let mut board = Board::new();
        if slot == Slot::A {
            board.update(0, 1).unwrap();
        } else {
            board.run(Step::Stage(1)).unwrap();
        }
        board.run(Step::Arm(1, slot)).unwrap();
        board.boot();
        board.running = None;
        board.guard = board.classify();
        assert_eq!(board.guard, Guard::Unproven(slot));
        assert!(board.guard.undecided());
        let done = settle(&mut board);
        assert!(done.restart && done.problem.is_none());
        assert_eq!(done.rejected, Some(slot));
        let again = settle(&mut board);
        assert!(again.restart && again.rejected.is_none());
        board.boot();
        assert_eq!(board.stable(), Some(slot.other()));
        board.running = None;
        assert_eq!(board.classify(), Guard::None("no-build-id".into()));
    }
}

#[test]
fn a_confirmation_counts_once_and_only_for_the_state_it_names() {
    let mut board = Board::new();
    board.run(Step::Stage(1)).unwrap();
    board.run(Step::Arm(1, Slot::B)).unwrap();
    board.boot();
    let status = Status::read(&mut board).unwrap();
    assert_eq!(status.guard, Guard::Trial(Slot::B));
    assert_eq!(Status::parse(&status.text()), Some(status.clone()));
    let controller = SigningKey::from_bytes(&CONTROLLER);
    let device = SigningKey::from_bytes(&DEVICE).verifying_key();
    let now = Instant::now();
    let mut witness = witness();
    assert_eq!(
        witness.accept(&[0; 64], &status, now),
        Err(WitnessError::NothingPending)
    );
    let offer = |witness: &mut Witness| {
        let signed = witness
            .statement([1; 16], [2; 32], status.clone(), now)
            .unwrap();
        assert!(Statement::open(&device, &[3; 32], &signed).is_none());
        for at in (0..signed.len()).step_by(7) {
            let mut bad = signed.clone();
            bad[at] ^= 1;
            assert!(Statement::open(&device, &[2; 32], &bad).is_none());
        }
        Statement::open(&device, &[2; 32], &signed).unwrap()
    };
    let first = offer(&mut witness);
    let old = first.confirm(&controller);
    let second = offer(&mut witness);
    assert_eq!(
        witness.accept(&old, &status, now),
        Err(WitnessError::BadSignature)
    );
    assert_eq!(
        witness.accept(
            &second.confirm(&SigningKey::from_bytes(&DEVICE)),
            &status,
            now
        ),
        Err(WitnessError::BadSignature)
    );
    let mut changed = status.clone();
    changed.reserves[0] = None;
    assert_eq!(
        witness.accept(&second.confirm(&controller), &changed, now),
        Err(WitnessError::Changed)
    );
    assert_eq!(
        witness.accept(&second.confirm(&controller), &status, now),
        Err(WitnessError::NothingPending)
    );
    let third = offer(&mut witness);
    assert_eq!(
        witness.accept(&third.confirm(&controller), &status, now + CONFIRMATION_TTL),
        Err(WitnessError::Expired)
    );
    let last = offer(&mut witness);
    let seen = witness
        .accept(&last.confirm(&controller), &status, now)
        .unwrap();
    board.proven.insert(board.running.unwrap());
    let done = commit(&mut board, &seen).unwrap();
    assert_eq!(done.slot, Slot::B);
    assert!(done.cleaned.is_ok());
    assert!(matches!(
        commit(&mut board, &seen),
        Err(Refusal::Guard(Guard::Stable { .. }))
    ));
}

#[test]
fn guard_texts_round_trip() {
    for text in [
        "none top-not-running",
        "stable a",
        "stable b erased",
        "armed b",
        "trial a",
        "failed b",
        "unproven a",
        "repaired a",
        "repaired b erased",
    ] {
        assert_eq!(Guard::parse(text).unwrap().to_string(), text);
    }
    for text in [
        "",
        "none",
        "none ",
        "none A",
        "stable",
        "stable c",
        "stable  a",
        "trial a erased",
        "stable a erased ",
        "stable a clean",
        "unknown a",
    ] {
        assert_eq!(Guard::parse(text), None, "{text:?}");
    }
    let blocks = |text: &str| Guard::parse(text).unwrap().undecided();
    for text in ["armed a", "trial b", "unproven b", "none write-failed"] {
        assert!(blocks(text), "{text}");
    }
    for text in ["stable a", "failed b", "repaired a", "none top-not-running"] {
        assert!(!blocks(text), "{text}");
    }
}
