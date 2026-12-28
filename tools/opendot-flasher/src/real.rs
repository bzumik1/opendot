use crate::api::{Hardware, Outcome};
use crate::core::engine::Engine;
use crate::core::od1::Tuning;
use crate::core::plan::Plan;
use crate::core::release::Curl;
use crate::core::simple::outside::SystemClock;
use crate::core::simple::{FREE_NEEDED, Outside, PROBE_BYTES, Setup};
use crate::core::switch::Switch;
use crate::hardware::disks::SystemDisks;
use crate::hardware::reach::SshReach;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

const LOOK: Duration = Duration::from_millis(1500);
const SIMPLE_JOURNAL: &str = "simple.json";
const EXPERT_JOURNAL: &str = "session.json";
const FLOOR: &str = "floor";

pub struct Paths {
    pub session: PathBuf,
    pub second: Option<PathBuf>,
}

pub struct Folders {
    pub simple: PathBuf,
    pub expert: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum View {
    Simple,
    Expert,
}

pub trait Look: Send + Sync + 'static {
    fn look(&self);
}

impl Look for Engine {
    fn look(&self) {
        Engine::look(self);
    }
}

impl Look for Switch {
    fn look(&self) {
        Switch::look(self);
    }
}

pub fn open(paths: Paths, hardware: Arc<dyn Hardware>) -> Outcome<Arc<Engine>> {
    Ok(Arc::new(Engine::open(
        paths.session,
        paths.second,
        hardware,
        Arc::new(Plan::shipped()),
        Tuning::default(),
    )?))
}

enum Record {
    Missing,
    Unreadable,
    Read(serde_json::Value),
}

fn record(folder: &Path, name: &str) -> Record {
    match std::fs::read(folder.join(name)) {
        Ok(text) => serde_json::from_slice(&text).map_or(Record::Unreadable, Record::Read),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Record::Missing,
        Err(_) => Record::Unreadable,
    }
}

fn simple_written(folder: &Path) -> bool {
    match record(folder, SIMPLE_JOURNAL) {
        Record::Missing => false,
        Record::Unreadable => true,
        Record::Read(journal) => journal["written"] == true,
    }
}

fn expert_begun(folder: &Path) -> bool {
    if folder.join("backup").join("manifest.json").is_file() {
        return true;
    }
    match record(folder, EXPERT_JOURNAL) {
        Record::Missing => false,
        Record::Unreadable => true,
        Record::Read(journal) => {
            journal["position"].as_u64().is_some_and(|at| at > 0) || !journal["rollback"].is_null()
        }
    }
}

pub fn choose(named: Option<PathBuf>, data: &Path, files_named: bool) -> (View, Folders) {
    let folders = |simple: PathBuf, expert: PathBuf| Folders { simple, expert };
    let beside = data.join("simple");
    if let Some(named) = named {
        if named.join(SIMPLE_JOURNAL).is_file() {
            let expert = named.join("expert");
            return (View::Simple, folders(named, expert));
        }
        if files_named || named.join(EXPERT_JOURNAL).is_file() {
            return (View::Expert, folders(beside, named));
        }
        let expert = named.join("expert");
        return (View::Simple, folders(named, expert));
    }
    let expert = data.join("session");
    let view = if files_named || (!simple_written(&beside) && expert_begun(&expert)) {
        View::Expert
    } else {
        View::Simple
    };
    (view, folders(beside, expert))
}

pub fn simple_setup(session: PathBuf, data: &Path, hardware: Arc<dyn Hardware>) -> Setup {
    let floor = data.join(FLOOR);
    Setup {
        session,
        floor,
        plan: Arc::new(Plan::shipped()),
        tuning: Tuning::default(),
        outside: Outside {
            hardware,
            fetch: Arc::new(Curl::default()),
            reach: Arc::new(SshReach::default()),
            clock: Arc::new(SystemClock),
            disks: Arc::new(SystemDisks::default()),
        },
        free_needed: FREE_NEEDED,
        probe_bytes: PROBE_BYTES,
        observer: None,
    }
}

pub fn watch<T: Look>(target: &Arc<T>) {
    watch_every(target, LOOK);
}

pub fn watch_every<T: Look>(target: &Arc<T>, every: Duration) {
    let target: Weak<T> = Arc::downgrade(target);
    thread::spawn(move || {
        while let Some(target) = target.upgrade() {
            target.look();
            drop(target);
            thread::sleep(every);
        }
    });
}
