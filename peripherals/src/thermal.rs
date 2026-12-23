use crate::{
    Error, Result,
    files::{self, Files},
};
use std::ops::RangeInclusive;

const WHAT: &str = "cpu-thermal zone";
const KIND: &str = "cpu-thermal";
pub(crate) const DRIVER_RANGE: RangeInclusive<i32> = -20_000..=150_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Temperature {
    pub device: String,
    pub millidegrees: i32,
}

#[derive(Default)]
pub struct Reader {
    require_all: bool,
}

impl Reader {
    pub fn requires_all(&self) -> bool {
        self.require_all
    }

    pub fn read(&mut self, files: &dyn Files) -> Result<Temperature> {
        let device = files::find_by(files, "class/thermal", "thermal_zone", "type", KIND, WHAT)?;
        let path = format!("{device}/opendot_temperatures");
        let millidegrees = match files.read(&path) {
            Ok(text) => {
                self.require_all = true;
                maximum(&text)
                    .ok_or_else(|| Error::invalid(path, "expected six valid temperatures"))?
            }
            Err(e) if !self.require_all && e.kind() == std::io::ErrorKind::NotFound => {
                let legacy = format!("{device}/temp");
                let value = files::number(files, &legacy)?;
                if !DRIVER_RANGE.contains(&value) {
                    return Err(Error::invalid(
                        legacy,
                        format!("{value} is outside what the driver measures"),
                    ));
                }
                value
            }
            Err(e) => {
                self.require_all = true;
                return Err(Error::Io(path, e));
            }
        };
        if files::text(files, &format!("{device}/type"))? != KIND {
            return Err(Error::Changed(WHAT));
        }
        Ok(Temperature {
            device,
            millidegrees,
        })
    }
}

fn canonical(number: &str) -> bool {
    let digits = number.strip_prefix('-').unwrap_or(number);
    number == "0" || digits.starts_with(|c: char| matches!(c, '1'..='9'))
}

pub(crate) fn maximum(text: &str) -> Option<i32> {
    let mut fields = text.strip_suffix('\n')?.split(' ');
    let mut hottest = i32::MIN;
    for _ in 0..6 {
        let field = fields.next()?;
        let value: i32 = field.parse().ok()?;
        if !DRIVER_RANGE.contains(&value) || !canonical(field) {
            return None;
        }
        hottest = hottest.max(value);
    }
    fields.next().is_none().then_some(hottest)
}

pub fn read(files: &dyn Files) -> Result<Temperature> {
    Reader::default().read(files)
}
