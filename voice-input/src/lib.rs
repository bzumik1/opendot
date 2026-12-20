pub mod capture;
mod input;
mod period;
pub mod pointer;
#[cfg(feature = "simulation")]
pub mod simulation;
mod tap;

pub use input::{Captured, EVENTS_KEPT, Input, MAX_LATENCY_MS, Reason, SimulatedSwitch, State};
pub use micprobe::{mute::Policy, mute_sensor::Polarity};
pub use period::{FRAME_BYTES, MAX_PERIOD_BYTES, MAX_PERIOD_FRAMES};
pub use tap::{CAPACITY, Capture, Read, Session, Tap, pcm};

use std::sync::Arc;

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
