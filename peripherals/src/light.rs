use crate::{
    Error, Result,
    files::{self, Files},
};

const WHAT: &str = "TSL2540 light sensor";
const NAME: &str = "tsl2540";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub calibscale: u32,
    pub integration_us: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Light {
    pub device: String,
    pub visible_raw: u16,
    pub infrared_raw: u16,
    pub settings: Settings,
}

impl Light {
    pub fn at_register_limit(&self) -> bool {
        self.visible_raw == u16::MAX || self.infrared_raw == u16::MAX
    }
}

fn microseconds(text: &str) -> Option<u32> {
    let (whole, fraction) = text.split_once('.')?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || fraction.len() != 6 {
        return None;
    }
    let whole: u32 = whole.parse().ok()?;
    whole
        .checked_mul(1_000_000)?
        .checked_add(fraction.parse().ok()?)
}

fn settings(files: &dyn Files, device: &str) -> Result<Settings> {
    let path = format!("{device}/in_intensity_calibscale");
    let calibscale = files::number(files, &path)?;
    let offered = files::text(files, &format!("{path}_available"))?;
    if !offered
        .split_whitespace()
        .any(|v| v.parse() == Ok(calibscale))
    {
        return Err(Error::invalid(
            path,
            format!("{calibscale} is not one of {offered:?}"),
        ));
    }

    let path = format!("{device}/in_intensity_integration_time");
    let text = files::text(files, &path)?;
    let integration_us = microseconds(&text)
        .ok_or_else(|| Error::invalid(&path, format!("unexpected value {text:?}")))?;
    let offered = files::text(files, &format!("{path}_available"))?;
    let range: Option<Vec<u32>> = offered
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .and_then(|t| t.split_whitespace().map(microseconds).collect());
    let allowed = match range.as_deref() {
        Some(&[min, step, max]) if step > 0 => {
            (min..=max).contains(&integration_us) && (integration_us - min) % step == 0
        }
        _ => false,
    };
    if !allowed {
        return Err(Error::invalid(
            path,
            format!("{text} does not fit the range {offered:?}"),
        ));
    }
    Ok(Settings {
        calibscale,
        integration_us,
    })
}

pub fn read(files: &dyn Files) -> Result<Light> {
    let device = files::find_by(files, "bus/iio/devices", "iio:device", "name", NAME, WHAT)?;
    let before = settings(files, &device)?;
    let visible_raw = files::number(files, &format!("{device}/in_intensity0_raw"))?;
    let infrared_raw = files::number(files, &format!("{device}/in_intensity1_raw"))?;
    if settings(files, &device)? != before || files::text(files, &format!("{device}/name"))? != NAME
    {
        return Err(Error::Changed(WHAT));
    }
    Ok(Light {
        device,
        visible_raw,
        infrared_raw,
        settings: before,
    })
}
