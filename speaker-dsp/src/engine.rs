use crate::{
    average::Average,
    bands::{Bands, PIECE},
    biquad::{Cascade, Coefficients, Memory, high_pass, run_chain},
    heat::Heat,
    level::{Ceiling, FLAT_CEILING_DBFS, Ramp, amplitude},
    limiter::Limiter,
    profile::{Limit, MAX_FILTERS},
    tuning::Tuning,
};
use std::{
    array::{from_mut, from_ref},
    fmt,
    time::{Duration, Instant},
};

pub const MAKE_UP_DB: f64 = 0.0;
const _: () = assert!(MAKE_UP_DB <= 0.0);
const LOOK_AHEAD_SECONDS: f64 = 0.002;
const RELEASE_SECONDS: f64 = 0.05;
const VOLUME_SECONDS: f64 = 0.02;
const GATE_SECONDS: f64 = 0.005;
const HEAT_SECONDS: f64 = 0.1;
const RING_SECONDS: f64 = 0.02;
const CHAIN: usize = 4;

mod sealed {
    pub trait Sealed {}
    impl Sealed for i16 {}
    impl Sealed for [u8; 2] {}
    impl Sealed for f32 {}
}

pub trait Sample: Copy + sealed::Sealed {
    fn read(self) -> f64;
    fn write(value: f64, ceiling: Ceiling) -> Self;
}

impl Sample for i16 {
    #[inline]
    fn read(self) -> f64 {
        f64::from(self) / 32_768.0
    }

    #[inline]
    fn write(value: f64, ceiling: Ceiling) -> Self {
        let limit = f64::from(ceiling.limit());
        (value * limit).round().clamp(-limit, limit) as i16
    }
}

impl Sample for [u8; 2] {
    #[inline]
    fn read(self) -> f64 {
        i16::from_le_bytes(self).read()
    }

    #[inline]
    fn write(value: f64, ceiling: Ceiling) -> Self {
        i16::write(value, ceiling).to_le_bytes()
    }
}

impl Sample for f32 {
    #[inline]
    fn read(self) -> f64 {
        f64::from(self)
    }

    #[inline]
    fn write(value: f64, ceiling: Ceiling) -> Self {
        let limit = f32::from(ceiling.limit()) / 32_768.0;
        ((value * f64::from(limit)) as f32).clamp(-limit, limit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Mono,
    Stereo,
}

impl Layout {
    pub fn channels(self) -> usize {
        match self {
            Layout::Mono => 1,
            Layout::Stereo => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    pub percent: u8,
    pub muted: bool,
    pub bypass: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Failed,
    NotStarted,
    Partial,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Fault::Failed => "the speaker engine failed",
            Fault::NotStarted => "no stream was started",
            Fault::Partial => "the last frame is not complete",
        })
    }
}

impl std::error::Error for Fault {}

pub struct Engine {
    tuning: Tuning,
    ceiling: Ceiling,
    trim: f64,
    volume: Ramp,
    tone: Option<usize>,
    memories: [Memory; MAX_FILTERS],
    high_pass: Cascade<2>,
    bands: Bands,
    full: Limiter<1>,
    average: Average,
    heat: Heat,
    cooling: Ramp,
    gate: Ramp,
    played_until: Option<Instant>,
    started: bool,
    failed: bool,
}

fn frames(rate: f64, seconds: f64) -> usize {
    (rate * seconds) as usize
}

fn loudness(percent: u8) -> f64 {
    f64::from(percent.min(100)) / 100.0
}

fn opening(percent: u8, muted: bool) -> f64 {
    if muted || percent == 0 { 0.0 } else { 1.0 }
}

fn clean(x: f64) -> f64 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

impl Engine {
    pub fn new(tuning: Tuning, requested: Ceiling) -> Self {
        let rate = tuning.rate.hz();
        let limit = |limit: Limit| amplitude(tuning.limits.decibels(limit));
        let thresholds = [Limit::Low, Limit::LowMid, Limit::HighMid, Limit::High].map(limit);
        Self {
            ceiling: if tuning.outcome().is_ok() {
                requested
            } else {
                requested.at_most(FLAT_CEILING_DBFS)
            },
            trim: tuning.trim * amplitude(MAKE_UP_DB),
            volume: Ramp::new(0.0, frames(rate, VOLUME_SECONDS)),
            tone: None,
            memories: [Memory::default(); MAX_FILTERS],
            high_pass: Cascade::new(high_pass(rate)),
            bands: Bands::new(rate, thresholds),
            full: Limiter::new(
                [limit(Limit::Full)],
                frames(rate, LOOK_AHEAD_SECONDS),
                [rate * RELEASE_SECONDS],
            ),
            average: Average::new(rate, limit(Limit::Average)),
            heat: Heat::default(),
            cooling: Ramp::new(0.0, frames(rate, HEAT_SECONDS)),
            gate: Ramp::new(0.0, frames(rate, GATE_SECONDS)),
            played_until: None,
            started: false,
            failed: false,
            tuning,
        }
    }

    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    pub fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    pub fn latency_frames(&self) -> usize {
        self.bands.latency() + self.full.latency()
    }

