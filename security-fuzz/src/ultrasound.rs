use crate::source::Source;
use opendot_ultrasound_presence::{
    Block, Capture, Conditions, Config, Mute, Rate, Refusal, Session, Speaker, Status, Timing,
    Variant, check,
};
use std::{f64::consts::TAU, time::Duration};

const HEALTHY: Conditions = Conditions {
    opt_in: true,
    playback_enabled: true,
    playback_disabled: false,
    variant: Variant::Known,
    mute: Mute::Unmuted,
    capture: Capture::Healthy,
    speaker: Speaker::Idle,
    safe_mode: true,
};
const NANOSECOND: Duration = Duration::from_nanos(1);
const RENDERED: usize = 600_000;
const BLOCKS: usize = 1_500;

fn time(source: &mut Source) -> Duration {
    let edges = [
        Duration::ZERO,
        Duration::from_millis(50) - NANOSECOND,
        Duration::from_millis(50),
        Duration::from_secs(1) - NANOSECOND,
        Duration::from_secs(1),
        Duration::from_secs(1) + NANOSECOND,
        Duration::from_secs(600),
        Duration::from_secs(600) + NANOSECOND,
        Duration::from_secs(3_600),
        Duration::from_secs(3_600) + NANOSECOND,
        Duration::MAX,
    ];
    match source.below(2) {
        0 => source.pick(&edges),
        _ => Duration::new(source.number(), source.u32() % 1_000_000_000),
    }
}

pub fn config(data: &[u8]) {
    let mut source = Source::new(data);
    let rate = source.pick(&Rate::ALL);
    let carrier = match source.below(2) {
        0 => source.pick(&[0, 17_999, 18_000, 22_000, 22_001, 40_000, 40_001, u32::MAX]),
        _ => source.u32(),
    };
    let level = match source.below(2) {
        0 => source.pick(&[
            -60.0,
            (-60.0f32).next_down(),
            -24.0,
            (-24.0f32).next_up(),
            -36.0,
            -0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ]),
        _ => f32::from_bits(source.u32()),
    };
    let timing = Timing {
        ramp: time(&mut source),
        hold: time(&mut source),
        cooldown: time(&mut source),
    };
    let top = match rate {
        Rate::Hz48000 => 22_000,
        Rate::Hz96000 => 40_000,
    };
    let expected = if !(18_000..=top).contains(&carrier) {
        Err(Refusal::Carrier)
    } else if !(-60.0..=-24.0).contains(&level) {
        Err(Refusal::Level)
    } else if !(Duration::from_millis(50)..=Duration::from_secs(1)).contains(&timing.ramp) {
        Err(Refusal::Ramp)
    } else if !(Duration::from_secs(1)..=Duration::from_secs(3_600)).contains(&timing.hold) {
        Err(Refusal::Hold)
    } else if timing.cooldown > Duration::from_secs(600) {
        Err(Refusal::Cooldown)
    } else {
        Ok((rate, carrier, level, timing))
    };
    let built = Config::new(rate, carrier, level, timing).map(|config| {
        (
            config.rate(),
            config.carrier_hz(),
            config.level_dbfs(),
            config.timing(),
        )
    });
    assert_eq!(built, expected);
}

fn conditions(source: &mut Source) -> Conditions {
    match source.below(4) {
        0 => Conditions {
            opt_in: source.bool(),
            playback_enabled: source.bool(),
            playback_disabled: source.bool(),
            variant: source.pick(&[Variant::Known, Variant::Unknown]),
            mute: source.pick(&[Mute::Unmuted, Mute::Muted, Mute::Unknown]),
            capture: source.pick(&[Capture::Healthy, Capture::Fault, Capture::Absent]),
            speaker: source.pick(&[Speaker::Idle, Speaker::Busy, Speaker::Fault]),
            safe_mode: source.bool(),
        },
        1 => match source.bool() {
            true => Conditions {
                opt_in: false,
                ..HEALTHY
            },
            false => Conditions {
                speaker: Speaker::Busy,
                ..HEALTHY
            },
        },
        _ => HEALTHY,
    }
}

fn refusal(conditions: &Conditions) -> Option<Block> {
    [
        (conditions.playback_disabled, Block::PlaybackDisabled),
        (!conditions.playback_enabled, Block::PlaybackNotEnabled),
        (conditions.variant != Variant::Known, Block::UnknownBoard),
        (conditions.mute == Mute::Muted, Block::Muted),
        (conditions.mute != Mute::Unmuted, Block::MuteUnknown),
        (conditions.capture == Capture::Absent, Block::CaptureAbsent),
        (conditions.capture != Capture::Healthy, Block::CaptureFault),
        (conditions.speaker == Speaker::Fault, Block::SpeakerFault),
        (!conditions.safe_mode, Block::SafeModeOff),
        (!conditions.opt_in, Block::OptedOut),
        (conditions.speaker == Speaker::Busy, Block::SpeakerBusy),
    ]
    .into_iter()
    .find_map(|(holds, block)| holds.then_some(block))
}

