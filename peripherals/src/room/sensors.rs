use crate::{
    Error, Result,
    files::{self, Files},
};
use std::ops::RangeInclusive;

pub const RANGE: RangeInclusive<i32> = -5_500..=120_000;

const CLASS: &str = "class/thermal";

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

#[derive(Default)]
pub struct Snapshot(Vec<(Sensor, Result<Reading>)>);

impl Snapshot {
    pub fn take(files: &dyn Files, sensors: impl IntoIterator<Item = Sensor>) -> Snapshot {
        sensors.into_iter().map(|s| (s, read(files, s))).collect()
    }

    pub fn get(&self, sensor: Sensor) -> Option<&Result<Reading>> {
        self.0.iter().find(|(s, _)| *s == sensor).map(|(_, r)| r)
    }
}

impl FromIterator<(Sensor, Result<Reading>)> for Snapshot {
    fn from_iter<I: IntoIterator<Item = (Sensor, Result<Reading>)>>(readings: I) -> Self {
        Snapshot(readings.into_iter().collect())
    }
}

pub fn read(files: &dyn Files, sensor: Sensor) -> Result<Reading> {
    let (zone, what) = (sensor.zone(), sensor.what());
    let device = files::find_by(files, CLASS, "thermal_zone", "type", zone, what)?;
    let path = format!("{device}/temp");
    let millidegrees: i32 = files::number(files, &path)?;
    if files::text(files, &format!("{device}/type"))? != zone {
        return Err(Error::Changed(what));
    }
    if !RANGE.contains(&millidegrees) {
        return Err(Error::invalid(
            path,
            format!(
                "{millidegrees} is outside the thermistor circuit's range (the ADC saturates at 1500 mV, about -6 \u{b0}C, and an open thermistor looks the same)"
            ),
        ));
    }
    Ok(Reading {
        device,
        millidegrees,
    })
}
