use crate::{
    Error, Result,
    files::{self, Files},
};
use std::ops::RangeInclusive;

pub const RANGE: RangeInclusive<i32> = -5_500..=120_000;
pub const CPU_RANGE: RangeInclusive<i32> = -20_000..=150_000;

const CLASS: &str = "class/thermal";
const CPU_ZONE: &str = "cpu-thermal";
const CPU_WHAT: &str = "cpu-thermal zone";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensor {
    Ntc0,
    Ntc1,
    Ntc2,
    Ntc3,
    Ntc4,
}

impl Sensor {
    pub const ALL: [Sensor; 5] = [
        Sensor::Ntc0,
        Sensor::Ntc1,
        Sensor::Ntc2,
        Sensor::Ntc3,
        Sensor::Ntc4,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Sensor::Ntc0 => "ntc0",
            Sensor::Ntc1 => "ntc1",
            Sensor::Ntc2 => "ntc2",
            Sensor::Ntc3 => "ntc3",
            Sensor::Ntc4 => "ntc4",
        }
    }

    pub fn zone(self) -> &'static str {
        match self {
            Sensor::Ntc0 => "ap-ntc0-thermal",
            Sensor::Ntc1 => "ap-ntc1-thermal",
            Sensor::Ntc2 => "ap-ntc2-thermal",
            Sensor::Ntc3 => "ap-ntc3-thermal",
            Sensor::Ntc4 => "ap-ntc4-thermal",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    fn what(self) -> &'static str {
        match self {
            Sensor::Ntc0 => "ap-ntc0-thermal zone",
            Sensor::Ntc1 => "ap-ntc1-thermal zone",
            Sensor::Ntc2 => "ap-ntc2-thermal zone",
            Sensor::Ntc3 => "ap-ntc3-thermal zone",
            Sensor::Ntc4 => "ap-ntc4-thermal zone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub device: String,
    pub millidegrees: i32,
}

pub struct Snapshot {
    pub sensors: [Result<Reading>; 5],
    pub cpu: Option<Reading>,
}

impl Snapshot {
    pub fn take(files: &dyn Files) -> Snapshot {
        Snapshot {
            sensors: Sensor::ALL.map(|sensor| read(files, sensor)),
            cpu: read_cpu(files).ok(),
        }
    }

    pub fn get(&self, sensor: Sensor) -> &Result<Reading> {
        &self.sensors[sensor.index()]
    }
}

fn read_zone(
    files: &dyn Files,
    zone: &str,
    what: &'static str,
    range: &RangeInclusive<i32>,
    reason: &str,
) -> Result<Reading> {
    let device = files::find_by(files, CLASS, "thermal_zone", "type", zone, what)?;
    let path = format!("{device}/temp");
    let millidegrees: i32 = files::number(files, &path)?;
    if files::text(files, &format!("{device}/type"))? != zone {
        return Err(Error::Changed(what));
    }
    if !range.contains(&millidegrees) {
        return Err(Error::invalid(path, format!("{millidegrees} {reason}")));
    }
    Ok(Reading {
        device,
        millidegrees,
    })
}

pub fn read(files: &dyn Files, sensor: Sensor) -> Result<Reading> {
    read_zone(
        files,
        sensor.zone(),
        sensor.what(),
        &RANGE,
        "is outside the thermistor circuit's range (the ADC saturates at 1500 mV, about -6 \u{b0}C, and an open thermistor looks the same)",
    )
}

pub fn read_cpu(files: &dyn Files) -> Result<Reading> {
    read_zone(
        files,
        CPU_ZONE,
        CPU_WHAT,
        &CPU_RANGE,
        "is outside what the driver measures",
    )
}

pub fn adc_gain_error_percent(ntc2_millidegrees: i32) -> Option<f64> {
    let kelvin = f64::from(ntc2_millidegrees) / 1000.0 + 273.15;
    let resistance = 100_000.0 * (4250.0 * (1.0 / kelvin - 1.0 / 298.15)).exp();
    let millivolts = 1800.0 * resistance / (resistance + 100_000.0);
    let error = (millivolts / 900.0 - 1.0) * 100.0;
    (error.abs() <= 5.0).then_some(error)
}

pub fn inventory(files: &dyn Files) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (class, prefix, attribute) in [
        ("class/hwmon", "hwmon", "name"),
        ("class/thermal", "thermal_zone", "type"),
        ("bus/iio/devices", "iio:device", "name"),
    ] {
        let Ok(names) = files.list(class) else {
            continue;
        };
        for entry in names.into_iter().filter(|n| n.starts_with(prefix)) {
            let path = format!("{class}/{entry}");
            if let Ok(name) = files::text(files, &format!("{path}/{attribute}")) {
                found.push((path, name));
            }
        }
    }
    found
}
