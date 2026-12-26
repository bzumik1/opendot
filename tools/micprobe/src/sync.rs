pub const MIN_PEAK: f64 = 0.05;
pub const MIN_PSR: f64 = 2.0;
pub const MIN_OVERLAP: usize = 1024;
pub const MIN_SIDELOBES: usize = 16;
pub const SIGNIFICANCE: f64 = 6.0;
const GUARD: i64 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LagEstimate {
    pub lag: i64,
    pub peak: f64,
    pub psr: f64,
    pub inverted: bool,
    pub overlap: usize,
    pub sidelobes: usize,
}

impl LagEstimate {
    pub fn noise_floor(&self) -> f64 {
        SIGNIFICANCE / (self.overlap.max(1) as f64).sqrt()
    }

    pub fn confident(&self) -> bool {
        self.overlap >= MIN_OVERLAP
            && self.sidelobes >= MIN_SIDELOBES
            && self.psr.is_finite()
            && self.psr >= MIN_PSR
            && self.peak >= MIN_PEAK.max(self.noise_floor())
    }
}

fn whiten(x: &[f64]) -> Vec<f64> {
    x.windows(2).map(|w| w[1] - w[0]).collect()
}

pub fn correlation(a: &[f64], b: &[f64], min_lag: i64, max_lag: i64) -> Option<Vec<f64>> {
    let a = whiten(a);
    let b = whiten(b);
    let n = a.len().min(b.len());
    let ea: f64 = a[..n].iter().map(|v| v * v).sum();
    let eb: f64 = b[..n].iter().map(|v| v * v).sum();
    if ea <= 0.0 || eb <= 0.0 || min_lag > max_lag {
        return None;
    }
    let norm = (ea * eb).sqrt();
    let corr = (min_lag..=max_lag)
        .map(|lag| {
            let (start, end) = if lag >= 0 {
                (0, n.saturating_sub(lag as usize))
            } else {
                (((-lag) as usize).min(n), n)
            };
            let s: f64 = (start..end)
                .map(|i| a[i] * b[(i as i64 + lag) as usize])
                .sum();
            s / norm
        })
        .collect();
    Some(corr)
}

pub fn estimate_lag(a: &[f64], b: &[f64], min_lag: i64, max_lag: i64) -> Option<LagEstimate> {
    let corr = correlation(a, b, min_lag, max_lag)?;
    let n = a.len().min(b.len()).saturating_sub(1);
    let (best, value) = corr
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.abs().total_cmp(&y.1.abs()))
        .map(|(i, v)| (i as i64, *v))?;
    let side: Vec<f64> = corr
        .iter()
        .enumerate()
        .filter(|(i, _)| (*i as i64 - best).abs() > GUARD)
        .map(|(_, v)| v.abs())
        .collect();
    let side_max = side.iter().copied().fold(0.0, f64::max);
    let peak = value.abs();
    let lag = min_lag + best;
    Some(LagEstimate {
        lag,
        peak,
        psr: if side_max > 0.0 { peak / side_max } else { 0.0 },
        inverted: value < 0.0,
        overlap: n.saturating_sub(lag.unsigned_abs() as usize),
        sidelobes: side.len(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LagJump {
    pub window: usize,
    pub from: i64,
    pub to: i64,
}

pub fn track(
    a: &[f64],
    b: &[f64],
    window: usize,
    min_lag: i64,
    max_lag: i64,
) -> (Vec<Option<LagEstimate>>, Vec<LagJump>) {
    let n = a.len().min(b.len());
    let mut estimates = Vec::new();
    let mut jumps = Vec::new();
    let mut last: Option<i64> = None;
    let mut w = 0;
    while (w + 1) * window <= n {
        let r = w * window..(w + 1) * window;
        let e = estimate_lag(&a[r.clone()], &b[r], min_lag, max_lag).filter(|e| e.confident());
        if let Some(e) = e {
            if let Some(l) = last
                && l != e.lag
            {
                jumps.push(LagJump {
                    window: w,
                    from: l,
                    to: e.lag,
                });
            }
            last = Some(e.lag);
        }
        estimates.push(e);
        w += 1;
    }
    (estimates, jumps)
}
