use crate::timeline::TimedReading;

#[derive(Debug)]
pub struct HardwareReading {
    timed: TimedReading,
}

impl HardwareReading {
    pub(crate) fn timed(&self) -> TimedReading {
        self.timed
    }

    #[cfg(test)]
    pub(crate) fn for_gate_tests(timed: TimedReading) -> HardwareReading {
        HardwareReading { timed }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod switch;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub use switch::{HardwareSwitch, Observation};
