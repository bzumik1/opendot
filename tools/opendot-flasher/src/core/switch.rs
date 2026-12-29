use crate::api::{Action, Backend, Go, Outcome, Snapshot, Stop};
use crate::core::engine::Engine;
use crate::core::simple::{Setup, SimpleEngine};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::Duration;

const SLICE: Duration = Duration::from_millis(500);
const SHIFT: u32 = 40;

#[derive(Default)]
struct Front {
    expert: Option<Arc<Engine>>,
    turn: u64,
    language: Option<String>,
}

pub struct Switch {
    setup: Setup,
    expert: PathBuf,
    second: Option<PathBuf>,
    simple: Arc<SimpleEngine>,
    front: Mutex<Front>,
    gate: RwLock<()>,
    watch: Mutex<()>,
}

fn busy() -> Stop {
    Stop::new(
        "E_BUSY",
        "Another action is still running. Wait until it is done.",
    )
}

impl Switch {
    pub fn open(setup: Setup, expert: PathBuf, second: Option<PathBuf>) -> Outcome<Switch> {
        let simple = Arc::new(SimpleEngine::open(setup.clone())?);
        Ok(Switch {
            setup,
            expert,
            second,
            simple,
            front: Mutex::new(Front::default()),
            gate: RwLock::new(()),
            watch: Mutex::new(()),
        })
    }

    fn front(&self) -> MutexGuard<'_, Front> {
        self.front.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn current(&self) -> (Arc<dyn Backend>, u64) {
        let front = self.front();
        let backend: Arc<dyn Backend> = match &front.expert {
            Some(engine) => engine.clone(),
            None => self.simple.clone(),
        };
        (backend, front.turn)
    }

    fn watched(&self) -> MutexGuard<'_, ()> {
        self.watch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn look(&self) {
        let _watched = self.watched();
        let expert = self.front().expert.clone();
        match expert {
            Some(engine) => engine.look(),
            None => self.simple.look(),
        }
    }

    fn change(&self, to_expert: bool) -> Outcome<()> {
        let _watched = self.watched();
        let _gate = match self.gate.try_write() {
            Ok(gate) => gate,
            Err(TryLockError::Poisoned(poison)) => poison.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(busy()),
        };
        let mut front = self.front();
        match (&front.expert, to_expert) {
            (None, true) => {
                if self.simple.written() {
                    return Err(Stop::new(
                        "E_STATE",
                        "The installation has written to the Echo. Finish it or bring the Echo back first.",
                    ));
                }
                self.simple.release_link()?;
                front.expert = Some(Arc::new(Engine::open(
                    self.expert.clone(),
                    self.second.clone(),
                    self.setup.outside.hardware.clone(),
                    self.setup.plan.clone(),
                    self.setup.tuning.clone(),
                )?));
            }
            (Some(engine), false) => {
                if engine.opened_flash() {
                    return Err(Stop::new(
                        "E_STATE",
                        "The expert installation has opened the flash of the Echo. Finish it there.",
                    ));
                }
                front.expert = None;
            }
            _ => return Err(Stop::new("E_STATE", "This is already shown.")),
        }
        front.turn += 1;
        Ok(())
    }
}

impl Backend for Switch {
    fn snapshot(&self) -> Snapshot {
        let (backend, _) = self.current();
        let mut snapshot = backend.snapshot();
        snapshot.language = self.front().language.clone();
        snapshot
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let (backend, turn) = self.current();
        let inner = if seen >> SHIFT == turn {
            backend.wait(seen & ((1 << SHIFT) - 1), limit.min(SLICE))
        } else {
            backend.wait(0, Duration::ZERO)
        };
        (turn << SHIFT) | inner
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        match action {
            Action::Simple {
                run: Go::Expert, ..
            } => self.change(true).map(|()| None),
            Action::Simple { run: Go::Home, .. } => self.change(false).map(|()| None),
            Action::Language { code } => {
                self.simple.act(Action::Language { code: code.clone() })?;
                let mut front = self.front();
                front.language = Some(code);
                front.turn += 1;
                Ok(None)
            }
            action => {
                let _gate = match self.gate.try_read() {
                    Ok(gate) => gate,
                    Err(TryLockError::Poisoned(poison)) => poison.into_inner(),
                    Err(TryLockError::WouldBlock) => return Err(busy()),
                };
                self.current().0.act(action)
            }
        }
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        let _gate = self.gate.try_read().map_err(|_| busy())?;
        self.current().0.put_file(role, size, body)
    }

    fn stop_waiting(&self) {
        self.simple.stop_waiting();
    }

    fn wifi_allowed(&self) -> bool {
        self.front()
            .expert
            .as_ref()
            .is_some_and(|engine| engine.wifi_allowed())
    }

    fn nudge(&self, action: &Action) -> bool {
        self.current().0.nudge(action)
    }
}
