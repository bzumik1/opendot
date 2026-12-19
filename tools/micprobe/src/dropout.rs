use crate::frame::{Capture, Layout};
use crate::ident::UNWIRED_MARGIN_DB;
use crate::level::{db_power, power};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZeroKind {
    DropoutWhilePlaying,
    AllSilentNothingPlaying,
    ConverterSilent,
    MicsSilent,
}

impl ZeroKind {
    pub fn name(self) -> &'static str {
        match self {
            ZeroKind::DropoutWhilePlaying => "dropout",
            ZeroKind::AllSilentNothingPlaying => "ambiguous-all-zero",
            ZeroKind::ConverterSilent => "converter-silent",
            ZeroKind::MicsSilent => "mics-silent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZeroRun {
    pub start: usize,
    pub len: usize,
    pub at_end: bool,
    pub kind: ZeroKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotEvent {
    Shift {
        frame: usize,
        from: usize,
        to: usize,
    },
    Silent {
        frame: usize,
        slot: usize,
    },
    Back {
        frame: usize,
        slot: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Continuity {
    pub leading_zero_frames: usize,
    pub zero_runs: Vec<ZeroRun>,
    pub slot_events: Vec<SlotEvent>,
    pub trailing_bytes: usize,
    pub missing_frames: Option<i64>,
}

impl Continuity {
    pub fn dropouts(&self) -> Vec<ZeroRun> {
        self.zero_runs
            .iter()
            .copied()
            .filter(|r| r.kind == ZeroKind::DropoutWhilePlaying)
            .collect()
    }

    pub fn slot_shifts(&self) -> usize {
        self.slot_events
            .iter()
            .filter(|e| matches!(e, SlotEvent::Shift { .. }))
            .count()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub min_run: usize,
    pub context: usize,
    pub block: usize,
    pub expected_frames: Option<usize>,
    pub trailing_bytes: usize,
}

impl Options {
    pub fn for_rate(rate: u32) -> Options {
        Options {
            min_run: (rate / 1000) as usize,
            context: (rate / 100) as usize,
            block: (rate / 100) as usize,
            expected_frames: None,
            trailing_bytes: 0,
        }
    }
}

fn runs(n: usize, start: usize, zero: impl Fn(usize) -> bool, min: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = start;
    while i < n {
        if !zero(i) {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && zero(i) {
            i += 1;
        }
        if i - s >= min {
            out.push((s, i - s));
        }
    }
    out
}

pub fn check(cap: &Capture, layout: &Layout, opts: &Options) -> Continuity {
    let n = cap.frames();
    let all = |idx: &[usize], i: usize| idx.iter().all(|&c| cap.channels[c][i] == 0);
    let every: Vec<usize> = (0..cap.channels.len()).collect();
    let slots = layout.converter_slots();
    let mics = layout.mics();
    let refs = layout.refs();
    let leading = (0..n).take_while(|&i| all(&every, i)).count();
    let refs_live = |from: usize, to: usize| {
        refs.iter().any(|&r| {
            cap.channels[r][from.min(n)..to.min(n)]
                .iter()
                .any(|&v| v != 0)
        })
    };

    let mut zero_runs: Vec<ZeroRun> = runs(n, leading, |i| all(&every, i), opts.min_run)
        .into_iter()
        .map(|(start, len)| {
            let before = refs_live(start.saturating_sub(opts.context), start);
            let after = start + len < n && refs_live(start + len, start + len + opts.context);
            let playing = before && (after || start + len == n);
            ZeroRun {
                start,
                len,
                at_end: start + len == n,
                kind: if playing {
                    ZeroKind::DropoutWhilePlaying
                } else {
                    ZeroKind::AllSilentNothingPlaying
                },
            }
        })
        .collect();
    let covered =
        |i: usize, runs: &[ZeroRun]| runs.iter().any(|r| i >= r.start && i < r.start + r.len);
    let snapshot = zero_runs.clone();
    for (start, len) in runs(
        n,
        leading,
        |i| all(&slots, i) && !covered(i, &snapshot),
        opts.min_run,
    ) {
        zero_runs.push(ZeroRun {
            start,
            len,
            at_end: start + len == n,
            kind: ZeroKind::ConverterSilent,
        });
    }
    let snapshot = zero_runs.clone();
    for (start, len) in runs(
        n,
        leading,
        |i| all(&mics, i) && !covered(i, &snapshot),
        opts.min_run,
    ) {
        zero_runs.push(ZeroRun {
            start,
            len,
            at_end: start + len == n,
            kind: ZeroKind::MicsSilent,
        });
    }
    zero_runs.sort_by_key(|r| r.start);

    Continuity {
        leading_zero_frames: leading,
        zero_runs,
        slot_events: slot_events(cap, layout, opts.block),
        trailing_bytes: opts.trailing_bytes,
        missing_frames: opts.expected_frames.map(|e| e as i64 - n as i64),
    }
}

fn slot_events(cap: &Capture, layout: &Layout, block: usize) -> Vec<SlotEvent> {
    let slots = layout.converter_slots();
    let expected = layout.unwired();
    if block == 0 || slots.len() < 2 || expected.len() != 1 {
        return Vec::new();
    }
    let expected = expected[0];
    let mut quiet_now: Vec<usize> = vec![expected];
    let mut pending: Option<Vec<usize>> = None;
    let mut events = Vec::new();
    for b in 0..cap.frames() / block {
        let r = b * block..(b + 1) * block;
        let levels: Vec<(usize, bool, f64)> = slots
            .iter()
            .map(|&s| {
                let c = &cap.channels[s][r.clone()];
                let zero = c.iter().all(|&v| v == 0);
                let x: Vec<f64> = c.iter().map(|&v| f64::from(v)).collect();
                (s, zero, db_power(power(&x)))
            })
            .collect();
        let live = levels.iter().filter(|l| !l.1).count();
        let loudest = levels
            .iter()
            .filter(|l| !l.1)
            .map(|l| l.2)
            .fold(f64::NEG_INFINITY, f64::max);
        if live < 2 || !loudest.is_finite() {
            pending = None;
            continue;
        }
        let quiet: Vec<usize> = levels
            .iter()
            .filter(|l| l.1 || l.2 <= loudest - UNWIRED_MARGIN_DB)
            .map(|l| l.0)
            .collect();
        if quiet == quiet_now {
            pending = None;
            continue;
        }
        if pending.as_ref() != Some(&quiet) {
            pending = Some(quiet);
            continue;
        }
        let frame = (b - 1) * block;
        let rotation = quiet.len() == 1 && quiet_now.len() == 1 && !quiet.contains(&expected);
        if rotation {
            events.push(SlotEvent::Shift {
                frame,
                from: quiet_now[0],
                to: quiet[0],
            });
        } else if quiet.len() == 1
            && quiet[0] == expected
            && quiet_now.len() == 1
            && quiet_now[0] != expected
        {
            events.push(SlotEvent::Shift {
                frame,
                from: quiet_now[0],
                to: expected,
            });
        } else {
            for &s in quiet.iter().filter(|s| !quiet_now.contains(s)) {
                events.push(SlotEvent::Silent { frame, slot: s });
            }
            for &s in quiet_now.iter().filter(|s| !quiet.contains(s)) {
                events.push(SlotEvent::Back { frame, slot: s });
            }
        }
        quiet_now = quiet;
        pending = None;
    }
    events
}
