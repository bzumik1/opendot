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
