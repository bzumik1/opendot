mod backup;
mod install;
pub mod journal;
pub mod outside;
mod restore;
mod start;

use crate::api::{
    Action, Backend, Busy, Copied, Go, Hardware, LinkKind, Outcome, Part, Plug, PlugPhase,
    ProblemKind, ReleaseState, ReserveState, Screen, Simple, SimpleDisk, SimpleProblem,
    SimpleResult, SimpleWork, Snapshot, Stop,
};
use crate::core::bytes::{nonce, sha};
use crate::core::engine::placeholder;
use crate::core::fastboot::Fastboot;
use crate::core::keys::read_api_key;
use crate::core::od1::{JobResult, Od1, Tuning};
use crate::core::plan::Plan;
use crate::core::release::{Fetch, Release};
use crate::core::store::Store;
pub use journal::Phase;
use journal::{API_KEY, Journal, Reserve, Restart, SecondState};
use outside::{Clock, Disks, Reach};
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const CONFIRM: [&str; 6] = ["unit", "cable", "only", "power", "stay", "loss"];
pub const FREE_NEEDED: u64 = 4 << 30;
pub const PROBE_BYTES: usize = 1 << 20;
const DETAILS: usize = 100;

#[derive(Clone)]
pub struct Outside {
    pub hardware: Arc<dyn Hardware>,
    pub fetch: Arc<dyn Fetch + Send + Sync>,
    pub reach: Arc<dyn Reach>,
    pub clock: Arc<dyn Clock>,
    pub disks: Arc<dyn Disks>,
}

pub type Observer = Arc<dyn Fn(&Store, Phase) + Send + Sync>;

#[derive(Clone)]
pub struct Setup {
    pub session: PathBuf,
    pub plan: Arc<Plan>,
    pub tuning: Tuning,
    pub outside: Outside,
    pub floor: PathBuf,
    pub free_needed: u64,
    pub probe_bytes: usize,
    pub observer: Option<Observer>,
}

struct Shared {
    state: Mutex<(Snapshot, u64)>,
    changed: Condvar,
    pressed: AtomicBool,
    keyed: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, (Snapshot, u64)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        let mut guard = self.lock();
        change(&mut guard.0);
        guard.1 += 1;
        self.changed.notify_all();
    }
}

struct Loader {
    store: Arc<Store>,
    release: Mutex<Option<Release>>,
    notes: Mutex<Vec<String>>,
}

struct Core {
    setup: Setup,
    shared: Arc<Shared>,
    loader: Arc<Loader>,
    stop: Arc<AtomicBool>,
    journal: Journal,
    view: Simple,
    link: Option<Od1>,
    boot: Option<String>,
    confirmed: Option<String>,
    settled: Option<(String, JobResult)>,
    pipe: Option<Fastboot>,
    planned: bool,
    unsure: bool,
    reconcile: bool,
    asking: bool,
    given: bool,
    absent: bool,
    judged: bool,
    certain: bool,
    bar: (u32, u32),
    restored: u32,
    loading: Option<JoinHandle<()>>,
}

pub struct SimpleEngine {
    shared: Arc<Shared>,
    core: Mutex<Core>,
    stop: Arc<AtomicBool>,
    store: Arc<Store>,
    plan: Arc<Plan>,
}

impl Drop for SimpleEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let core = self.core.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = core.loading.take() {
            let _ = thread.join();
        }
    }
}

fn broken() -> Stop {
    Stop::new(
        "E_UNEXPECTED",
        "Something went wrong inside the program. Close it and open it again.",
    )
}

fn state(text: &str) -> Stop {
    Stop::new("E_STATE", text)
}

fn guard(plan: &Plan) -> Outcome<()> {
    if plan.release_keys.is_empty() {
        return Err(Stop::new(
            "E_RELEASE",
            "There is no official OpenDot release for this installer yet, so the simple installation cannot install anything.",
        ));
    }
    Ok(())
}

fn stage_of(phase: Phase) -> u32 {
    match phase {
        Phase::Check => 1,
        Phase::Connect => 2,
        phase if phase <= Phase::Second => 3,
        _ => 4,
    }
}

