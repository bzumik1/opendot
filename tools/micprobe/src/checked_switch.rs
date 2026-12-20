use crate::{
    cpld::{DirectRead, Fault, MAX_AGE_NS, MAX_SPAN_NS},
    cpld_sysfs::DriverHealth,
    mute::MuteReading,
    mute_events::Poll,
    mute_sensor::Status,
    timeline::TimedReading,
};

#[derive(Debug)]
pub struct CheckedLevel {
    raw: Option<bool>,
    timed: TimedReading,
}

impl CheckedLevel {
    pub fn raw(&self) -> Option<bool> {
        self.raw
    }

    pub fn reading(self) -> TimedReading {
        self.timed
    }
}

#[derive(Default)]
pub struct SwitchGuard {
    failed: bool,
    last_ns: Option<u64>,
    last_seq: u64,
}

impl SwitchGuard {
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    pub(crate) fn invalidate(&mut self) {
        self.failed = true;
    }

    pub fn check(
        &mut self,
        direct: Result<DirectRead, Fault>,
        active_low: bool,
        poll: &Poll,
        health: DriverHealth,
        now_ns: u64,
    ) -> CheckedLevel {
        let unknown = CheckedLevel {
            raw: None,
            timed: TimedReading {
                reading: MuteReading::Unknown,
                taken_ns: now_ns,
            },
        };
        let previous = self.last_ns.replace(now_ns);
        self.failed |= matches!(health, DriverHealth::Fault | DriverHealth::Unknown)
            || previous.is_some_and(|last| now_ns < last)
            || !matches!(
                poll.status,
                Status::Ok | Status::PolarityUnverified | Status::Changed
            ) && !(previous.is_none() && poll.status == Status::Verifying);
        let read = match direct {
            Ok(read) => read,
            Err(error) => {
                self.failed |= error != Fault::Busy;
                return unknown;
            }
        };
        self.failed |= read.seq <= self.last_seq
            || read.begin_ns == 0
            || previous.is_some_and(|last| read.begin_ns < last)
            || read.end_ns < read.begin_ns
            || read.end_ns > now_ns
            || read.end_ns - read.begin_ns > MAX_SPAN_NS;
        self.last_seq = read.seq;
        if self.failed
            || health != DriverHealth::Clear
            || !matches!(poll.status, Status::Ok | Status::PolarityUnverified)
            || !poll.edges.is_empty()
            || read.age_ns(now_ns) >= MAX_AGE_NS
            || poll.raw != Some(read.raw ^ active_low)
        {
            return unknown;
        }
        let [sample] = poll.readings.as_slice() else {
            return unknown;
        };
        if !(read.end_ns..=now_ns).contains(&sample.taken_ns) {
            self.failed = true;
            return unknown;
        }
        CheckedLevel {
            raw: poll.raw,
            timed: TimedReading {
                reading: if poll.status == Status::Ok {
                    sample.reading
                } else {
                    MuteReading::Unknown
                },
                taken_ns: read.begin_ns,
            },
        }
    }
}
