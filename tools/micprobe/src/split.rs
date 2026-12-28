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

#[derive(Clone, Copy, Debug)]
pub struct Selection<'a> {
    pub mics: &'a [usize],
    pub refs: &'a [usize],
}

fn decimators(
    dec: &Decimator,
    channels: usize,
    wanted: &[usize],
) -> Option<Vec<Option<Decimator>>> {
    if wanted.iter().any(|&k| k >= channels) {
        return None;
    }
    Some(
        (0..channels)
            .map(|k| wanted.contains(&k).then(|| dec.clone()))
            .collect(),
    )
}

fn normalised(channel: &[i32]) -> Vec<f64> {
    channel.iter().map(|&s| f64::from(s) / FULL_SCALE).collect()
}

fn filtered(dec: &mut Option<Decimator>, x: &[f64]) -> Vec<f32> {
    dec.as_mut().map_or_else(Vec::new, |d| {
        d.run(x).into_iter().map(|v| v as f32).collect()
    })
}

#[derive(Clone, Debug)]
pub struct FrontEnd {
    mics: Vec<usize>,
    refs: Vec<usize>,
    decimation: usize,
    mic_dec: Vec<Option<Decimator>>,
    ref_dec: Vec<Option<Decimator>>,
    wideband: bool,
}

impl FrontEnd {
    pub fn new(layout: &Layout, wideband: bool) -> Option<FrontEnd> {
        let mics: Vec<usize> = (0..layout.mics().len()).collect();
        let refs: Vec<usize> = (0..layout.refs().len()).collect();
        let all = Selection {
            mics: &mics,
            refs: &refs,
        };
        FrontEnd::selecting(layout, wideband, all)
    }

    pub fn selecting(
        layout: &Layout,
        wideband: bool,
        selection: Selection<'_>,
    ) -> Option<FrontEnd> {
        let mics = layout.mics();
        let refs = layout.refs();
        let dec = Decimator::to_voice(layout.rate)?;
        Some(FrontEnd {
            mic_dec: decimators(&dec, mics.len(), selection.mics)?,
            ref_dec: decimators(&dec, refs.len(), selection.refs)?,
            decimation: dec.factor(),
            mics,
            refs,
            wideband,
        })
    }

    pub fn decimation(&self) -> usize {
        self.decimation
    }

    pub fn discard(&mut self) {
        self.mic_dec
            .iter_mut()
            .flatten()
            .for_each(Decimator::clear_history);
    }

    pub fn restart(&mut self) {
        self.mic_dec
            .iter_mut()
            .chain(&mut self.ref_dec)
            .flatten()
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
        let mut out = Output::default();
        for (dec, &m) in self.mic_dec.iter_mut().zip(&self.mics) {
            if !self.wideband && dec.is_none() {
                out.voice_mics.push(Vec::new());
                continue;
            }
            let x = normalised(&gated[m]);
            if self.wideband {
                out.wideband.push(x.iter().map(|&v| v as f32).collect());
            }
            out.voice_mics.push(filtered(dec, &x));
        }
        for (dec, &r) in self.ref_dec.iter_mut().zip(&self.refs) {
            let samples = match dec {
                Some(_) => filtered(dec, &normalised(&gated[r])),
                None => Vec::new(),
            };
            out.voice_refs.push(samples);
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
        Pipeline::with_front(layout, policy, FrontEnd::new(layout, wideband)?)
    }

    pub fn selecting(
        layout: &Layout,
        policy: Policy,
        wideband: bool,
        selection: Selection<'_>,
    ) -> Option<Pipeline> {
        let front = FrontEnd::selecting(layout, wideband, selection)?;
        Pipeline::with_front(layout, policy, front)
    }

    fn with_front(layout: &Layout, policy: Policy, front: FrontEnd) -> Option<Pipeline> {
        if policy.rate != layout.rate {
            return None;
        }
        Some(Pipeline {
            channels: layout.channels(),
            gate: Gate::new(policy, layout.mics()),
            front,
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
