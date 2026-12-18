use crate::frame::{Capture, Layout};
use crate::ident::UNWIRED_MARGIN_DB;
use crate::level::{db_power, power};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dropout {
    pub start: usize,
    pub len: usize,
    pub at_end: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotShift {
    pub frame: usize,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Continuity {
    pub leading_zero_frames: usize,
    pub dropouts: Vec<Dropout>,
    pub slot_shifts: Vec<SlotShift>,
    pub trailing_bytes: usize,
    pub missing_frames: Option<i64>,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub min_dropout: usize,
    pub block: usize,
    pub expected_frames: Option<usize>,
    pub trailing_bytes: usize,
}

impl Options {
    pub fn for_rate(rate: u32) -> Options {
        Options {
            min_dropout: (rate / 1000) as usize,
            block: (rate / 100) as usize,
            expected_frames: None,
            trailing_bytes: 0,
        }
    }
}

pub fn check(cap: &Capture, layout: &Layout, opts: &Options) -> Continuity {
    let n = cap.frames();
    let all_zero = |i: usize| cap.channels.iter().all(|c| c[i] == 0);
    let leading = (0..n).take_while(|&i| all_zero(i)).count();

    let mut dropouts = Vec::new();
    let mut i = leading;
    while i < n {
        if !all_zero(i) {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && all_zero(i) {
            i += 1;
        }
        if i - start >= opts.min_dropout {
            dropouts.push(Dropout {
                start,
                len: i - start,
                at_end: i == n,
            });
        }
    }

    Continuity {
        leading_zero_frames: leading,
        dropouts,
        slot_shifts: slot_shifts(cap, layout, opts.block),
        trailing_bytes: opts.trailing_bytes,
        missing_frames: opts.expected_frames.map(|e| e as i64 - n as i64),
    }
}

fn slot_shifts(cap: &Capture, layout: &Layout, block: usize) -> Vec<SlotShift> {
    let slots = layout.converter_slots();
    let Some(&expected) = layout.unwired().first() else {
        return Vec::new();
    };
    if block == 0 || slots.len() < 2 {
        return Vec::new();
    }
    let mut current = expected;
    let mut candidate: Option<usize> = None;
    let mut shifts = Vec::new();
    let blocks = cap.frames() / block;
    for b in 0..blocks {
        let r = b * block..(b + 1) * block;
        let levels: Vec<(usize, f64)> = slots
            .iter()
            .map(|&s| {
                let x: Vec<f64> = cap.channels[s][r.clone()]
                    .iter()
                    .map(|&v| f64::from(v))
                    .collect();
                (s, db_power(power(&x)))
            })
            .collect();
        if slots
            .iter()
            .all(|&s| cap.channels[s][r.clone()].iter().all(|&v| v == 0))
        {
            continue;
        }
        let mut sorted = levels.clone();
        sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
        if sorted[1].1 - sorted[0].1 < UNWIRED_MARGIN_DB {
            candidate = None;
            continue;
        }
        let q = sorted[0].0;
        if q == current {
            candidate = None;
            continue;
        }
        match candidate {
            Some(c) if c == q => {
                shifts.push(SlotShift {
                    frame: (b - 1) * block,
                    from: current,
                    to: q,
                });
                current = q;
                candidate = None;
            }
            _ => candidate = Some(q),
        }
    }
    shifts
}
