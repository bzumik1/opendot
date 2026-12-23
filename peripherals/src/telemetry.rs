mod headroom;
mod parse;
mod source;

pub use headroom::{Classifier, Held, Limits, MAX_GAP, THROTTLE_HOLD};
pub use parse::{Governor, Load, Memory, RuntimeStatus, Signal};

use crate::thermal;
use source::Source;
use std::{fmt, path::Path, time::Duration};

const ZONE: &str = "cpu-thermal";
const COOLING: &str = "cpufreq-cpu0";
const ENTRIES: u32 = 32;
const TRIPS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Absent,
    Ambiguous,
    Unreadable,
    Malformed,
}

impl Fault {
    pub fn name(self) -> &'static str {
        match self {
            Fault::Absent => "absent",
            Fault::Ambiguous => "ambiguous",
            Fault::Unreadable => "unreadable",
            Fault::Malformed => "malformed",
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl std::error::Error for Fault {}

pub type Value<T> = std::result::Result<T, Fault>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    bytes: [u8; 15],
    length: usize,
}

impl Interface {
    pub fn new(name: &str) -> Option<Self> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
        let dots = name.bytes().all(|b| b == b'.');
        if name.len() > 15 || dots || !name.bytes().all(allowed) {
            return None;
        }
        let mut bytes = [0; 15];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self {
            bytes,
            length: name.len(),
        })
    }

    pub fn name(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.length]).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frequency {
    pub current: Value<u32>,
    pub minimum: Value<u32>,
    pub maximum: Value<u32>,
    pub hardware_minimum: Value<u32>,
    pub hardware_maximum: Value<u32>,
    pub governor: Value<Governor>,
}

impl Frequency {
    pub fn limited(&self) -> Value<bool> {
        Ok(self.maximum? < self.hardware_maximum?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub temperature: Value<i32>,
    pub passive_trip: Value<i32>,
    pub frequency: Frequency,
    pub cooling: Value<u32>,
    pub load: Value<Load>,
    pub memory: Value<Memory>,
    pub uptime: Value<Duration>,
    pub signal: Value<Signal>,
    pub runtime_status: Value<RuntimeStatus>,
}

impl Snapshot {
    pub fn headroom(&self) -> Value<i32> {
        Ok(self.passive_trip? - self.temperature?)
    }

    pub fn throttled(&self) -> Value<bool> {
        throttled(self.cooling, self.frequency.limited())
    }
}

pub fn throttled(cooling: Value<u32>, limited: Value<bool>) -> Value<bool> {
    match (cooling, limited) {
        (Ok(state), _) => Ok(state > 0),
        (Err(_), Ok(false)) => Ok(false),
        (Err(fault), _) => Err(fault),
    }
}

pub struct Reader {
    sys: Source,
    proc: Source,
    requires_all: bool,
}

impl Reader {
    pub fn new(sys: &Path, proc: &Path) -> Self {
        Self {
            sys: Source::new(sys),
            proc: Source::new(proc),
            requires_all: false,
        }
    }

    fn find(&mut self, kind: &str, wanted: &str) -> Value<u32> {
        let mut found = Err(Fault::Absent);
        for index in 0..ENTRIES {
            let entry = format_args!("class/thermal/{kind}{index}/type");
            if self.sys.text(entry).is_ok_and(|name| name == wanted) {
                if found.is_ok() {
                    return Err(Fault::Ambiguous);
                }
                found = Ok(index);
            }
        }
        found
    }

    pub fn temperature(&mut self) -> Value<i32> {
        let zone = self.find("thermal_zone", ZONE)?;
        let base = format_args!("class/thermal/thermal_zone{zone}");
        let temperature = match self.sys.raw(format_args!("{base}/opendot_temperatures")) {
            Ok(text) => {
                self.requires_all = true;
                thermal::maximum(text).ok_or(Fault::Malformed)?
            }
            Err(Fault::Absent) if !self.requires_all => {
                let value = self.sys.number(format_args!("{base}/temp"))?;
                if !thermal::DRIVER_RANGE.contains(&value) {
                    return Err(Fault::Malformed);
                }
                value
            }
            Err(fault) => {
                self.requires_all = true;
                return Err(fault);
            }
        };
        if self.sys.text(format_args!("{base}/type"))? != ZONE {
            return Err(Fault::Absent);
        }
        Ok(temperature)
    }

    pub fn passive_trip(&mut self) -> Value<i32> {
        let zone = self.find("thermal_zone", ZONE)?;
        let mut lowest = Err(Fault::Absent);
        for trip in 0..TRIPS {
            let base = format_args!("class/thermal/thermal_zone{zone}/trip_point_{trip}");
            match self.sys.text(format_args!("{base}_type")) {
                Ok("passive") => {}
                Ok(_) => continue,
                Err(Fault::Absent) => break,
                Err(fault) => return Err(fault),
            }
            let value = self.sys.number(format_args!("{base}_temp"))?;
            if !thermal::DRIVER_RANGE.contains(&value) {
                return Err(Fault::Malformed);
            }
            lowest = Ok(lowest.map_or(value, |before: i32| before.min(value)));
        }
        lowest
    }

    fn policy<T: std::str::FromStr>(&mut self, attribute: &str) -> Value<T> {
        self.sys.number(format_args!(
            "devices/system/cpu/cpufreq/policy0/{attribute}"
        ))
    }

    pub fn frequency(&mut self) -> Frequency {
        let mut frequency = |attribute| match self.policy(attribute) {
            Ok(0) => Err(Fault::Malformed),
            other => other,
        };
        Frequency {
            current: frequency("scaling_cur_freq"),
            minimum: frequency("scaling_min_freq"),
            maximum: frequency("scaling_max_freq"),
            hardware_minimum: frequency("cpuinfo_min_freq"),
            hardware_maximum: frequency("cpuinfo_max_freq"),
            governor: self.policy("scaling_governor"),
        }
    }

    pub fn cooling(&mut self) -> Value<u32> {
        let device = self.find("cooling_device", COOLING)?;
        self.sys.number(format_args!(
            "class/thermal/cooling_device{device}/cur_state"
        ))
    }

    pub fn throttled(&mut self) -> Value<bool> {
        let cooling = self.cooling();
        let limited = match cooling {
            Ok(_) => Err(Fault::Absent),
            Err(_) => self.frequency().limited(),
        };
        throttled(cooling, limited)
    }

    pub fn load(&mut self) -> Value<Load> {
        parse::load(self.proc.raw(format_args!("loadavg"))?)
    }

    pub fn memory(&mut self) -> Value<Memory> {
        parse::memory(self.proc.raw(format_args!("meminfo"))?)
    }

    pub fn uptime(&mut self) -> Value<Duration> {
        parse::uptime(self.proc.raw(format_args!("uptime"))?)
    }

    pub fn signal(&mut self, interface: &Interface) -> Value<Signal> {
        let text = self.proc.raw(format_args!("net/wireless"))?;
        parse::signal(text, interface.name())
    }

    pub fn runtime_status(&mut self, interface: &Interface) -> Value<RuntimeStatus> {
        self.sys.number(format_args!(
            "class/net/{}/device/power/runtime_status",
            interface.name()
        ))
    }

    pub fn snapshot(&mut self, interface: &Interface) -> Snapshot {
        Snapshot {
            temperature: self.temperature(),
            passive_trip: self.passive_trip(),
            frequency: self.frequency(),
            cooling: self.cooling(),
            load: self.load(),
            memory: self.memory(),
            uptime: self.uptime(),
            signal: self.signal(interface),
            runtime_status: self.runtime_status(interface),
        }
    }
}
