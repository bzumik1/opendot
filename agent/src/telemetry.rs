mod report;

use crate::{
    api::{ENTITY_CATEGORY_DIAGNOSTIC, STATE_CLASS_MEASUREMENT},
    proto::Message,
};
use opendot_peripherals::telemetry::{Classifier, Held, Interface, Limits, Reader, THROTTLE_HOLD};
use std::{
    fmt::Display,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

const LIST_BINARY_SENSOR: u32 = 12;
const LIST_SENSOR: u32 = 16;
const BINARY_SENSOR_STATE: u32 = 21;
const SENSOR_STATE: u32 = 25;

const TEMPERATURE: usize = 0;
const THROTTLING: usize = 1;
const SOAK: usize = 2;
const WIFI: usize = 3;
const MEMORY: usize = 4;
const NOISE: usize = 5;
const COUNT: usize = 6;

enum Kind {
    Number {
        unit: &'static str,
        decimals: u8,
        deadband: f32,
    },
    Binary,
}

struct Entity {
    object_id: &'static str,
    name: &'static str,
    icon: &'static str,
    device_class: &'static str,
    kind: Kind,
}

const ENTITIES: [Entity; COUNT] = [
    Entity {
        object_id: "soc_temperature",
        name: "SoC temperature",
        icon: "",
        device_class: "temperature",
        kind: Kind::Number {
            unit: "°C",
            decimals: 1,
            deadband: 0.5,
        },
    },
    Entity {
        object_id: "thermal_throttling",
        name: "Thermal throttling",
        icon: "",
        device_class: "problem",
        kind: Kind::Binary,
    },
    Entity {
        object_id: "heat_soak",
        name: "Heat soak",
        icon: "",
        device_class: "heat",
        kind: Kind::Binary,
    },
    Entity {
        object_id: "wifi_signal",
        name: "Wi-Fi signal",
        icon: "",
        device_class: "signal_strength",
        kind: Kind::Number {
            unit: "dBm",
            decimals: 0,
            deadband: 3.0,
        },
    },
    Entity {
        object_id: "memory_available",
        name: "Memory available",
        icon: "mdi:memory",
        device_class: "",
        kind: Kind::Number {
            unit: "%",
            decimals: 0,
            deadband: 2.0,
        },
    },
    Entity {
        object_id: "noise_floor",
        name: "Acoustic noise floor",
        icon: "mdi:microphone-outline",
        device_class: "",
        kind: Kind::Number {
            unit: "dBFS",
            decimals: 1,
            deadband: 1.0,
        },
    },
];

#[derive(Clone, Copy)]
pub struct Timing {
    pub period: Duration,
    pub max_age: Duration,
    pub wifi_period: Duration,
    pub wifi_max_age: Duration,
    pub look: Duration,
    pub report: Duration,
    pub throttle_hold: Duration,
    pub limits: Limits,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            period: Duration::from_secs(10),
            max_age: Duration::from_secs(45),
            wifi_period: Duration::from_secs(30),
            wifi_max_age: Duration::from_secs(100),
            look: Duration::from_secs(5),
            report: Duration::from_secs(60),
            throttle_hold: THROTTLE_HOLD,
            limits: Limits::default(),
        }
    }
}

pub struct Sources {
    pub sys: PathBuf,
    pub proc: PathBuf,
    pub interface: Interface,
    pub acoustic_report: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Number(f32),
    Binary(bool),
}

#[derive(Clone, Copy)]
struct Sample {
    taken: Instant,
    value: Value,
}

pub struct Telemetry {
    timing: Timing,
    latest: Mutex<[Option<Sample>; COUNT]>,
}

struct Log<E> {
    what: &'static str,
    last: Option<Option<E>>,
}

impl<E: Copy + PartialEq + Display> Log<E> {
    fn new(what: &'static str) -> Self {
        Self { what, last: None }
    }

