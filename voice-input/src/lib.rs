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

#[cfg(all(opendot_aloop, opendot_ul9))]
compile_error!("choose exactly one capture backend");

#[cfg(all(opendot_ul9, feature = "simulation"))]
compile_error!("UL9 requires a physical mute source");

#[cfg(all(
    any(opendot_aloop, opendot_ul9),
    not(all(
        target_os = "linux",
        target_pointer_width = "64",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))
))]
compile_error!("ALSA capture requires 64-bit Linux on aarch64 or x86_64");

#[cfg(all(
    any(opendot_aloop, opendot_ul9),
    target_os = "linux",
    target_pointer_width = "64",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub mod alsa;
