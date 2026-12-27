use crate::api::{Hardware, Outcome};
use crate::core::engine::Engine;
use crate::core::od1::Tuning;
use crate::core::plan::Plan;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

const LOOK: Duration = Duration::from_millis(1500);

pub struct Paths {
    pub session: PathBuf,
    pub second: Option<PathBuf>,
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

pub fn watch(engine: &Arc<Engine>) {
    let engine: Weak<Engine> = Arc::downgrade(engine);
    thread::spawn(move || {
        while let Some(engine) = engine.upgrade() {
            engine.look();
            drop(engine);
            thread::sleep(LOOK);
        }
    });
}