    fn line<T>(&mut self, reading: &Result<T, E>) -> Option<String> {
        let outcome = reading.as_ref().err().copied();
        if self.last.replace(outcome) == Some(outcome) {
            return None;
        }
        Some(match outcome {
            None => format!("diagnostics: {}: reading", self.what),
            Some(fault) => format!("diagnostics: {}: no value: {fault}", self.what),
        })
    }

    fn check<T>(&mut self, reading: Result<T, E>) -> Option<T> {
        if let Some(line) = self.line(&reading) {
            eprintln!("{line}");
        }
        reading.ok()
    }
}

impl Telemetry {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            latest: Mutex::new([None; COUNT]),
        }
    }

    pub fn start(sources: Sources, timing: Timing) -> Result<Arc<Self>, String> {
        let telemetry = Arc::new(Self::new(timing));
        let Sources {
            sys,
            proc,
            interface,
            acoustic_report,
        } = sources;
        let mut wifi = Reader::new(&sys, &proc);
        let system = Reader::new(&sys, &proc);
        telemetry.spawn("diagnostics", move |telemetry| {
            telemetry.follow_system(system, acoustic_report)
        })?;
        telemetry.spawn("Wi-Fi signal", move |telemetry| {
            let mut log = Log::new("Wi-Fi signal");
            loop {
                let taken = Instant::now();
                if let Some(signal) = log.check(wifi.signal(&interface)) {
                    telemetry.store(WIFI, taken, Value::Number(signal.dbm as f32));
                }
                thread::sleep(telemetry.timing.wifi_period.saturating_sub(taken.elapsed()));
            }
        })?;
        Ok(telemetry)
    }

    fn spawn(
        self: &Arc<Self>,
        what: &str,
        run: impl FnOnce(&Self) + Send + 'static,
    ) -> Result<(), String> {
        let telemetry = Arc::clone(self);
        thread::Builder::new()
            .name(what.into())
            .spawn(move || run(&telemetry))
            .map(|_| ())
            .map_err(|e| format!("cannot start reading the {what}: {e}"))
    }

    fn follow_system(&self, mut reader: Reader, acoustic_report: Option<PathBuf>) {
        let mut heat = Classifier::new(self.timing.limits);
        let mut held = Held::default();
        let mut temperature_log = Log::new("SoC temperature");
        let mut throttling_log = Log::new("thermal throttling");
        let mut memory_log = Log::new("memory");
        let mut noise_log = Log::new("acoustic report");
        loop {
            let taken = Instant::now();
            let temperature = temperature_log.check(reader.temperature());
            if let Some(millidegrees) = temperature {
                let degrees = millidegrees as f32 / 1000.0;
                self.store(TEMPERATURE, taken, Value::Number(degrees));
            }
            self.set(
                SOAK,
                taken,
                heat.update(taken, temperature).map(Value::Binary),
            );
            let throttled = throttling_log.check(reader.throttled());
            if let Some(on) = held.update(taken, throttled, self.timing.throttle_hold) {
                self.store(THROTTLING, taken, Value::Binary(on));
            }
            if let Some(memory) = memory_log.check(reader.memory()) {
                self.store(MEMORY, taken, Value::Number(memory.available_percent()));
            }
            if let Some(path) = &acoustic_report {
                let level = noise_log.check(report::read(path, SystemTime::now()));
                self.set(NOISE, taken, level.map(Value::Number));
            }
            thread::sleep(self.timing.period.saturating_sub(taken.elapsed()));
        }
    }

    fn lock(&self) -> MutexGuard<'_, [Option<Sample>; COUNT]> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, index: usize, taken: Instant, value: Option<Value>) {
        self.lock()[index] = value.map(|value| Sample { taken, value });
    }

    fn store(&self, index: usize, taken: Instant, value: Value) {
        self.set(index, taken, Some(value));
    }

    fn values(&self, now: Instant) -> [Option<Value>; COUNT] {
        let latest = *self.lock();
        std::array::from_fn(|index| {
            let age = if index == WIFI {
                self.timing.wifi_max_age
            } else {
                self.timing.max_age
            };
            latest[index]
                .filter(|sample| now.saturating_duration_since(sample.taken) <= age)
                .map(|sample| rounded(index, sample.value))
        })
    }

    pub fn heat(&self, now: Instant) -> Option<bool> {
        let values = self.values(now);
        let both = [values[THROTTLING], values[SOAK]];
        if both.contains(&Some(Value::Binary(true))) {
            Some(true)
        } else if both.contains(&None) {
            None
        } else {
            Some(false)
        }
    }

    pub fn attach(&self) -> Link<'_> {
        Link {
            telemetry: self,
            due: None,
            sent: [None; COUNT],
        }
    }
}

