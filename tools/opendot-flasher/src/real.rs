use crate::api::{Backend, Hardware, Outcome};
use crate::core::engine::Engine;
use crate::core::od1::Tuning;
use crate::core::plan::Plan;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Paths {
    pub session: PathBuf,
    pub second: Option<PathBuf>,
}

pub fn open(paths: Paths, hardware: Arc<dyn Hardware>) -> Outcome<Arc<dyn Backend>> {
    Ok(Arc::new(Engine::open(
        paths.session,
        paths.second,
        hardware,
        Arc::new(Plan::shipped()),
        Tuning::default(),
    )?))
}
