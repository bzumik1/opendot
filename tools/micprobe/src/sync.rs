pub const MIN_PEAK: f64 = 0.05;
pub const MIN_PSR: f64 = 2.0;
const GUARD: i64 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LagEstimate {
    pub lag: i64,
    pub peak: f64,
    pub psr: f64,
    pub inverted: bool,
}

impl LagEstimate {
    pub fn confident(&self) -> bool {
        self.peak >= MIN_PEAK && self.psr >= MIN_PSR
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
    let (best, value) = corr
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.abs().total_cmp(&y.1.abs()))
        .map(|(i, v)| (i as i64, *v))?;
    let side = corr
        .iter()
        .enumerate()
        .filter(|(i, _)| (*i as i64 - best).abs() > GUARD)
        .map(|(_, v)| v.abs())
        .fold(0.0, f64::max);
    let peak = value.abs();
    Some(LagEstimate {
        lag: min_lag + best,
        peak,
        psr: if side > 0.0 {
            peak / side
        } else {
            f64::INFINITY
        },
        inverted: value < 0.0,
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
