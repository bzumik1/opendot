mod input;
#[cfg(feature = "simulation")]
pub mod simulation;
mod tap;

pub use input::{Captured, Input, Reason, State};
pub use micprobe::{mute::Policy, mute_sensor::Polarity};
pub use tap::{CAPACITY, Read, Session, Tap};

use std::sync::Arc;

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