fn gentle(block: Block) -> bool {
    matches!(block, Block::OptedOut | Block::SpeakerBusy)
}

struct Harness<const C: usize> {
    session: Session<C>,
    rate: Rate,
    ramp: u64,
    amplitude: f32,
    step: f64,
    phase: f64,
    seed: u64,
    clock: Duration,
    latest: Duration,
    updated: Duration,
    captured: Duration,
    since_update: u64,
    since_capture: u64,
    conditions: Conditions,
    since_refusal: Option<u64>,
    since_block: u64,
}

impl<const C: usize> Harness<C> {
    fn tick(&mut self) {
        self.latest = self.latest.max(self.clock);
        let age = |since: Duration| self.rate.frames(self.latest.saturating_sub(since));
        self.since_update = self.since_update.max(age(self.updated));
        self.since_capture = self.since_capture.max(age(self.captured));
    }

    fn judge(&mut self) {
        for levels in self.session.levels() {
            assert!(
                [levels.carrier, levels.score, levels.symmetry]
                    .iter()
                    .all(|value| value.is_finite()),
                "{levels:?}"
            );
        }
        let status = self.session.status();
        if let Status::Blocked(block) = status {
            self.since_block = 0;
            assert!(gentle(block) || self.session.silent(), "{block:?} sounds");
        }
        if status.occupancy().is_some() {
            assert_eq!(refusal(&self.conditions), None, "an answer while blocked");
            assert!(self.since_update < self.rate.frames(Duration::from_millis(250)));
            assert!(self.since_capture < self.rate.frames(Duration::from_millis(250)));
        }
    }

    fn update(&mut self, conditions: Conditions) {
        self.tick();
        self.session.update(self.clock, &conditions);
        self.updated = self.latest;
        self.since_update = 0;
        self.conditions = conditions;
        assert_eq!(check(&conditions), refusal(&conditions), "{conditions:?}");
        self.since_refusal = refusal(&conditions).map(|_| self.since_refusal.unwrap_or(0));
        self.judge();
    }

    fn capture(&mut self, frames: &[[f32; C]]) {
        self.tick();
        self.session.capture(self.clock, frames);
        if !frames.is_empty() {
            self.captured = self.latest;
            self.since_capture = 0;
        }
        let spoiled = frames.iter().flatten().any(|sample| !sample.is_finite());
        let stuck = frames.len() > self.rate.hz() as usize / 10
            && frames.windows(2).all(|pair| pair[0] == pair[1]);
        if spoiled || stuck {
            assert!(
                matches!(self.session.status(), Status::Blocked(block) if !gentle(block)),
                "bad samples left {:?}",
                self.session.status()
            );
        }
        self.judge();
    }

    fn render(&mut self, out: &mut [f32]) {
        self.tick();
        out.fill(f32::NAN);
        self.session.render(self.clock, out);
        let limit = self.rate.frames(Duration::from_millis(250));
        let restart = self.rate.frames(Duration::from_secs(2));
        let gentle = refusal(&self.conditions).is_some_and(gentle);
        for (at, sample) in out.iter().enumerate() {
            assert!(sample.abs() <= self.amplitude, "{sample} is too loud");
            if *sample == 0.0 {
                continue;
            }
            let at = at as u64;
            assert!(
                self.since_update.saturating_add(at) < limit,
                "sound without an update"
            );
            assert!(
                self.since_capture.saturating_add(at) < limit,
                "sound without capture"
            );
            assert!(
                self.since_refusal
                    .is_none_or(|since| gentle && since + at < self.ramp),
                "sound while blocked by {:?}",
                self.conditions
            );
            let since = self.since_block + at;
            assert!(since < self.ramp || since >= restart, "an early restart");
        }
        let passed = out.len() as u64;
        self.since_update = self.since_update.saturating_add(passed);
        self.since_capture = self.since_capture.saturating_add(passed);
        self.since_refusal = self.since_refusal.map(|since| since + passed);
        self.since_block += passed;
        self.judge();
    }

