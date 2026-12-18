use crate::decimate::Decimator;
use crate::dropout::{self, Continuity};
use crate::frame::{Capture, Layout};
use crate::ident::{Activity, Identification, identify};
use crate::mute::{Event, Gate, MuteReading, Policy};
use crate::sync::{LagEstimate, LagJump, estimate_lag, track};
use crate::tone::sine_rms_dbfs;
use std::fmt::{self, Write};

pub const ULTRASONIC_PROBES_HZ: [f64; 5] = [21_000.0, 25_000.0, 30_000.0, 35_000.0, 40_000.0];
pub const MAX_ECHO_LAG_VOICE: i64 = 320;
pub const MIC_PAIR_LAG_LIMIT: i64 = 16;
const REFINE: i64 = 8;

#[derive(Clone, Debug)]
pub struct Options {
    pub mute: MuteReading,
    pub expected_frames: Option<usize>,
    pub trailing_bytes: usize,
}

#[derive(Clone, Debug)]
pub struct MicSync {
    pub mic: usize,
    pub voice: Option<LagEstimate>,
    pub full_rate: Option<LagEstimate>,
    pub jumps: Vec<LagJump>,
}

#[derive(Clone, Debug)]
pub struct GateSummary {
    pub reading: MuteReading,
    pub open_frames: u64,
    pub frames: u64,
    pub final_state: String,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub layout: Layout,
    pub frames: usize,
    pub seconds: f64,
    pub ident: Identification,
    pub reference: Option<usize>,
    pub echo: Vec<MicSync>,
    pub pairs: Vec<(usize, usize, Option<LagEstimate>)>,
    pub continuity: Continuity,
    pub ultrasonic: Vec<(usize, Vec<(f64, f64)>)>,
    pub gate: GateSummary,
}

fn voice(cap: &Capture, ch: usize) -> Vec<f64> {
    Decimator::to_voice(cap.rate).map_or_else(Vec::new, |mut d| d.run(&cap.normalised(ch)))
}