fn band(phase: Phase) -> (u32, u32) {
    match phase {
        Phase::Read => (0, 940),
        Phase::Identify => (940, 955),
        Phase::Save => (955, 975),
        Phase::Second => (975, 1000),
        Phase::Accept => (0, 60),
        Phase::Cycle2 => (60, 80),
        Phase::Open => (80, 90),
        Phase::VerifyFactory => (90, 160),
        Phase::Access => (160, 175),
        Phase::Provision => (175, 190),
        Phase::Baseline => (190, 205),
        Phase::SystemB => (205, 340),
        Phase::BootB => (340, 375),
        Phase::Record1 => (375, 385),
        Phase::SystemA => (385, 520),
        Phase::BootA => (520, 555),
        Phase::Record2 => (555, 565),
        Phase::VerifyAll => (565, 650),
        Phase::RamUboot => (650, 665),
        Phase::DryRun => (665, 670),
        Phase::Cycle3 => (670, 690),
        Phase::Reopen => (690, 725),
        Phase::VerifyAgain => (725, 810),
        Phase::Pair => (810, 830),
        Phase::VerifyPair => (830, 845),
        Phase::Close => (845, 850),
        Phase::Cycle4 => (850, 880),
        Phase::FirstReport => (880, 930),
        Phase::Trial => (930, 1000),
        Phase::Done | Phase::Restored => (1000, 1000),
        Phase::Check | Phase::Connect | Phase::Form | Phase::Restore | Phase::Cleanup => (0, 0),
    }
}

fn overall(phase: Phase, part: Part, done: u64, total: u64, restored: u32) -> u32 {
    let share = |from: u32, to: u32| {
        let part = done
            .min(total)
            .saturating_mul(u64::from(to - from))
            .checked_div(total)
            .unwrap_or(0);
        from + part as u32
    };
    match (phase, part) {
        (Phase::Read, Part::Reading) => share(0, 470),
        (Phase::Read, Part::ReadingAgain) => share(470, 940),
        (Phase::Cleanup, _) => 1000,
        (Phase::Restore, Part::Verify) => share(800, 1000),
        (Phase::Restore, _) => restored.saturating_mul(100).min(800),
        (_, Part::Reading | Part::ReadingAgain) => band(phase).0,
        _ => {
            let (from, to) = band(phase);
            share(from, to)
        }
    }
}

#[doc(hidden)]
pub fn holds_a_session(root: &std::path::Path) -> Outcome<bool> {
    let unread = |_| Stop::new("E_FILE", "The session folder could not be read.");
    for entry in std::fs::read_dir(root).map_err(unread)? {
        let name = entry.map_err(unread)?.file_name();
        let name = name.to_string_lossy();
        let left = ["dump-", "later-", "release"]
            .iter()
            .any(|start| name.starts_with(start))
            || name == "factory"
            || name == "unit";
        if left {
            return Ok(true);
        }
    }
    Ok(false)
}

