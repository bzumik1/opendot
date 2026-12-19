use crate::{
    Error, Result,
    files::{self, Files},
};

const WHAT: &str = "cpu-thermal zone";
const KIND: &str = "cpu-thermal";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Temperature {
    pub device: String,
    pub millidegrees: i32,
}

pub fn read(files: &dyn Files) -> Result<Temperature> {
    let device = files::find_by(files, "class/thermal", "thermal_zone", "type", KIND, WHAT)?;
    let millidegrees = files::number(files, &format!("{device}/temp"))?;
    if files::text(files, &format!("{device}/type"))? != KIND {
        return Err(Error::Changed(WHAT));
    }
    Ok(Temperature {
        device,
        millidegrees,
    })
}