pub fn analyze(cap: &Capture, layout: &Layout, opts: &Options) -> Analysis {
    let ident = identify(cap, layout);
    let live = |i: usize| {
        ident
            .channels
            .get(i)
            .is_some_and(|c| c.activity == Activity::Live)
    };
    let mics = layout.mics();
    let reference = layout.refs().into_iter().find(|&r| live(r));
    let factor = (cap.rate / crate::frame::VOICE_RATE).max(1) as i64;

    let echo = reference.map_or_else(Vec::new, |r| {
        let rv = voice(cap, r);
        let rf = cap.normalised(r);
        mics.iter()
            .filter(|&&m| live(m))
            .map(|&m| {
                let mv = voice(cap, m);
                let coarse =
                    estimate_lag(&rv, &mv, 0, MAX_ECHO_LAG_VOICE).filter(|e| e.confident());
                let full_rate = coarse.and_then(|c| {
                    let centre = c.lag * factor;
                    estimate_lag(
                        &rf,
                        &cap.normalised(m),
                        (centre - REFINE * factor).max(0),
                        centre + REFINE * factor,
                    )
                });
                let (_, jumps) = track(
                    &rv,
                    &mv,
                    crate::frame::VOICE_RATE as usize / 2,
                    0,
                    MAX_ECHO_LAG_VOICE,
                );
                MicSync {
                    mic: m,
                    voice: coarse,
                    full_rate,
                    jumps,
                }
            })
            .collect()
    });

    let live_mics: Vec<usize> = mics.iter().copied().filter(|&m| live(m)).collect();
    let pairs = live_mics
        .iter()
        .skip(1)
        .map(|&m| {
            let a = cap.normalised(live_mics[0]);
            let b = cap.normalised(m);
            (
                live_mics[0],
                m,
                estimate_lag(&a, &b, -MIC_PAIR_LAG_LIMIT, MIC_PAIR_LAG_LIMIT),
            )
        })
        .collect();

    let mut dopts = dropout::Options::for_rate(cap.rate);
    dopts.expected_frames = opts.expected_frames;
    dopts.trailing_bytes = opts.trailing_bytes;
    let continuity = dropout::check(cap, layout, &dopts);

    let ultrasonic = if cap.rate >= 96_000 {
        live_mics
            .iter()
            .map(|&m| {
                let x = cap.normalised(m);
                (
                    m,
                    ULTRASONIC_PROBES_HZ
                        .iter()
                        .map(|&hz| (hz, sine_rms_dbfs(&x, cap.rate, hz)))
                        .collect(),
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut gate = Gate::new(Policy::for_rate(cap.rate), mics.clone());
    let block = (cap.rate / 100) as usize;
    let mut f = 0;
    while f < cap.frames() {
        let end = (f + block).min(cap.frames());
        gate.observe(opts.mute);
        let mut chunk = cap.slice(f, end).channels;
        gate.process(&mut chunk);
        f = end;
    }
    let gate = GateSummary {
        reading: opts.mute,
        open_frames: gate.open_frames(),
        frames: gate.frames(),
        final_state: match gate.state() {
            Ok(()) => "open".to_string(),
            Err(c) => format!("closed:{}", c.name()),
        },
        events: gate.events().to_vec(),
    };

    Analysis {
        layout: layout.clone(),
        frames: cap.frames(),
        seconds: cap.seconds(),
        ident,
        reference,
        echo,
        pairs,
        continuity,
        ultrasonic,
        gate,
    }
}

fn lag_text(e: &Option<LagEstimate>) -> String {
    match e {
        Some(e) => format!(
            "lag={} peak={:.3} psr={:.1} inverted={} confident={}",
            e.lag,
            e.peak,
            e.psr,
            e.inverted,
            e.confident()
        ),
        None => "none".to_string(),
    }
}

impl fmt::Display for Analysis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = String::new();
        let l = &self.layout;
        let _ = writeln!(
            s,
            "sku={} rate={} channels={} frames={} seconds={:.3}",
            l.sku.name(),
            l.rate,
            l.channels(),
            self.frames,
            self.seconds
        );
        for (name, v) in &l.routes {
            let _ = writeln!(s, "route \"{name}\"={v}");
        }
        for c in &self.ident.channels {
            let _ = writeln!(
                s,
                "ch{} role={} activity={} rms_dbfs={:.1} peak_dbfs={:.1} clipped={} zero={:.3} low_byte={:.3} dc={:.2e}",
                c.index,
                c.role.name(),
                c.activity.name(),
                c.level.rms_dbfs,
                c.level.peak_dbfs,
                c.level.clipped,
                c.level.digital_zero,
                c.level.low_byte_used,
                c.level.dc
            );
        }
        let _ = writeln!(s, "identification={}", self.ident.verdict.name());
        for n in &self.ident.notes {
            let _ = writeln!(s, "note {n}");
        }
        match self.reference {
            None => {
                let _ = writeln!(s, "sync reference=silent echo_lag=unverifiable");
            }
            Some(r) => {
                for m in &self.echo {
                    let _ = writeln!(
                        s,
                        "sync ref=ch{r} mic=ch{} voice_16k {}",
                        m.mic,
                        lag_text(&m.voice)
                    );
                    let _ = writeln!(
                        s,
                        "sync ref=ch{r} mic=ch{} full_rate {}",
                        m.mic,
                        lag_text(&m.full_rate)
                    );
                    for j in &m.jumps {
                        let _ = writeln!(
                            s,
                            "sync jump mic=ch{} window={} from={} to={}",
                            m.mic, j.window, j.from, j.to
                        );
                    }
                }
            }
        }
        for (a, b, e) in &self.pairs {
            let _ = writeln!(s, "pair ch{a}-ch{b} full_rate {}", lag_text(e));
        }
        let c = &self.continuity;
        let _ = writeln!(
            s,
            "continuity leading_zero_frames={} dropouts={} slot_shifts={} trailing_bytes={} missing_frames={}",
            c.leading_zero_frames,
            c.dropouts.len(),
            c.slot_shifts.len(),
            c.trailing_bytes,
            c.missing_frames
                .map_or("unknown".to_string(), |m| m.to_string())
        );
        for d in &c.dropouts {
            let _ = writeln!(
                s,
                "dropout start={} len={} at_end={}",
                d.start, d.len, d.at_end
            );
        }
        for d in &c.slot_shifts {
            let _ = writeln!(
                s,
                "slot_shift frame={} unwired_from=ch{} unwired_to=ch{}",
                d.frame, d.from, d.to
            );
        }
        for (m, probes) in &self.ultrasonic {
            let p: Vec<String> = probes
                .iter()
                .map(|(hz, db)| format!("{:.0}k={:.1}", hz / 1000.0, db))
                .collect();
            let _ = writeln!(s, "wideband ch{m} {}", p.join(" "));
        }
        let g = &self.gate;
        let _ = writeln!(
            s,
            "gate reading={:?} open_frames={} of={} final={}",
            g.reading, g.open_frames, g.frames, g.final_state
        );
        for e in &g.events {
            let _ = writeln!(s, "gate event {e:?}");
        }
        f.write_str(&s)
    }
}
