use crate::decimate::Decimator;
use crate::frame::{FULL_SCALE, Layout};
use crate::hardware::HardwareReading;
use crate::mute::{Gate, Policy};
use crate::timeline::{Anchor, TimedReading};
use std::num::NonZeroUsize;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub wideband: Vec<Vec<f32>>,
    pub voice_mics: Vec<Vec<f32>>,
    pub voice_refs: Vec<Vec<f32>>,
}

#[derive(Clone, Debug)]
pub struct FrontEnd {
    mics: Vec<usize>,
    refs: Vec<usize>,
    decimation: usize,
    mic_dec: Vec<Decimator>,
    ref_dec: Vec<Decimator>,
    wideband: bool,
}

impl FrontEnd {
    pub fn new(layout: &Layout, wideband: bool) -> Option<FrontEnd> {
        let mics = layout.mics();
        let refs = layout.refs();
        let dec = Decimator::to_voice(layout.rate)?;
        let dec_factor = dec.factor();
        Some(FrontEnd {
            mic_dec: vec![dec.clone(); mics.len()],
            ref_dec: vec![dec; refs.len()],
            decimation: dec_factor,
            mics,
            refs,
            wideband,
        })
    }

    pub fn decimation(&self) -> usize {
        self.decimation
    }

    pub fn discard(&mut self) {
        self.mic_dec.iter_mut().for_each(Decimator::clear_history);
    }

    pub fn restart(&mut self) {
        self.mic_dec
            .iter_mut()
            .chain(&mut self.ref_dec)
            .for_each(Decimator::restart);
    }

    pub fn empty(&self) -> Output {
        let wideband = if self.wideband { self.mics.len() } else { 0 };
        Output {
            wideband: vec![Vec::new(); wideband],
            voice_mics: vec![Vec::new(); self.mics.len()],
            voice_refs: vec![Vec::new(); self.refs.len()],
        }
    }

    pub fn process(&mut self, gated: &[Vec<i32>]) -> Output {
        let norm =
            |c: &[i32]| -> Vec<f64> { c.iter().map(|&s| f64::from(s) / FULL_SCALE).collect() };
        let mut out = Output::default();
        for (k, &m) in self.mics.iter().enumerate() {
            let x = norm(&gated[m]);
            if self.wideband {
                out.wideband.push(x.iter().map(|&v| v as f32).collect());
            }
            out.voice_mics.push(
                self.mic_dec[k]
                    .run(&x)
                    .into_iter()
                    .map(|v| v as f32)
                    .collect(),
            );
        }
        for (k, &r) in self.refs.iter().enumerate() {
            let x = norm(&gated[r]);
            out.voice_refs.push(
                self.ref_dec[k]
                    .run(&x)
                    .into_iter()
                    .map(|v| v as f32)
                    .collect(),
            );
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct Pipeline {
    channels: usize,
    gate: Gate,
    front: FrontEnd,
    closures: u64,
    discarded_blocks: u64,
}

impl Pipeline {
    pub fn new(layout: &Layout, policy: Policy, wideband: bool) -> Option<Pipeline> {
        if policy.rate != layout.rate {
            return None;
        }
        Some(Pipeline {
            channels: layout.channels(),
            gate: Gate::new(policy, layout.mics()),
            front: FrontEnd::new(layout, wideband)?,
            closures: 0,
            discarded_blocks: 0,
        })
    }

    pub fn gate(&self) -> &Gate {
        &self.gate
    }

    pub fn limit_events(&mut self, limit: NonZeroUsize) {
        self.gate.limit_events(limit);
    }

    pub fn microphone_delay_frames(&self) -> usize {
        self.gate.policy().retention()
    }

    pub fn reference_offset(&self) -> usize {
        self.microphone_delay_frames() / self.front.decimation()
    }

    pub fn discarded_blocks(&self) -> u64 {
        self.discarded_blocks
    }

    pub fn anchor(&mut self, anchor: Anchor) {
        self.gate.anchor(anchor);
    }

    pub fn observe(&mut self, timed: TimedReading) {
        self.gate.observe(timed);
    }

    pub fn confirm_hardware(&mut self, reading: HardwareReading) {
        self.gate.confirm_hardware(reading);
    }

    pub fn confirm_simulated(&mut self, timed: TimedReading) {
        self.gate.confirm_simulated(timed);
    }

    pub fn xrun(&mut self) {
        self.gate.xrun();
        self.front.restart();
        self.closures = self.gate.closures();
    }

    pub fn fault(&mut self) {
        self.gate.fault();
        self.front.restart();
        self.closures = self.gate.closures();
    }

    pub fn process(&mut self, block: &[Vec<i32>]) -> Output {
        if block.len() != self.channels || block.iter().any(|c| c.len() != block[0].len()) {
            self.fault();
            self.discarded_blocks += 1;
            return self.front.empty();
        }
        let mut gated = block.to_vec();
        self.gate.process(&mut gated);
        let closed_now = self.gate.closures() != self.closures;
        self.closures = self.gate.closures();
        if closed_now || !self.gate.is_open() {
            self.front.discard();
        }
        let mut out = self.front.process(&gated);
        if closed_now || !self.gate.is_open() {
            self.discarded_blocks += 1;
            for v in out.wideband.iter_mut().chain(out.voice_mics.iter_mut()) {
                v.iter_mut().for_each(|x| *x = 0.0);
            }
            self.front.discard();
        }
        out
    }
}