fn rounded(index: usize, value: Value) -> Value {
    match (value, &ENTITIES[index].kind) {
        (Value::Number(number), Kind::Number { decimals, .. }) => {
            let scale = 10f32.powi(i32::from(*decimals));
            Value::Number((number * scale).round() / scale)
        }
        _ => value,
    }
}

pub struct Pending {
    index: usize,
    value: Option<Value>,
    pub kind: u32,
    pub payload: Vec<u8>,
}

pub struct Link<'a> {
    telemetry: &'a Telemetry,
    due: Option<Instant>,
    sent: [Option<(Instant, Option<Value>)>; COUNT],
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.due = Some(Instant::now());
        self.sent = [None; COUNT];
    }

    fn changed(&self, index: usize, now: Instant, value: Option<Value>) -> bool {
        let Some((at, before)) = self.sent[index] else {
            return true;
        };
        match (before, value, &ENTITIES[index].kind) {
            (
                Some(Value::Number(before)),
                Some(Value::Number(value)),
                Kind::Number { deadband, .. },
            ) => {
                (value - before).abs() >= *deadband
                    && now.saturating_duration_since(at) >= self.telemetry.timing.report
            }
            _ => before != value,
        }
    }

    pub fn pending(&self, now: Instant, key: fn(&str) -> u32) -> Option<Pending> {
        self.due.filter(|due| *due <= now)?;
        let values = self.telemetry.values(now);
        let index = (0..COUNT).find(|&index| self.changed(index, now, values[index]))?;
        let entity = &ENTITIES[index];
        let message = Message::default().fixed32(1, key(entity.object_id));
        let message = match values[index] {
            Some(Value::Number(number)) => message.float(2, number),
            Some(Value::Binary(on)) => message.bool(2, on),
            None => message.bool(3, true),
        };
        Some(Pending {
            index,
            value: values[index],
            kind: match entity.kind {
                Kind::Number { .. } => SENSOR_STATE,
                Kind::Binary => BINARY_SENSOR_STATE,
            },
            payload: message.into_bytes(),
        })
    }

    pub fn reported(&mut self, now: Instant, pending: &Pending) {
        self.sent[pending.index] = Some((now, pending.value));
    }

    pub fn next_look(&mut self, now: Instant) -> Option<Instant> {
        let due = self.due?;
        if due <= now {
            self.due = Some(now + self.telemetry.timing.look);
        }
        self.due
    }
}

pub fn entities(key: fn(&str) -> u32) -> impl Iterator<Item = (u32, Vec<u8>)> {
    ENTITIES.iter().map(move |entity| {
        let message = Message::default()
            .string(1, entity.object_id)
            .fixed32(2, key(entity.object_id))
            .string(3, entity.name);
        match entity.kind {
            Kind::Number { unit, decimals, .. } => (
                LIST_SENSOR,
                message
                    .string(5, entity.icon)
                    .string(6, unit)
                    .uint(7, decimals.into())
                    .string(9, entity.device_class)
                    .uint(10, STATE_CLASS_MEASUREMENT)
                    .uint(13, ENTITY_CATEGORY_DIAGNOSTIC)
                    .into_bytes(),
            ),
            Kind::Binary => (
                LIST_BINARY_SENSOR,
                message
                    .string(5, entity.device_class)
                    .string(8, entity.icon)
                    .uint(9, ENTITY_CATEGORY_DIAGNOSTIC)
                    .into_bytes(),
            ),
        }
    })
}

#[cfg(test)]
mod tests;