impl SimpleEngine {
    pub fn open(setup: Setup) -> Outcome<SimpleEngine> {
        let store = Arc::new(Store::open_session(&setup.session)?);
        if store.open("session.json")?.is_some() {
            return Err(Stop::new(
                "E_SESSION",
                "This folder belongs to the expert installation. Choose another folder.",
            ));
        }
        let found = journal::read(&store)?;
        if found.is_none() && holds_a_session(store.root())? {
            return Err(Stop::new(
                "E_SESSION",
                "The record of the installation is missing from this folder.",
            ));
        }
        let resumed = found.is_some();
        let journal = found.unwrap_or_else(Journal::new);
        let mut snapshot = placeholder();
        snapshot.nonce = nonce();
        snapshot.folder = store.label().to_owned();
        snapshot.simple = Some(Simple::default());
        let shared = Arc::new(Shared {
            state: Mutex::new((snapshot, 0)),
            changed: Condvar::new(),
            pressed: AtomicBool::new(false),
            keyed: AtomicBool::new(false),
        });
        let loader = Arc::new(Loader {
            store,
            release: Mutex::new(None),
            notes: Mutex::new(Vec::new()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let mut core = Core {
            setup,
            shared: shared.clone(),
            loader,
            stop: stop.clone(),
            view: Simple {
                resumed,
                ..Simple::default()
            },
            link: None,
            boot: None,
            confirmed: None,
            settled: None,
            pipe: None,
            planned: false,
            unsure: resumed,
            reconcile: resumed && journal.written,
            asking: false,
            given: false,
            absent: false,
            judged: false,
            certain: false,
            bar: (0, 0),
            restored: 0,
            loading: None,
            journal,
        };
        if (Phase::Read..=Phase::Save).contains(&core.journal.phase)
            && let Some(problem) = &mut core.journal.problem
            && problem.code == "E_BACKUP"
            && !problem.checks.is_empty()
        {
            let checks = problem.checks.clone();
            let phase = core.journal.phase;
            let next = u32::from(phase == Phase::Read);
            let dump = core.journal.dump.saturating_sub(next);
            if phase == Phase::Save {
                problem.kind = ProblemKind::Retry;
            }
            core.discard_uncertain_unit(&checks, dump);
            if phase == Phase::Save {
                core.new_dump()?;
            }
        }
        if core.journal.restart.is_some() && core.journal.dump > 0 {
            if core.journal.restart != Some(Restart::Start) {
                core.journal.restart = None;
            }
            core.journal.nand_start = true;
        }
        if guard(&core.setup.plan).is_ok()
            && core.journal.phase == Phase::Form
            && core
                .journal
                .second
                .folder
                .as_ref()
                .is_some_and(|folder| !std::path::Path::new(folder).is_dir())
        {
            core.journal.second.state = SecondState::Lost;
            core.journal.second.folder = None;
            core.journal.phase = Phase::Second;
        }
        core.asking = core.journal.recovery && core.journal.phase != Phase::Restored;
        core.persist()?;
        core.rest();
        core.loading = core.load_in_background();
        let store = core.store();
        let plan = core.setup.plan.clone();
        Ok(SimpleEngine {
            shared,
            core: Mutex::new(core),
            stop,
            store,
            plan,
        })
    }

    fn lock(&self) -> Outcome<MutexGuard<'_, Core>> {
        match self.core.try_lock() {
            Ok(core) => Ok(core),
            Err(TryLockError::Poisoned(poison)) => Ok(poison.into_inner()),
            Err(TryLockError::WouldBlock) => Err(Stop::new(
                "E_BUSY",
                "Another action is still running. Wait until it is done.",
            )),
        }
    }

    pub fn look(&self) {
        if guard(&self.plan).is_ok()
            && let Ok(mut core) = self.core.try_lock()
            && core.view.screen == Screen::Second
        {
            let disks = core.disks();
            if core.view.disks != disks {
                core.view.disks = disks;
                core.publish();
            }
        }
    }

    pub fn written(&self) -> bool {
        self.core
            .try_lock()
            .map_or(true, |core| core.journal.written)
    }

    pub fn release_link(&self) -> Outcome<()> {
        let mut core = self.lock()?;
        core.drop_link();
        core.planned = false;
        Ok(())
    }

    pub fn stop_waiting(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn run(&self, rev: u64, go: Go) -> Outcome<Option<String>> {
        let mut core = self.lock()?;
        guard(&core.setup.plan)?;
        if rev != core.view.rev {
            return Err(state("The page was not up to date. Try again."));
        }
        let result = catch_unwind(AssertUnwindSafe(|| core.dispatch(go)));
        let result = result.unwrap_or_else(|_| {
            core.drop_link();
            Err(broken())
        });
        match result {
            Ok(()) => Ok(None),
            Err(stop) => Err(core.fail(stop)),
        }
    }

    fn reveal(&self) -> Outcome<Option<String>> {
        guard(&self.plan)?;
        if !self.shared.keyed.load(Ordering::SeqCst) {
            return Err(state("There is no key yet."));
        }
        let data = self.store.load(API_KEY, Some(256))?;
        let made = journal::read(&self.store)?.and_then(|mut found| found.files.remove(API_KEY));
        if made != Some(sha(&data)) {
            return Err(Stop::new(
                "E_HASH",
                "The key file changed on this computer.",
            ));
        }
        Ok(Some(read_api_key(&data)?.1))
    }
}

impl Backend for SimpleEngine {
    fn snapshot(&self) -> Snapshot {
        self.shared.lock().0.clone()
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let end = Instant::now() + limit;
        let mut guard = self.shared.lock();
        while guard.1 <= seen {
            let now = Instant::now();
            if now >= end {
                break;
            }
            guard = self
                .shared
                .changed
                .wait_timeout(guard, end - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        guard.1
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        match action {
            Action::Simple { rev, run } => self.run(rev, run),
            Action::Reveal => self.reveal(),
            Action::Language { code } => {
                if code.len() > 16 || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(Stop::new("E_ARGS", "This is not a language."));
                }
                self.shared
                    .update(|snapshot| snapshot.language = Some(code));
                Ok(None)
            }
            _ => Err(state("The simple installation does not do this.")),
        }
    }

    fn put_file(&self, _role: &str, _size: u64, _body: &mut dyn Read) -> Outcome<()> {
        Err(state("The simple installation takes no files."))
    }

    fn nudge(&self, action: &Action) -> bool {
        let Action::Simple {
            rev,
            run: Go::Unplugged { .. },
        } = action
        else {
            return false;
        };
        let guard = self.shared.lock();
        let waiting = guard.0.simple.as_ref().is_some_and(|simple| {
            simple.rev == *rev
                && simple.screen == Screen::Plug
                && simple
                    .plug
                    .is_some_and(|plug| plug.phase == PlugPhase::Unplug)
        });
        if waiting {
            self.shared.pressed.store(true, Ordering::SeqCst);
        }
        waiting
    }
}

impl Core {
    fn store(&self) -> Arc<Store> {
        self.loader.store.clone()
    }

    fn persist(&mut self) -> Outcome<()> {
        let store = self.store();
        journal::write(&store, &mut self.journal)?;
        self.observe(&store, self.journal.phase);
        Ok(())
    }

    fn observe(&self, store: &Store, phase: Phase) {
        if let Some(observer) = &self.setup.observer {
            observer(store, phase);
        }
    }

    fn advance(&mut self, phase: Phase) -> Outcome<()> {
        if phase < self.journal.phase {
            self.bar = (0, 0);
        }
        self.journal.phase = phase;
        self.persist()?;
        self.detail(&format!("{phase:?}"));
        self.publish();
        Ok(())
    }

    fn detail(&mut self, line: &str) {
        self.view.details.push(line.to_owned());
        if self.view.details.len() > DETAILS {
            self.view.details.remove(0);
        }
    }

    fn drop_link(&mut self) {
        self.link = None;
        self.boot = None;
        self.confirmed = None;
        self.pipe = None;
    }

    fn disks(&self) -> Vec<SimpleDisk> {
        if guard(&self.setup.plan).is_err() {
            return Vec::new();
        }
        let store = self.store();
        self.setup
            .outside
            .disks
            .list(store.root())
            .into_iter()
            .map(|disk| SimpleDisk {
                id: disk.id,
                name: disk.name,
                free: disk.free,
            })
            .collect()
    }

    fn interrupted(&self) -> bool {
        self.journal.write.is_some() || !self.journal.damaged.is_empty()
    }

    fn publish(&mut self) {
        let notes = std::mem::take(
            &mut *self
                .loader
                .notes
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for note in notes {
            self.detail(&note);
        }
        self.shared.keyed.store(
            self.journal.mac.is_some() && self.journal.restore.is_none(),
            Ordering::SeqCst,
        );
        let interrupted = self.interrupted();
        if let Some(problem) = &mut self.view.problem {
            problem.interrupted = interrupted;
        }
        let journal = &self.journal;
        let view = &mut self.view;
        view.stage = stage_of(journal.restore.as_ref().map_or(journal.phase, |b| b.from));
        view.can_restore = journal.written && journal.phase != Phase::Restored;
        view.untouched = !journal.attached && !journal.written;
        view.recovery = journal.recovery;
        view.restoring = journal.restore.is_some()
            && journal.phase != Phase::Restored
            && view.screen != Screen::Restore;
        view.copied = match journal.second.state {
            SecondState::None => Copied::None,
            SecondState::Done => Copied::Done,
            SecondState::Declined => Copied::Declined,
            SecondState::Lost => Copied::Lost,
        };
        let name = journal.mac.as_deref().map(start::host_name);
        view.result = journal.result.as_ref().map(|ending| SimpleResult {
            started: ending.started,
            reserve: match ending.reserve {
                Some(Reserve::Checked) => ReserveState::Checked,
                Some(Reserve::Unknown) => ReserveState::Unknown,
                None => ReserveState::Waiting,
            },
            name: name.unwrap_or_default(),
        });
        let mut next = view.clone();
        let mut guard = self.shared.lock();
        let previous = guard.0.simple.take().unwrap_or_default();
        next.release = previous.release.clone();
        let key = |simple: &Simple| {
            (
                simple.screen,
                simple.plug.map(|plug| plug.why),
                simple.problem.clone(),
            )
        };
        if key(&previous) != key(&next) {
            next.rev = previous.rev + 1;
        } else {
            next.rev = previous.rev;
        }
        view.rev = next.rev;
        guard.0.busy = next.work.map(|work| Busy {
            label: String::new(),
            done: work.done,
            total: work.total,
            danger: work.writing,
        });
        guard.0.link = if self.link.is_some() {
            LinkKind::Serial
        } else {
            LinkKind::None
        };
        guard.0.simple = Some(next);
        guard.1 += 1;
        self.shared.changed.notify_all();
    }

    fn screen(&mut self, screen: Screen) {
        self.view.screen = screen;
        self.view.plug = None;
        self.view.work = None;
        self.view.problem = None;
        self.view.disks = if screen == Screen::Second {
            self.disks()
        } else {
            Vec::new()
        };
        self.publish();
    }

    fn plug(&mut self, plug: Plug) {
        self.view.screen = Screen::Plug;
        self.view.plug = Some(plug);
        self.view.work = None;
        self.view.problem = None;
        self.publish();
    }

    fn work(&mut self, part: Part, done: u64, total: u64) {
        let writing = self.journal.write.is_some();
        self.view.screen =
            if self.journal.restore.is_some() && self.journal.phase == Phase::Restored {
                Screen::Restored
            } else {
                Screen::Working
            };
        self.view.plug = None;
        self.view.problem = None;
        let phase = self.journal.phase;
        let stage = stage_of(
            self.journal
                .restore
                .as_ref()
                .map_or(phase, |back| back.from),
        );
        let mut at = overall(phase, part, done, total, self.restored);
        if self.bar.0 == stage {
            at = at.max(self.bar.1);
        }
        self.bar = (stage, at);
        self.view.work = Some(SimpleWork {
            part,
            done,
            total,
            overall: at,
            writing,
        });
        self.publish();
    }

    fn stopped(&mut self, problem: SimpleProblem) {
        self.bar = (0, 0);
        self.view.screen = Screen::Stopped;
        self.view.plug = None;
        self.view.work = None;
        self.view.problem = Some(problem);
        self.publish();
    }

    fn rest(&mut self) {
        if let Some(problem) = self.journal.problem.clone() {
            return self.stopped(problem);
        }
        if self.journal.recovery && self.journal.phase != Phase::Restored {
            self.asking = true;
        }
        if self.asking {
            return self.screen(Screen::Restore);
        }
        match self.journal.phase {
            Phase::Check => self.screen(Screen::Check),
            Phase::Read if self.journal.dump == 0 => self.screen(Screen::Backup),
            Phase::Second => self.screen(Screen::Second),
            Phase::Form => self.screen(Screen::Install),
            Phase::Done => self.screen(Screen::Done),
            Phase::Restored => self.screen(Screen::Restored),
            _ => self.stopped(SimpleProblem {
                code: "E_STATE".to_owned(),
                kind: ProblemKind::Retry,
                checks: Vec::new(),
                interrupted: false,
            }),
        }
    }

    fn fail(&mut self, stop: Stop) -> Stop {
        if self.link.as_ref().is_some_and(Od1::is_lost) {
            self.drop_link();
        }
        let written = self.journal.written;
        let open = self.journal.write.is_some();
        let restoring = self.journal.restore.is_some();
        let lost = matches!(stop.code.as_str(), "E_LINK" | "E_TIMEOUT" | "E_NOJOB");
        let asks = matches!(
            stop.code.as_str(),
            "E_ARGS" | "E_CONFIRM" | "E_STATE" | "E_DISK" | "E_SILENT"
        );
        if asks && self.view.screen == Screen::Stopped {
            return stop;
        }
        let kind = match stop.code.as_str() {
            "E_DEVICE" | "E_ADDRESS" | "E_RETURN" => ProblemKind::Help,
            "E_BL2" | "E_POWER" | "E_TOOL" => ProblemKind::Plug,
            "E_BACKUP" if written => ProblemKind::Help,
            "E_FLASH" | "E_FLASHSTATE" | "E_DRYRUN" | "E_KEYS"
                if written && !restoring && !lost =>
            {
                ProblemKind::Restore
            }
            _ => ProblemKind::Retry,
        };
        let kind = if open && lost && self.absent {
            ProblemKind::Plug
        } else if open && lost {
            ProblemKind::Retry
        } else {
            kind
        };
        let problem = SimpleProblem {
            code: stop.code.clone(),
            kind,
            checks: Vec::new(),
            interrupted: false,
        };
        let problem = match self.view.problem.take() {
            Some(found) if !found.checks.is_empty() && found.code == stop.code => found,
            _ => problem,
        };
        self.detail(&format!("stopped: {}", stop.code));
        let asks = asks || self.journal.phase == Phase::Form || self.journal.phase == Phase::Second;
        if asks && !restoring {
            self.rest_with(problem);
            return stop;
        }
        let lasting = match problem.kind {
            ProblemKind::Restore => true,
            ProblemKind::Help => problem.code != "E_DEVICE" || !problem.checks.is_empty(),
            ProblemKind::Retry => problem.code == "E_BACKUP" && !problem.checks.is_empty(),
            _ => false,
        };
        self.journal.problem = lasting.then(|| problem.clone());
        if let Err(error) = self.persist() {
            return error;
        }
        self.stopped(problem);
        stop
    }

    fn rest_with(&mut self, problem: SimpleProblem) {
        self.rest();
        if self.view.screen != Screen::Stopped {
            self.view.problem = Some(problem);
            self.publish();
        }
    }

    fn dispatch(&mut self, go: Go) -> Outcome<()> {
        let phase = self.journal.phase;
        let problem = self.view.problem.as_ref().map(|problem| problem.kind);
        let stopped = self.view.screen == Screen::Stopped;
        self.given = false;
        self.absent = false;
        match go {
            Go::Check { confirm } => {
                if phase != Phase::Check {
                    return Err(state("This was already confirmed."));
                }
                if !CONFIRM.iter().all(|id| confirm.iter().any(|c| c == id)) {
                    return Err(Stop::new("E_CONFIRM", "Confirm every point first."));
                }
                self.space()?;
                self.release()?;
                self.advance(Phase::Connect)?;
            }
            Go::Unplugged { sure } => {
                if !stopped || problem != Some(ProblemKind::Plug) {
                    return Err(state("No power cycle is asked for now."));
                }
                if self.interrupted() && !sure {
                    return Err(Stop::new(
                        "E_CONFIRM",
                        "A write was interrupted. Confirm that the power is really to be cut.",
                    ));
                }
                self.release()?;
                self.journal.problem = None;
                self.drop_link();
                if self.journal.write.is_some() {
                    self.journal.nand_start = true;
                    self.persist()?;
                }
                self.planned = true;
                self.given = true;
                if self.journal.restart != Some(Restart::Start)
                    && !matches!(phase, Phase::Cycle2 | Phase::Cycle3 | Phase::Cycle4)
                {
                    self.plug_cycle(self.again())?;
                }
            }
            Go::Backup => {
                if phase != Phase::Read || self.journal.dump != 0 {
                    return Err(state("The backup is not the next step."));
                }
                self.release()?;
                self.journal.dump = 1;
                self.persist()?;
            }
            Go::Second { disk } => {
                if phase != Phase::Second {
                    return Err(state("No second copy is offered now."));
                }
                self.release()?;
                self.second_copy(&disk)?;
            }
            Go::SecondSkip => {
                if phase != Phase::Second {
                    return Err(state("No second copy is offered now."));
                }
                self.release()?;
                self.journal.second.state = SecondState::Declined;
                self.journal.second.folder = None;
                self.advance(Phase::Form)?;
            }
            Go::Install { ssid, password } => {
                if phase != Phase::Form {
                    return Err(state("The installation cannot be started now."));
                }
                self.release()?;
                self.form(&ssid, &password)?;
            }
            Go::RestoreAsk => {
                if !self.view.can_restore {
                    return Err(state(
                        "Nothing was written, so there is nothing to bring back.",
                    ));
                }
                self.asking = true;
                self.screen(Screen::Restore);
                return Ok(());
            }
            Go::Restore { sure } => {
                if !self.asking && self.journal.restore.is_none() {
                    return Err(state("The way back was not asked for."));
                }
                if !sure {
                    return Err(Stop::new("E_CONFIRM", "Confirm the way back."));
                }
                self.release()?;
                self.asking = false;
                self.begin_restore()?;
            }
            Go::RestoreCancel => {
                self.asking = false;
                self.rest();
                return Ok(());
            }
            Go::Retry if self.view.screen == Screen::Check => {
                let refused = self
                    .shared
                    .lock()
                    .0
                    .simple
                    .as_ref()
                    .is_some_and(|simple| simple.release.state == ReleaseState::Refused);
                if !refused {
                    return Err(state("There is nothing to try again."));
                }
                self.loading = self.load_in_background();
                return Ok(());
            }
            Go::Retry => {
                let plug = problem == Some(ProblemKind::Plug);
                if !stopped || !(plug || problem == Some(ProblemKind::Retry)) {
                    return Err(state("There is nothing to try again."));
                }
                self.release()?;
                if plug {
                    let joined = self.join().is_ok();
                    self.drop_link();
                    if !joined {
                        return Err(Stop::new("E_SILENT", "The Echo did not answer."));
                    }
                }
                self.journal.problem = None;
            }
            Go::Expert | Go::Home => {
                return Err(state("This is not possible here."));
            }
        }
        self.run()
    }

    fn run(&mut self) -> Outcome<()> {
        loop {
            guard(&self.setup.plan)?;
            if self.stop.load(Ordering::SeqCst) {
                return Err(state("The program is closing."));
            }
            match self.journal.phase {
                Phase::Check | Phase::Second | Phase::Form | Phase::Done | Phase::Restored => break,
                Phase::Read if self.journal.dump == 0 => break,
                Phase::Connect => self.connect()?,
                Phase::Read => self.read()?,
                Phase::Identify => self.identify()?,
                Phase::Save => self.save()?,
                Phase::Accept => self.accept()?,
                Phase::Cycle2 => self.cycle2()?,
                Phase::Open => self.open_unit()?,
                Phase::VerifyFactory => self.verify_step(Phase::Access)?,
                Phase::Access => self.access()?,
                Phase::Provision => self.provision()?,
                Phase::Baseline => self.baseline()?,
                Phase::SystemB | Phase::BootB | Phase::SystemA | Phase::BootA => {
                    self.write_image()?
                }
                Phase::Record1 | Phase::Record2 => self.write_record()?,
                Phase::VerifyAll => self.verify_step(Phase::RamUboot)?,
                Phase::RamUboot => self.ram_uboot()?,
                Phase::DryRun => self.dry_run()?,
                Phase::Cycle3 => self.cycle3()?,
                Phase::Reopen => self.reopen()?,
                Phase::VerifyAgain => self.verify_step(Phase::Pair)?,
                Phase::Pair => self.pair()?,
                Phase::VerifyPair => self.verify_pair()?,
                Phase::Close => self.close()?,
                Phase::Cycle4 => self.cycle4()?,
                Phase::FirstReport => self.first_report()?,
                Phase::Trial => self.trial()?,
                Phase::Restore => self.restore()?,
                Phase::Cleanup => self.cleanup()?,
            }
        }
        self.rest();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_never_goes_back_over_a_whole_stage() {
        for stage in [3, 4] {
            let mut last = 0;
            for phase in Phase::ALL
                .into_iter()
                .filter(|p| stage_of(*p) == stage && *p <= Phase::Done)
            {
                let parts: &[Part] = if phase == Phase::Read {
                    &[Part::Reading, Part::ReadingAgain]
                } else {
                    &[Part::Verify]
                };
                for part in parts {
                    for done in 0..=4 {
                        let at = overall(phase, *part, done, 4, 0);
                        assert!(at >= last && at <= 1000, "{phase:?} {at} {last}");
                        last = at;
                    }
                }
            }
            assert_eq!(last, 1000);
        }
        assert_eq!(overall(Phase::Read, Part::Reading, 1, 1, 0), 470);
        assert_eq!(overall(Phase::Read, Part::ReadingAgain, 1, 1, 0), 940);
        assert_eq!(overall(Phase::Cycle4, Part::Starting, 0, 0, 0), 850);
    }

    #[test]
    fn phases_follow_in_order() {
        for (index, phase) in Phase::ALL.into_iter().enumerate() {
            assert_eq!(phase as usize, index);
        }
        assert_eq!(Phase::Restored.next(), Phase::Restored);
    }
}
