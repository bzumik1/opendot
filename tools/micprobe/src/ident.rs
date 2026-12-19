use crate::frame::{Capture, Layout, Role};
use crate::level::{Level, measure};

pub const UNWIRED_MARGIN_DB: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    DigitalZero,
    Constant,
    Live,
}

impl Activity {
    pub fn name(self) -> &'static str {
        match self {
            Activity::DigitalZero => "digital-zero",
            Activity::Constant => "constant",
            Activity::Live => "live",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Consistent,
    Unverifiable,
    Mismatch,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Consistent => "consistent",
            Verdict::Unverifiable => "unverifiable",
            Verdict::Mismatch => "mismatch",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub index: usize,
    pub role: Role,
    pub activity: Activity,
    pub level: Level,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reference {
    Silent,
    PartlySilent,
    LiveUnproven,
}

impl Reference {
    pub fn name(self) -> &'static str {
        match self {
            Reference::Silent => "silent",
            Reference::PartlySilent => "partly-silent",
            Reference::LiveUnproven => "live-unproven",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Identification {
    pub channels: Vec<Channel>,
    pub converter: Verdict,
    pub reference: Reference,
    pub verdict: Verdict,
    pub notes: Vec<String>,
}

pub fn activity(x: &[i32]) -> Activity {
    match x.first() {
        None => Activity::DigitalZero,
        Some(&f) if x.iter().all(|&s| s == f) => {
            if f == 0 {
                Activity::DigitalZero
            } else {
                Activity::Constant
            }
        }
        _ => Activity::Live,
    }
}

pub fn identify(cap: &Capture, layout: &Layout) -> Identification {
    let mut notes = Vec::new();
    let mut mismatch = false;
    let mut unverifiable = false;
    let reference;
    if cap.channels.len() != layout.channels() {
        return Identification {
            channels: Vec::new(),
            converter: Verdict::Mismatch,
            reference: Reference::Silent,
            verdict: Verdict::Mismatch,
            notes: vec![format!(
                "capture has {} channels, layout expects {}",
                cap.channels.len(),
                layout.channels()
            )],
        };
    }
    let channels: Vec<Channel> = layout
        .roles
        .iter()
        .enumerate()
        .map(|(i, &role)| Channel {
            index: i,
            role,
            activity: activity(&cap.channels[i]),
            level: measure(&cap.channels[i]),
        })
        .collect();

    let slots = layout.converter_slots();
    let live_slots: Vec<&Channel> = slots
        .iter()
        .map(|&i| &channels[i])
        .filter(|c| c.activity == Activity::Live)
        .collect();
    let loudest = live_slots
        .iter()
        .map(|c| c.level.rms_dbfs)
        .fold(f64::NEG_INFINITY, f64::max);
    let quiet = |c: &Channel| {
        c.activity != Activity::Live || c.level.rms_dbfs <= loudest - UNWIRED_MARGIN_DB
    };

    let mics = layout.mics();
    let dead_mics: Vec<usize> = mics
        .iter()
        .copied()
        .filter(|&i| channels[i].activity != Activity::Live)
        .collect();
    if dead_mics.len() == mics.len() {
        unverifiable = true;
        notes.push(
            "every microphone slot is digital zero or constant: hardware mute cut, routes off, converter asleep or clocks missing; nothing to identify"
                .to_string(),
        );
    } else {
        for &i in &dead_mics {
            mismatch = true;
            notes.push(format!(
                "ch{i} ({}) is {} while other microphones are live",
                channels[i].role.name(),
                channels[i].activity.name()
            ));
        }
        let quiet_slots: Vec<usize> = slots
            .iter()
            .copied()
            .filter(|&i| quiet(&channels[i]))
            .collect();
        let expected = layout.unwired();
        if quiet_slots != expected {
            mismatch = true;
            notes.push(format!(
                "quiet converter slots are {quiet_slots:?}, layout expects {expected:?}: slot order, route or SKU differs"
            ));
            if let ([q], [e]) = (quiet_slots.as_slice(), expected.as_slice()) {
                let n = slots.len() as i64;
                let offset = ((*q as i64 - *e as i64) % n + n) % n;
                notes.push(format!(
                    "consistent with a rotation of the converter slots by {offset}"
                ));
            }
        }
    }

    let refs = layout.refs();
    let silent_refs: Vec<usize> = refs
        .iter()
        .copied()
        .filter(|&i| channels[i].activity != Activity::Live)
        .collect();
    let converter = if mismatch {
        Verdict::Mismatch
    } else if unverifiable {
        Verdict::Unverifiable
    } else {
        Verdict::Consistent
    };
    if silent_refs.len() == refs.len() {
        reference = Reference::Silent;
        notes.push(
            "reference channels are silent: nothing plays on DL2 or O30 I40 / O31 I41 are off; their role needs playback to prove"
                .to_string(),
        );
    } else if !silent_refs.is_empty() {
        reference = Reference::PartlySilent;
        notes.push(format!(
            "reference channels {silent_refs:?} are silent while others play: one DL2 channel unrouted or a mono source"
        ));
    } else {
        reference = Reference::LiveUnproven;
    }
    unverifiable = true;

    let verdict = if mismatch {
        Verdict::Mismatch
    } else if unverifiable {
        Verdict::Unverifiable
    } else {
        Verdict::Consistent
    };
    Identification {
        channels,
        converter,
        reference,
        verdict,
        notes,
    }
}
