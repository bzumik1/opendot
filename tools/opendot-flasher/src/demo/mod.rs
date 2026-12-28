mod echo;
mod samples;
mod unit;

pub use echo::Echo;

use crate::api::{
    Action, Back, Backend, DemoState, Fault, Go, Hardware, KeyMode, Mode, Outcome, Play,
    ProblemKind, Published, ReleaseState, Scenario, Screen, Snapshot, Stop,
};
use crate::core::bytes::{hex, random, sha};
use crate::core::engine::Engine;
use crate::core::keys::pkcs8_seed;
use crate::core::od1::Tuning;
use crate::core::plan::{Slot, StepKind, TrialCommand};
use crate::serve::Wifi;
use echo::Bench;
use samples::Samples;
use std::fs;
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use unit::Guided;

pub const PACE: Duration = Duration::from_millis(25);
pub const FASTEST: u32 = 60;
const FOLDER: &str = "Demo session, removed when the demo ends";
const SECOND: &str = "Demo copy, removed when the demo ends";
const SHIFT: u32 = 40;
const SLICE: Duration = Duration::from_millis(500);
const WIND_DOWN: Duration = Duration::from_secs(10);

struct Session {
    engine: Engine,
    echo: Arc<Echo>,
    scenario: Scenario,
    folder: PathBuf,
}

pub struct Demo {
    dir: PathBuf,
    pace: Duration,
    guided: RwLock<Arc<Guided>>,
    expert: RwLock<Option<Arc<Session>>>,
    turn: AtomicU64,
    count: Mutex<u32>,
    language: Mutex<Option<String>>,
}

fn no_folder(error: std::io::Error) -> Stop {
    Stop::new(
        "E_FILE",
        format!("The folder of the demo cannot be made: {error}"),
    )
}

fn start(folder: PathBuf, pace: Duration, scenario: Scenario) -> Outcome<Session> {
    for name in ["session", "second"] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder.join(name))
            .map_err(no_folder)?;
    }
    let echo = Echo::new(Samples::new(scenario)?, pace);
    let engine = Engine::open(
        folder.join("session"),
        Some(folder.join("second")),
        Arc::new(Bench(echo.clone())),
        Arc::new(echo.samples().plan.clone()),
        Tuning {
            poll: pace.max(Duration::from_millis(1)) * 4,
            ..Tuning::default()
        },
    )?;
    Ok(Session {
        engine,
        echo,
        scenario,
        folder,
    })
}

fn busy() -> Stop {
    Stop::new("E_BUSY", "Another action is still running.")
}

struct Flight<'a>(&'a Guided);