    pub fn tail_frames(&self) -> usize {
        self.latency_frames() + frames(self.tuning.rate.hz(), RING_SECONDS)
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn set_temperature(&mut self, celsius: Option<f64>, now: Instant) {
        self.heat.read(celsius, now);
    }

    pub fn set_level(&mut self, percent: u8, muted: bool) {
        self.volume.follow(loudness(percent));
        self.gate.follow(opening(percent, muted));
    }

    pub fn begin(&mut self, start: Start, now: Instant) {
        if let Some(until) = self.played_until {
            self.average.unplayed(until.saturating_duration_since(now));
            self.average.rest(now.saturating_duration_since(until));
            self.played_until = Some(now);
        }
        self.tone = if start.bypass {
            None
        } else {
            self.tuning.position(start.percent.min(100))
        };
        self.memories.fill(Memory::default());
        self.high_pass.clear();
        self.bands.clear();
        self.full.clear();
        self.volume.jump(loudness(start.percent));
        self.gate.jump(opening(start.percent, start.muted));
        self.cooling.jump(amplitude(self.heat.decibels(now)));
        self.started = true;
    }

    pub fn process_s16le(
        &mut self,
        pcm: &mut [u8],
        layout: Layout,
        now: Instant,
    ) -> Result<(), Fault> {
        let (samples, rest) = pcm.as_chunks_mut::<2>();
        if rest.is_empty() {
            self.process(samples, layout, now)
        } else {
            pcm.fill(0);
            Err(Fault::Partial)
        }
    }

    pub fn process<S: Sample>(
        &mut self,
        pcm: &mut [S],
        layout: Layout,
        now: Instant,
    ) -> Result<(), Fault> {
        let refused = if self.failed {
            Some(Fault::Failed)
        } else if !self.started {
            Some(Fault::NotStarted)
        } else if !pcm.len().is_multiple_of(layout.channels()) {
            Some(Fault::Partial)
        } else {
            None
        };
        if let Some(fault) = refused {
            pcm.fill(S::write(0.0, self.ceiling));
            return Err(fault);
        }
        self.cooling.follow(amplitude(self.heat.decibels(now)));
        for piece in pcm.chunks_mut(PIECE * layout.channels()) {
            self.failed |= !match layout {
                Layout::Mono => self.piece::<S, 1>(piece),
                Layout::Stereo => self.piece::<S, 2>(piece),
            };
        }
        let seconds = (pcm.len() / layout.channels()) as f64 / self.tuning.rate.hz();
        let from = self.played_until.map_or(now, |until| until.max(now));
        self.played_until = from.checked_add(Duration::from_secs_f64(seconds));
        if self.failed {
            pcm.fill(S::write(0.0, self.ceiling));
            return Err(Fault::Failed);
        }
        Ok(())
    }

    fn piece<S: Sample, const CHANNELS: usize>(&mut self, pcm: &mut [S]) -> bool {
        let sections: &[Coefficients] = self
            .tone
            .and_then(|tone| self.tuning.tones.get(tone))
            .map_or(&[], |tone| &tone.sections);
        let mut buffer = [0.0; PIECE];
        let frames = pcm.as_chunks_mut::<CHANNELS>().0;
        let Some(block) = buffer.get_mut(..frames.len()) else {
            return false;
        };
        let mut volume = self.volume;
        for (x, frame) in block.iter_mut().zip(&*frames) {
            let sum: f64 = frame.iter().map(|sample| clean(sample.read())).sum();
            *x = sum / CHANNELS as f64 * volume.advance();
        }
        self.volume = volume;
        let (chains, single) = sections.as_chunks::<CHAIN>();
        let chained = self.memories.as_chunks_mut::<CHAIN>().0;
        for (chain, memories) in chains.iter().zip(chained) {
            run_chain(chain, memories, block);
        }
        let rest = self.memories.iter_mut().skip(chains.len() * CHAIN);
        for (section, memory) in single.iter().zip(rest) {
            run_chain(from_ref(section), from_mut(memory), block);
        }
        self.high_pass.run_block(block);
        for x in &mut *block {
            *x *= self.trim;
        }
        self.bands.run_block(block);
        self.full.run_block(block.as_chunks_mut::<1>().0);
        let mut sound = true;
        let (mut average, mut cooling, mut gate) = (self.average, self.cooling, self.gate);
        for (x, frame) in block.iter().zip(frames) {
            let output = average.run(*x) * cooling.advance();
            sound &= output.is_finite();
            frame.fill(S::write(
                output.clamp(-1.0, 1.0) * gate.advance(),
                self.ceiling,
            ));
        }
        (self.average, self.cooling, self.gate) = (average, cooling, gate);
        self.memories.iter_mut().for_each(Memory::settle);
        self.high_pass.settle();
        self.bands.settle();
        self.average.settle();
        sound && self.sound()
    }

    fn sound(&mut self) -> bool {
        self.trim.is_finite()
            && [&self.volume, &self.cooling, &self.gate]
                .into_iter()
                .all(Ramp::sound)
            && self.memories.iter().all(Memory::sound)
            && self.high_pass.sound()
            && self.bands.sound()
            && self.average.sound()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        profile::{Refusal, checksum_line},
        tuning::Rate,
    };

    fn equalized() -> Tuning {
        let body = "opendot-speaker-profile 1\namplifier max98396\nsource measured\nstep 100\npeak 1000 -6 1\npeak 3000 -3 2\n";
        let profile = format!("{body}{}", checksum_line(body)).into_bytes();
        let tuning = Tuning::load(Ok(profile), Rate::Hz96000);
        assert!(tuning.outcome().is_ok());
        tuning
    }

    fn engine(tuning: Tuning) -> Engine {
        let mut engine = Engine::new(tuning, Ceiling::new(-12).unwrap());
        engine.begin(
            Start {
                percent: 100,
                muted: false,
                bypass: false,
            },
            Instant::now(),
        );
        engine
    }

    #[test]
    fn a_broken_state_silences_the_whole_buffer_and_latches() {
        type Poison = Box<dyn Fn(&mut Engine)>;
        let mut delayed: Vec<Poison> = vec![Box::new(|e| e.full.poison(0))];
        delayed.extend((0..4).map(|n| Box::new(move |e: &mut Engine| e.bands.poison(n)) as Poison));
        let mut poisons: Vec<Poison> = vec![
            Box::new(|e| e.trim = f64::NAN),
            Box::new(|e| e.trim = f64::INFINITY),
            Box::new(|e| e.volume.poison()),
            Box::new(|e| e.cooling.poison()),
            Box::new(|e| e.gate.poison()),
            Box::new(|e| e.average.poison()),
        ];
        poisons
            .extend((0..2 * MAX_FILTERS).map(|n| {
                Box::new(move |e: &mut Engine| e.memories[n / 2].poison(n % 2)) as Poison
            }));
        poisons.extend(
            (0..4).map(|n| Box::new(move |e: &mut Engine| e.high_pass.poison(n)) as Poison),
        );
        poisons
            .extend((4..32).map(|n| Box::new(move |e: &mut Engine| e.bands.poison(n)) as Poison));
        let buffers = [(&delayed, 4_000), (&poisons, 4_000), (&poisons, 1)];
        let tunings: [fn() -> Tuning; 2] =
            [equalized, || Tuning::flat(Rate::Hz96000, Refusal::Missing)];
        let cases = tunings.iter().flat_map(|tuning| {
            buffers.iter().flat_map(move |(poisons, frames)| {
                poisons.iter().map(move |poison| (tuning, poison, *frames))
            })
        });
        for (which, (tuning, poison, frames)) in cases.enumerate() {
            let mut engine = engine(tuning());
            let now = Instant::now();
            let loud: Vec<f32> = (0..4_000).map(|n| (n as f32 * 0.1).sin()).collect();
            let mut pcm = loud.clone();
            assert_eq!(engine.process(&mut pcm, Layout::Mono, now), Ok(()));
            assert!(pcm.iter().any(|sample| *sample != 0.0));
            poison(&mut engine);
            let mut pcm = loud[..frames].to_vec();
            let result = engine.process(&mut pcm, Layout::Mono, now);
            assert_eq!(result, Err(Fault::Failed), "{which}");
            assert!(pcm.iter().all(|sample| *sample == 0.0), "{which}");
            engine.begin(
                Start {
                    percent: 100,
                    muted: false,
                    bypass: true,
                },
                now,
            );
            let mut pcm = loud;
            let result = engine.process(&mut pcm, Layout::Mono, now);
            assert_eq!(result, Err(Fault::Failed), "{which}");
            assert!(pcm.iter().all(|sample| *sample == 0.0), "{which}");
        }
    }
}