    fn noise(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 40) as f32 / (1u32 << 23) as f32 - 1.0
    }

    fn echo(&mut self, emitted: &[f32], walker: bool) -> Vec<[f32; C]> {
        emitted
            .iter()
            .map(|sample| {
                self.phase = (self.phase + self.step) % TAU;
                let moving = match walker {
                    true => 0.01 * self.amplitude * self.phase.sin() as f32,
                    false => 0.0,
                };
                let heard = 0.05 * sample + moving;
                std::array::from_fn(|_| heard + 1.0e-6 * self.noise())
            })
            .collect()
    }

    fn healthy(&mut self, blocks: usize, walker: bool) {
        let mut out = vec![0.0; self.rate.hz() as usize / 100];
        for _ in 0..blocks {
            self.clock = self.clock.saturating_add(Duration::from_millis(10));
            self.update(HEALTHY);
            self.render(&mut out);
            let heard = self.echo(&out, walker);
            self.capture(&heard);
        }
    }

    fn arbitrary(&mut self, source: &mut Source) {
        let stuck = self.rate.hz() as usize / 10 + 2;
        let length = source.pick(&[0, 1, 2, 7, 100, 480, 1_000, stuck]);
        let frames: Vec<[f32; C]> = match source.below(4) {
            0 => {
                let words = source.block().as_chunks::<4>().0;
                (0..length)
                    .map(|at| {
                        std::array::from_fn(|mic| {
                            words
                                .get((at * C + mic) % words.len().max(1))
                                .map_or(0.0, |word| f32::from_le_bytes(*word))
                        })
                    })
                    .collect()
            }
            1 => vec![[f32::from_bits(source.u32()); C]; length],
            kind => {
                let mut frames = self.echo(&vec![0.0; length], false);
                if kind == 3 && length > 0 {
                    let bad = source.pick(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
                    let at = source.below(length);
                    frames[at][source.below(C)] = bad;
                }
                frames
            }
        };
        self.capture(&frames);
    }
}

fn run<const C: usize>(source: &mut Source) {
    let rate = source.pick(&Rate::ALL);
    let span = rate.carrier_max_hz() - 18_000 + 1;
    let carrier = 18_000 + u32::from(source.u16()) % span;
    let level = -60.0 + source.below(37) as f32;
    let timing = Timing {
        ramp: Duration::from_millis(50 + u64::from(source.u16()) % 951),
        hold: Duration::from_secs(source.pick(&[1, 2, 60, 3_600])),
        cooldown: Duration::from_secs(source.pick(&[0, 2, 600])),
    };
    let config = Config::new(rate, carrier, level, timing).expect("the values are in range");
    let mut harness = Harness::<C> {
        session: Session::new(&config),
        rate,
        ramp: rate.frames(timing.ramp),
        amplitude: 10f64.powf(f64::from(level) / 20.0) as f32,
        step: TAU * f64::from(carrier + 60) / f64::from(rate.hz()),
        phase: 0.0,
        seed: 0x2545_f491_4f6c_dd1d,
        clock: Duration::ZERO,
        latest: Duration::ZERO,
        updated: Duration::ZERO,
        captured: Duration::ZERO,
        since_update: rate.frames(Duration::from_millis(250)),
        since_capture: rate.frames(Duration::from_millis(250)),
        conditions: Conditions::default(),
        since_refusal: None,
        since_block: 0,
    };
    let mut rendered = RENDERED;
    let mut blocks = BLOCKS;
    for _ in 0..64 {
        if source.is_empty() {
            break;
        }
        match source.below(5) {
            0 => {
                let conditions = conditions(source);
                harness.update(conditions);
            }
            1 => harness.arbitrary(source),
            2 => {
                let length = source
                    .pick(&[0, 1, 7, 480, 4_800, 12_001, 25_000, 100_000])
                    .min(rendered);
                rendered -= length;
                harness.render(&mut vec![0.0; length]);
            }
            3 => {
                let step = source.pick(&[
                    Duration::ZERO,
                    Duration::from_millis(10),
                    Duration::from_millis(249),
                    Duration::from_millis(250),
                    Duration::from_secs(2),
                    Duration::from_secs(61),
                    Duration::from_secs(151),
                    Duration::MAX,
                ]);
                harness.clock = match source.bool() {
                    true => harness.clock.saturating_sub(step),
                    false => harness.clock.saturating_add(step),
                };
            }
            _ => {
                let length = source.pick(&[1, 30, 210, 500]).min(blocks);
                blocks -= length;
                harness.healthy(length, source.bool());
            }
        }
    }
}

pub fn session(data: &[u8]) {
    let mut source = Source::new(data);
    match source.below(3) {
        0 => run::<1>(&mut source),
        1 => run::<2>(&mut source),
        _ => run::<3>(&mut source),
    }
}