impl<'a> Flight<'a> {
    fn start(guided: &'a Guided) -> Flight<'a> {
        guided.flight.fetch_add(1, Ordering::SeqCst);
        Flight(guided)
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.0.flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn settle(guided: &Guided) {
    guided.room.cancel();
    guided.engine.stop_waiting();
    let end = Instant::now() + WIND_DOWN;
    let loading = || {
        guided
            .engine
            .snapshot()
            .simple
            .is_some_and(|simple| simple.release.state == ReleaseState::Loading)
    };
    while (guided.flight.load(Ordering::SeqCst) > 0 || loading()) && Instant::now() < end {
        sleep(Duration::from_millis(5));
    }
}

impl Demo {
    pub fn open(parent: &Path, pace: Duration) -> Outcome<Demo> {
        let dir = parent.join(format!("opendot-flasher-demo-{}", hex(&random(8))));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(no_folder)?;
        match Guided::open(dir.join("0"), Fault::None, 1) {
            Ok(guided) => Ok(Demo {
                dir,
                pace,
                guided: RwLock::new(Arc::new(guided)),
                expert: RwLock::new(None),
                turn: AtomicU64::new(0),
                count: Mutex::new(0),
                language: Mutex::new(None),
            }),
            Err(stop) => {
                let _ = fs::remove_dir_all(&dir);
                Err(stop)
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn close(&self) {
        settle(&self.guided());
        for _ in 0..20 {
            if fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                return;
            }
            sleep(Duration::from_millis(50));
        }
    }

    pub fn echo(&self) -> Arc<Echo> {
        match self.expert() {
            Some(session) => session.echo.clone(),
            None => self.guided().echo.clone(),
        }
    }

    fn guided(&self) -> Arc<Guided> {
        self.guided
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn expert(&self) -> Option<Arc<Session>> {
        self.expert
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_expert(&self, session: Option<Arc<Session>>) {
        *self.expert.write().unwrap_or_else(PoisonError::into_inner) = session;
        self.turn.fetch_add(1, Ordering::SeqCst);
    }

    fn language(&self) -> MutexGuard<'_, Option<String>> {
        self.language.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_folder(&self) -> PathBuf {
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        self.dir.join(count.to_string())
    }

    fn enter_expert(&self, scenario: Scenario) -> Outcome<()> {
        let session = start(self.next_folder(), self.pace, scenario)?;
        self.set_expert(Some(Arc::new(session)));
        Ok(())
    }

    fn to_expert(&self) -> Outcome<()> {
        if self.expert().is_some() {
            return Err(Stop::new("E_STATE", "This is already shown."));
        }
        let guided = self.guided();
        if guided.engine.written() {
            return Err(Stop::new(
                "E_STATE",
                "The installation has written to the Echo. Finish it or bring the Echo back first.",
            ));
        }
        guided.engine.release_link()?;
        self.enter_expert(Scenario::Ready)
    }

    fn to_home(&self) -> Outcome<()> {
        let Some(session) = self.expert() else {
            return Err(Stop::new("E_STATE", "This is already shown."));
        };
        if session.engine.opened_flash() {
            return Err(Stop::new(
                "E_STATE",
                "The expert installation has opened the flash of the Echo. Finish it there.",
            ));
        }
        self.set_expert(None);
        let _ = fs::remove_dir_all(&session.folder);
        Ok(())
    }

    fn restart(&self, scenario: Scenario, fault: Fault, speed: Option<u32>) -> Outcome<()> {
        if let Some(old) = self.expert() {
            if old.engine.snapshot().busy.is_some() {
                return Err(busy());
            }
            self.enter_expert(scenario)?;
            let _ = fs::remove_dir_all(&old.folder);
            return Ok(());
        }
        let old = self.guided();
        let speed = speed.unwrap_or(1).clamp(1, FASTEST);
        let next = Guided::open(self.next_folder(), fault, speed)?;
        settle(&old);
        let _ = fs::remove_dir_all(&old.folder);
        *self.guided.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(next);
        self.turn.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn files(&self, session: &Session) -> Outcome<()> {
        let samples = session.echo.samples();
        let snapshot = session.engine.snapshot();
        let put = |role: &str, data: &[u8]| {
            session
                .engine
                .put_file(role, data.len() as u64, &mut &data[..])
        };
        put("flasher", &samples.flasher)?;
        let plan = &samples.plan;
        let forward = snapshot.mode == Mode::Forward;
        if forward && snapshot.position <= plan.step_index("package")? {
            for (role, data) in &samples.release {
                put(role, data)?;
            }
            put("uboot_a", &samples.uboots[0])?;
            put("uboot_b", &samples.uboots[1])?;
        }
        if forward && snapshot.position <= plan.step_index("keys")? {
            let generated = snapshot
                .keys
                .as_ref()
                .is_some_and(|keys| keys.mode == KeyMode::Generate);
            let seed = if generated {
                let file = session.folder.join("session/keys/private/approver.pem");
                let text = fs::read_to_string(file).map_err(no_folder)?;
                Some(pkcs8_seed(&text)?)
            } else {
                for (name, data) in &samples.public {
                    put(&format!("public/{name}"), data)?;
                }
                None
            };
            put("approved", &samples.approved(seed.as_ref()))?;
        }
        Ok(())
    }

    fn answer(&self, session: &Session) -> Outcome<String> {
        let snapshot = session.engine.snapshot();
        if snapshot.mode == Mode::Rollback {
            if snapshot.rollback != Some(Back::Check) {
                return Err(Stop::new("E_STATE", "No report is asked for now."));
            }
            return session.echo.start(&snapshot.nonce, None);
        }
        let step = session
            .echo
            .samples()
            .plan
            .step_at(snapshot.position, snapshot.pair)
            .clone();
        if step.kind != StepKind::Report {
            return Err(Stop::new("E_STATE", "No report is asked for now."));
        }
        let trial = step.command.map(|command| match command {
            TrialCommand::TryA => Slot::A,
            TrialCommand::TryBHelper => Slot::B,
        });
        sleep(self.pace * 20);
        session.echo.start(&snapshot.nonce, trial)
    }

    fn play(&self, play: Play) -> Outcome<Option<String>> {
        if let Play::Restart {
            scenario,
            fault,
            speed,
        } = play
        {
            return self.restart(scenario, fault, speed).map(|()| None);
        }
        let Some(session) = self.expert() else {
            return Err(Stop::new("E_STATE", "This belongs to the expert view."));
        };
        match play {
            Play::Files => self.files(&session).map(|()| None),
            Play::Answer => self.answer(&session).map(Some),
            Play::Trouble { trouble } => {
                session.echo.set_trouble(trouble);
                Ok(None)
            }
            Play::Restart { .. } => Ok(None),
        }
    }

    fn guided_act(&self, action: Action) -> Outcome<Option<String>> {
        let guided = self.guided();
        let _flight = Flight::start(&guided);
        if let Action::Simple {
            run: Go::Unplugged { sure },
            rev,
        } = &action
        {
            let asked = guided.engine.snapshot().simple.is_some_and(|simple| {
                simple.rev == *rev
                    && simple.screen == Screen::Stopped
                    && (*sure
                        || simple
                            .problem
                            .is_some_and(|problem| problem.kind == ProblemKind::Plug))
            });
            if asked {
                guided.room.unplug();
            }
        }
        guided.engine.act(action)
    }

    fn guided_snapshot(&self) -> Snapshot {
        let guided = self.guided();
        let mut snapshot = guided.engine.snapshot();
        snapshot.demo = Some(DemoState {
            scenario: Scenario::Ready,
            trouble: None,
            mac: String::new(),
            published: Published {
                a: String::new(),
                b: String::new(),
            },
            fault: guided.room.fault(),
            speed: guided.room.speed(),
        });
        snapshot
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.close();
    }
}

impl Backend for Demo {
    fn snapshot(&self) -> Snapshot {
        let mut snapshot = match self.expert() {
            Some(session) => {
                let samples = session.echo.samples();
                let mut snapshot = session.engine.snapshot();
                snapshot.seen = Bench(session.echo.clone()).seen();
                snapshot.second = Some(SECOND.to_owned());
                snapshot.demo = Some(DemoState {
                    scenario: session.scenario,
                    trouble: session.echo.trouble(),
                    mac: samples.mac.clone(),
                    published: Published {
                        a: sha(&samples.uboots[0]),
                        b: sha(&samples.uboots[1]),
                    },
                    fault: Fault::None,
                    speed: 1,
                });
                snapshot
            }
            None => self.guided_snapshot(),
        };
        snapshot.folder = FOLDER.to_owned();
        snapshot.language = self.language().clone();
        snapshot
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let turn = self.turn.load(Ordering::SeqCst);
        let same = seen >> SHIFT == turn;
        let inner = if same { seen & ((1 << SHIFT) - 1) } else { 0 };
        let limit = if same {
            limit.min(SLICE)
        } else {
            Duration::ZERO
        };
        let inner = match self.expert() {
            Some(session) => session.engine.wait(inner, limit),
            None => self.guided().engine.wait(inner, limit),
        };
        (turn << SHIFT) | inner
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        match action {
            Action::Demo { play } => self.play(play),
            Action::Simple {
                run: Go::Expert, ..
            } => self.to_expert().map(|()| None),
            Action::Simple { run: Go::Home, .. } => self.to_home().map(|()| None),
            Action::Language { code } => {
                self.guided()
                    .engine
                    .act(Action::Language { code: code.clone() })?;
                *self.language() = Some(code);
                self.turn.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }
            other => match self.expert() {
                Some(session) => session.engine.act(other),
                None => self.guided_act(other),
            },
        }
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        match self.expert() {
            Some(session) => session.engine.put_file(role, size, body),
            None => self.guided().engine.put_file(role, size, body),
        }
    }

    fn stop_waiting(&self) {
        if self.expert().is_none() {
            self.guided().engine.stop_waiting();
        }
    }

    fn wifi_allowed(&self) -> bool {
        self.expert().is_some()
    }

    fn nudge(&self, action: &Action) -> bool {
        if self.expert().is_some() {
            return false;
        }
        match action {
            Action::Demo {
                play: Play::Restart { .. },
            } => {
                let guided = self.guided();
                guided.room.cancel();
                guided.engine.stop_waiting();
                false
            }
            Action::Simple {
                run: Go::Unplugged { .. },
                ..
            } => {
                let guided = self.guided();
                let taken = guided.engine.nudge(action);
                if taken {
                    guided.room.unplug();
                }
                taken
            }
            _ => false,
        }
    }
}

pub struct DemoWifi {
    pub pace: Duration,
}

impl Wifi for DemoWifi {
    fn provision(
        &self,
        ssid: &str,
        _password: &str,
        on_state: &mut dyn FnMut(&str),
    ) -> Outcome<()> {
        for state in ["device:OpenDot demo", "authorized", "provisioning"] {
            sleep(self.pace * 30);
            on_state(state);
        }
        sleep(self.pace * 60);
        if ssid == "wrong" {
            return Err(Stop::new("E_WIFI", "The Echo could not join this Wi-Fi."));
        }
        on_state("provisioned");
        Ok(())
    }
}
