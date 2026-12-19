use crate::frame::FULL_SCALE;

pub const FLOOR_DB: f64 = -200.0;
const CLIP_THRESHOLD: i64 = 0x7fff_ff00;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub rms_dbfs: f64,
    pub peak_dbfs: f64,
    pub dc: f64,
    pub clipped: usize,
    pub digital_zero: f64,
    pub low_byte_used: f64,
}

pub fn db_power(power: f64) -> f64 {
    if power > 0.0 {
        (10.0 * power.log10()).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

pub fn db_amplitude(amplitude: f64) -> f64 {
    db_power(amplitude * amplitude)
}

pub fn power(x: &[f64]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64
}

pub fn measure(x: &[i32]) -> Level {
    if x.is_empty() {
        return Level {
            rms_dbfs: FLOOR_DB,
            peak_dbfs: FLOOR_DB,
            dc: 0.0,
            clipped: 0,
            digital_zero: 0.0,
            low_byte_used: 0.0,
        };
    }
    let n = x.len() as f64;
    let mut sum = 0.0;
    let mut sum_sq = 0.0;
    let mut peak: i64 = 0;
    let mut clipped = 0;
    let mut zeros = 0;
    let mut low = 0;
    for &s in x {
        let v = f64::from(s) / FULL_SCALE;
        sum += v;
        sum_sq += v * v;
        let a = i64::from(s).abs();
        peak = peak.max(a);
        if a >= CLIP_THRESHOLD {
            clipped += 1;
        }
        if s == 0 {
            zeros += 1;
        }
        if s & 0xff != 0 {
            low += 1;
        }
    }
    Level {
        rms_dbfs: db_power(sum_sq / n),
        peak_dbfs: db_amplitude(peak as f64 / FULL_SCALE),
        dc: sum / n,
        clipped,
        digital_zero: f64::from(zeros) / n,
        low_byte_used: f64::from(low) / n,
    }
}
