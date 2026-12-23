pub mod frame;

mod client;
mod helper;

pub use client::{Client, Config, Output, Status};
pub use helper::{Cause, Fault, Identity};

pub const FRAMES: usize = 1920;
pub const MICROPHONES: usize = 3;
pub const REFERENCES: usize = 2;
pub const MICS_SAMPLES: usize = FRAMES * MICROPHONES;
pub const REFERENCE_SAMPLES: usize = FRAMES * REFERENCES;
pub const CLEAN_SAMPLES: usize = 320;
