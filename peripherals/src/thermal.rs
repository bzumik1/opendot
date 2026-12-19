use crate::{
    Error, Result,
    files::{self, Files},
};
use std::ops::RangeInclusive;

const WHAT: &str = "cpu-thermal zone";
const KIND: &str = "cpu-thermal";
const DRIVER_RANGE: RangeInclusive<i32> = -20_000..=150_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Temperature {
    pub device: String,
    pub millidegrees: i32,
}

pub fn read(files: &dyn Files) -> Result<Temperature> {
    let device = files::find_by(files, "class/thermal", "thermal_zone", "type", KIND, WHAT)?;
    let path = format!("{device}/temp");
    let millidegrees = files::number(files, &path)?;
    if files::text(files, &format!("{device}/type"))? != KIND {
        return Err(Error::Changed(WHAT));
    }
    if !DRIVER_RANGE.contains(&millidegrees) {
        return Err(Error::invalid(
            path,
            format!("{millidegrees} is outside what the driver measures"),
        ));
    }
    Ok(Temperature {
        device,
        millidegrees,
    })
}
