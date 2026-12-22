use super::{Fault, Value};
use std::{str::FromStr, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Load {
    pub one: u32,
    pub five: u32,
    pub fifteen: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total_kib: u64,
    pub free_kib: u64,
    pub available_kib: u64,
}

impl Memory {
    pub fn available_percent(&self) -> f32 {
        (self.available_kib as f64 * 100.0 / self.total_kib as f64) as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    pub dbm: i32,
    pub link: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    Active,
    Suspended,
    Suspending,
    Resuming,
    Unsupported,
    Error,
}

impl RuntimeStatus {
    pub fn name(self) -> &'static str {
        match self {
            RuntimeStatus::Active => "active",
            RuntimeStatus::Suspended => "suspended",
            RuntimeStatus::Suspending => "suspending",
            RuntimeStatus::Resuming => "resuming",
            RuntimeStatus::Unsupported => "unsupported",
            RuntimeStatus::Error => "error",
        }
    }
}

impl FromStr for RuntimeStatus {
    type Err = Fault;

    fn from_str(text: &str) -> Value<Self> {
        [
            RuntimeStatus::Active,
            RuntimeStatus::Suspended,
            RuntimeStatus::Suspending,
            RuntimeStatus::Resuming,
            RuntimeStatus::Unsupported,
            RuntimeStatus::Error,
        ]
        .into_iter()
        .find(|status| status.name() == text)
        .ok_or(Fault::Malformed)
    }
}

const GOVERNORS: [&str; 6] = [
    "performance",
    "powersave",
    "userspace",
    "ondemand",
    "conservative",
    "schedutil",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Governor(&'static str);

impl Governor {
    pub fn name(self) -> &'static str {
        self.0
    }
}

impl FromStr for Governor {
    type Err = Fault;

    fn from_str(text: &str) -> Value<Self> {
        GOVERNORS
            .into_iter()
            .find(|name| *name == text)
            .map(Governor)
            .ok_or(Fault::Malformed)
    }
}

fn digits<T: FromStr>(text: &str) -> Value<T> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Fault::Malformed);
    }
    text.parse().map_err(|_| Fault::Malformed)
}

fn hundredths(text: &str) -> Value<(u64, u32)> {
    let (whole, fraction) = text.split_once('.').ok_or(Fault::Malformed)?;
    if fraction.len() != 2 {
        return Err(Fault::Malformed);
    }
    Ok((digits(whole)?, digits(fraction)?))
}

pub fn load(text: &str) -> Value<Load> {
    let mut fields = text.strip_suffix('\n').ok_or(Fault::Malformed)?.split(' ');
    let mut next = || {
        let (whole, fraction) = hundredths(fields.next().ok_or(Fault::Malformed)?)?;
        u32::try_from(whole)
            .ok()
            .and_then(|whole| whole.checked_mul(100)?.checked_add(fraction))
            .ok_or(Fault::Malformed)
    };
    Ok(Load {
        one: next()?,
        five: next()?,
        fifteen: next()?,
    })
}

pub fn memory(text: &str) -> Value<Memory> {
    let field = |name: &str| {
        let mut values = text.split_inclusive('\n').filter_map(|line| {
            line.strip_suffix('\n')?
                .strip_prefix(name)?
                .strip_prefix(':')
        });
        let value = values.next().ok_or(Fault::Malformed)?;
        if values.next().is_some() {
            return Err(Fault::Malformed);
        }
        digits::<u64>(
            value
                .strip_suffix(" kB")
                .ok_or(Fault::Malformed)?
                .trim_start(),
        )
    };
    let memory = Memory {
        total_kib: field("MemTotal")?,
        free_kib: field("MemFree")?,
        available_kib: field("MemAvailable")?,
    };
    let sane =
        memory.total_kib > 0 && memory.free_kib.max(memory.available_kib) <= memory.total_kib;
    if sane {
        Ok(memory)
    } else {
        Err(Fault::Malformed)
    }
}

pub fn uptime(text: &str) -> Value<Duration> {
    let line = text.strip_suffix('\n').ok_or(Fault::Malformed)?;
    let (seconds, fraction) = hundredths(line.split(' ').next().unwrap_or_default())?;
    Ok(Duration::new(seconds, fraction * 10_000_000))
}

pub fn signal(text: &str, interface: &str) -> Value<Signal> {
    let mut rows = text.split_inclusive('\n').filter_map(|line| {
        let (name, rest) = line.strip_suffix('\n')?.split_once(':')?;
        (name.trim_start() == interface).then_some(rest)
    });
    let row = rows.next().ok_or(Fault::Absent)?;
    if rows.next().is_some() {
        return Err(Fault::Malformed);
    }
    let mut fields = row.split_ascii_whitespace().skip(1);
    let mut updated = || {
        fields
            .next()
            .ok_or(Fault::Malformed)?
            .strip_suffix('.')
            .ok_or(Fault::Absent)
    };
    let link = digits(updated()?)?;
    let dbm = updated()?.parse().map_err(|_| Fault::Malformed)?;
    if !(-120..0).contains(&dbm) || link > 70 {
        return Err(Fault::Malformed);
    }
    Ok(Signal { dbm, link })
}
