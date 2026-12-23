#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        clippy::unwrap_used
    )
)]

mod average;
mod bands;
mod biquad;
mod engine;
mod heat;
mod level;
mod limiter;
mod profile;
pub mod store;
mod tuning;

pub use biquad::{Coefficients, HIGH_PASS_HZ, high_pass};
pub use engine::{Engine, Fault, Layout, MAKE_UP_DB, Sample, Start};
pub use heat::{HOTTEST_DB, STALE_AFTER};
pub use level::{Ceiling, FLAT_CEILING_DBFS, amplitude, decibels};
pub use profile::{
    Filter, Limit, Limits, MAX_BYTES, MAX_FILTERS, MAX_STEPS, Profile, Refusal, Shape, Source,
    Step, checksum_line,
};
pub use tuning::{Rate, Tuning};
