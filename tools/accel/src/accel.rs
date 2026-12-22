use crate::{
    Error, Result,
    files::{self, Files},
    tap::{self, TapSupport},
};
use std::io;

const CLASS: &str = "bus/iio/devices";
const BUS: &str = "bus/i2c/devices";
const NAMES: [&str; 2] = ["lis2dh12_accel", "lis2dw12"];
const CLIENTS: [&str; 3] = ["lis2dh12-accel", "lis2dh12_accel", "lis2dw12"];
const AXES: [&str; 3] = ["x", "y", "z"];
const TOLERANCE: f64 = 0.01;

pub const RAW_MIN: i16 = -2048;
pub const RAW_MAX: i16 = 2047;
pub const RAW_LIMIT: i16 = 2044;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub device: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MountMatrix(pub [[f64; 3]; 3]);

impl MountMatrix {
    pub fn parse(text: &str) -> std::result::Result<MountMatrix, String> {
        let rows: Vec<&str> = text.split(';').collect();
        if rows.len() != 3 {
            return Err(format!("expected 3 rows, found {}", rows.len()));
        }
        let mut matrix = [[0.0; 3]; 3];
        for (row, text) in matrix.iter_mut().zip(rows) {
            let cells: Vec<&str> = text.split(',').collect();
            if cells.len() != 3 {
                return Err(format!("expected 3 columns, found {}", cells.len()));
            }
            for (cell, text) in row.iter_mut().zip(cells) {
                *cell = text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| format!("{:?} is not a finite number", text.trim()))?;
            }
        }
        let matrix = MountMatrix(matrix);
        matrix.check()?;
        Ok(matrix)
    }

    fn check(&self) -> std::result::Result<(), String> {
        let m = &self.0;
        let dot = |a: usize, b: usize| (0..3).map(|k| m[a][k] * m[b][k]).sum::<f64>();
        for a in 0..3 {
            for b in 0..3 {
                let wanted = if a == b { 1.0 } else { 0.0 };
                if (dot(a, b) - wanted).abs() > TOLERANCE {
                    return Err("not a rotation: the rows are not orthonormal".into());
                }
            }
        }
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        if (det - 1.0).abs() > TOLERANCE {
            return Err(format!("not a rotation: the determinant is {det}"));
        }
        Ok(())
    }

    pub fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        self.0
            .map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub scale_micro: u32,
    pub sampling_frequency: u32,
    pub mount_matrix: MountMatrix,
}

impl Settings {
    pub fn scale(&self) -> f64 {
        f64::from(self.scale_micro) / 1e6
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub device: String,
    pub name: String,
    pub raw: [i16; 3],
    pub acceleration: [f64; 3],
    pub settings: Settings,
}

impl Reading {
    pub fn magnitude(&self) -> f64 {
        self.acceleration.iter().map(|a| a * a).sum::<f64>().sqrt()
    }

    pub fn at_range_limit(&self) -> bool {
        self.raw.iter().any(|&r| r.abs() >= RAW_LIMIT)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub device: String,
    pub name: String,
    pub settings: Settings,
    pub tap: TapSupport,
}

pub fn discover(files: &dyn Files) -> Result<Found> {
    let mut found = Vec::new();
    for entry in files::names(files, CLASS)? {
        if !entry.starts_with("iio:device") {
            continue;
        }
        if let Some(name) = files::optional(files, &format!("{CLASS}/{entry}/name"))?
            && NAMES.contains(&name.as_str())
        {
            found.push(Found {
                device: entry,
                name,
            });
        }
    }
    match found.len() {
        0 => {}
        1 => return Ok(found.remove(0)),
        _ => {
            return Err(Error::Ambiguous(
                found.into_iter().map(|f| f.device).collect(),
            ));
        }
    }
    for entry in files::names(files, BUS)? {
        let Some(name) = files::optional(files, &format!("{BUS}/{entry}/name"))? else {
            continue;
        };
        if !CLIENTS.contains(&name.as_str()) {
            continue;
        }
        let link = format!("{BUS}/{entry}/driver");
        match files.resolve(&link) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::Unbound { client: entry });
            }
            Err(e) => return Err(Error::Io(link, e)),
        }
    }
    Err(Error::Absent)
}

