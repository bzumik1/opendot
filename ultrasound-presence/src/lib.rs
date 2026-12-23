#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::unwrap_used
    )
)]

mod carrier;
mod config;
mod demod;
mod detector;
mod fft;
mod gate;
mod session;
pub mod simulation;
mod window;

pub use carrier::{Carrier, to_s16};
pub use config::{
    CARRIER_MIN_HZ, Config, DEFAULT_CARRIER_HZ, DEFAULT_LEVEL_DBFS, HARD_CEILING_DBFS,
    LOWEST_LEVEL_DBFS, RAMP_RANGE, Rate, Refusal, Timing,
};
pub use detector::{Detector, Levels, Reading};
pub use gate::{Block, Capture, Conditions, Mute, Speaker, Variant, check};
pub use session::{
    ANSWER_LIMIT, CAPTURE_LIMIT, MASKED_LIMIT, NO_ECHO_RETRY, RESTART_DELAY, Session, Status,
    UPDATE_LIMIT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Sample,
    Frozen,
}
