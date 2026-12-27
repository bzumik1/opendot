mod echo;
mod samples;

pub use echo::Echo;

use crate::api::{
    Action, Back, Backend, DemoState, Hardware, KeyMode, Mode, Outcome, Play, Published, Scenario,
    Snapshot, Stop,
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
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::sleep;
use std::time::Duration;

pub const PACE: Duration = Duration::from_millis(25);
const FOLDER: &str = "Demo session, removed when the demo ends";
const SECOND: &str = "Demo copy, removed when the demo ends";

struct Session {
    engine: Engine,
    echo: Arc<Echo>,
    scenario: Scenario,
    base: u64,
    folder: PathBuf,
}

pub struct Demo {
    dir: PathBuf,
    pace: Duration,
    session: RwLock<Arc<Session>>,
    count: Mutex<u32>,
}

fn no_folder(error: std::io::Error) -> Stop {
    Stop::new(
        "E_FILE",
        format!("The folder of the demo cannot be made: {error}"),
    )
}

fn start(folder: PathBuf, pace: Duration, scenario: Scenario, base: u64) -> Outcome<Session> {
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
        base,
        folder,
    })
}

impl Demo {
    pub fn open(parent: &Path, pace: Duration, scenario: Scenario) -> Outcome<Demo> {
        let dir = parent.join(format!("opendot-flasher-demo-{}", hex(&random(8))));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(no_folder)?;
        match start(dir.join("0"), pace, scenario, 0) {
            Ok(session) => Ok(Demo {
                dir,
                pace,
                session: RwLock::new(Arc::new(session)),
                count: Mutex::new(0),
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
        for _ in 0..20 {
            if fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn echo(&self) -> Arc<Echo> {
        self.now().echo.clone()
    }

    fn now(&self) -> Arc<Session> {
        self.session
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn restart(&self, scenario: Scenario) -> Outcome<()> {
        let old = self.now();
        if old.engine.snapshot().busy.is_some() {
            return Err(Stop::new("E_BUSY", "Another action is still running."));
        }
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        let base = old.base + old.engine.wait(0, Duration::ZERO) + 1;
        let next = start(self.dir.join(count.to_string()), self.pace, scenario, base)?;
        *self.session.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(next);
        let _ = fs::remove_dir_all(&old.folder);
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
        let session = self.now();
        match play {
            Play::Files => self.files(&session).map(|()| None),
            Play::Answer => self.answer(&session).map(Some),
            Play::Trouble { trouble } => {
                session.echo.set_trouble(trouble);
                Ok(None)
            }
            Play::Restart { scenario } => self.restart(scenario).map(|()| None),
        }
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.close();
    }
}

impl Backend for Demo {
    fn snapshot(&self) -> Snapshot {
        let session = self.now();
        let samples = session.echo.samples();
        let mut snapshot = session.engine.snapshot();
        snapshot.seen = Bench(session.echo.clone()).seen();
        snapshot.folder = FOLDER.to_owned();
        snapshot.second = Some(SECOND.to_owned());
        snapshot.demo = Some(DemoState {
            scenario: session.scenario,
            trouble: session.echo.trouble(),
            mac: samples.mac.clone(),
            published: Published {
                a: sha(&samples.uboots[0]),
                b: sha(&samples.uboots[1]),
            },
        });
        snapshot
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let session = self.now();
        session.base
            + session
                .engine
                .wait(seen.saturating_sub(session.base), limit)
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        match action {
            Action::Demo { play } => self.play(play),
            other => self.now().engine.act(other),
        }
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        self.now().engine.put_file(role, size, body)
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