fn micros(text: &str) -> Option<u32> {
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

pub fn settings(files: &dyn Files, device: &str) -> Result<Settings> {
    let base = format!("{CLASS}/{device}");
    let mut scales = [0u32; 3];
    for (scale, axis) in scales.iter_mut().zip(AXES) {
        let path = format!("{base}/in_accel_{axis}_scale");
        let text = files::text(files, &path)?;
        *scale = micros(&text)
            .filter(|&m| m > 0)
            .ok_or_else(|| Error::invalid(&path, format!("unexpected value {text:?}")))?;
    }
    if scales[1] != scales[0] || scales[2] != scales[0] {
        return Err(Error::invalid(
            format!("{base}/in_accel_x_scale"),
            format!("the axes disagree on the scale: {scales:?} micro"),
        ));
    }
    let path = format!("{base}/in_accel_scale_available");
    let offered = files::text(files, &path)?;
    if !offered
        .split_whitespace()
        .any(|v| micros(v) == Some(scales[0]))
    {
        return Err(Error::invalid(
            path,
            format!("scale {} micro is not one of {offered:?}", scales[0]),
        ));
    }

    let path = format!("{base}/sampling_frequency");
    let sampling_frequency: u32 = files::number(files, &path)?;
    let available = format!("{path}_available");
    let offered = files::text(files, &available)?;
    if sampling_frequency == 0
        || !offered
            .split_whitespace()
            .any(|v| v.parse() == Ok(sampling_frequency))
    {
        return Err(Error::invalid(
            path,
            format!("{sampling_frequency} is not one of {offered:?}"),
        ));
    }

    let path = format!("{base}/mount_matrix");
    let text = files::text(files, &path)?;
    let mount_matrix = MountMatrix::parse(&text).map_err(|reason| Error::invalid(&path, reason))?;
    Ok(Settings {
        scale_micro: scales[0],
        sampling_frequency,
        mount_matrix,
    })
}

pub fn read(files: &dyn Files) -> Result<Reading> {
    let found = discover(files)?;
    let base = format!("{CLASS}/{}", found.device);
    let before = settings(files, &found.device)?;
    let mut raw = [0i16; 3];
    for (value, axis) in raw.iter_mut().zip(AXES) {
        let path = format!("{base}/in_accel_{axis}_raw");
        let sample: i16 = files::number(files, &path)?;
        if !(RAW_MIN..=RAW_MAX).contains(&sample) {
            return Err(Error::invalid(
                path,
                format!("{sample} is outside the 12-bit range"),
            ));
        }
        *value = sample;
    }
    let after = settings(files, &found.device)?;
    let name = files::text(files, &format!("{base}/name"))?;
    if after != before || name != found.name {
        return Err(Error::Changed);
    }
    let scale = before.scale();
    Ok(Reading {
        device: found.device,
        name: found.name,
        raw,
        acceleration: before.mount_matrix.apply(raw.map(|r| f64::from(r) * scale)),
        settings: before,
    })
}

pub fn status(files: &dyn Files) -> Result<Status> {
    let found = discover(files)?;
    Ok(Status {
        settings: settings(files, &found.device)?,
        tap: tap::support(files, &found.device)?,
        device: found.device,
        name: found.name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_text_is_whole_dot_six_digits() {
        assert_eq!(micros("0.009806"), Some(9806));
        assert_eq!(micros("1.000000"), Some(1_000_000));
        assert_eq!(micros("0.0098"), None);
        assert_eq!(micros(".009806"), None);
        assert_eq!(micros("0.009806 "), None);
        assert_eq!(micros("-0.009806"), None);
        assert_eq!(micros("99999999.000000"), None);
    }

    #[test]
    fn rotation_by_ninety_degrees_about_z() {
        let m = MountMatrix::parse("0, -1, 0; 1, 0, 0; 0, 0, 1").unwrap();
        assert_eq!(m.apply([1.0, 2.0, 3.0]), [-2.0, 1.0, 3.0]);
    }

    #[test]
    fn matrix_must_be_a_proper_rotation() {
        assert!(MountMatrix::parse("1, 0, 0; 0, 1, 0; 0, 0, 1").is_ok());
        assert!(MountMatrix::parse("-1, 0, 0; 0, -1, 0; 0, 0, 1").is_ok());
        assert!(MountMatrix::parse("1, 0, 0; 0, 1, 0; 0, 0, -1").is_err());
        assert!(MountMatrix::parse("1, 0, 0; 0, 1, 0").is_err());
        assert!(MountMatrix::parse("1, 0; 0, 1; 0, 0").is_err());
        assert!(MountMatrix::parse("1, 0, 0; 0, NaN, 0; 0, 0, 1").is_err());
        assert!(MountMatrix::parse("1, 0, 0; 0, inf, 0; 0, 0, 1").is_err());
        assert!(MountMatrix::parse("2, 0, 0; 0, 1, 0; 0, 0, 1").is_err());
        assert!(MountMatrix::parse("").is_err());
    }
}
