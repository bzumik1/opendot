use crate::decimate::Decimator;
use crate::frame::{FULL_SCALE, Layout};
use crate::hardware::HardwareReading;
use crate::mute::{Gate, Policy};
use crate::timeline::{Anchor, TimedReading};
use crate::wipe::Wiped;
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

fn normalise(channel: &[i32], into: &mut Vec<f64>) {
    into.clear();
    into.extend(channel.iter().map(|&s| f64::from(s) / FULL_SCALE));
}

fn narrow(wide: &[f64], into: &mut Vec<f32>) {
    into.extend(wide.iter().map(|&v| v as f32));
}

fn filtered(dec: &mut Decimator, x: &[f64], down: &mut Vec<f64>, into: &mut Vec<f32>) {
    let down = Wiped(down);
    down.0.clear();
    down.0.reserve(x.len() / dec.factor() + 1);
    dec.process(x, down.0);
    narrow(down.0, into);
}

fn emptied(channels: &mut Vec<Vec<f32>>, count: usize) {
    channels.resize_with(count, Vec::new);
    channels.iter_mut().for_each(Vec::clear);
}

#[derive(Clone, Debug)]
pub struct FrontEnd {
    mics: Vec<usize>,
    refs: Vec<usize>,
    decimation: usize,
    mic_dec: Vec<Option<Decimator>>,
    ref_dec: Vec<Option<Decimator>>,
    wideband: bool,
    normalised: Vec<f64>,
    down: Vec<f64>,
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
            normalised: Vec::new(),
            down: Vec::new(),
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
        let mut out = Output::default();
        self.empty_into(&mut out);
        out
    }

    fn empty_into(&self, out: &mut Output) {
        let wideband = if self.wideband { self.mics.len() } else { 0 };
        emptied(&mut out.wideband, wideband);
        emptied(&mut out.voice_mics, self.mics.len());
        emptied(&mut out.voice_refs, self.refs.len());
    }

    pub fn process(&mut self, gated: &[Vec<i32>]) -> Output {
        let mut out = Output::default();
        self.process_into(gated, &mut out);
        out
    }

    pub fn process_into(&mut self, gated: &[Vec<i32>], out: &mut Output) {
        self.empty_into(out);
        for (k, (dec, &m)) in self.mic_dec.iter_mut().zip(&self.mics).enumerate() {
            if !self.wideband && dec.is_none() {
                continue;
            }
            let x = Wiped(&mut self.normalised);
            normalise(&gated[m], x.0);
            if self.wideband {
                narrow(x.0, &mut out.wideband[k]);
            }
            if let Some(dec) = dec {
                filtered(dec, x.0, &mut self.down, &mut out.voice_mics[k]);
            }
        }
        for (k, (dec, &r)) in self.ref_dec.iter_mut().zip(&self.refs).enumerate() {
            if let Some(dec) = dec {
                let x = Wiped(&mut self.normalised);
                normalise(&gated[r], x.0);
                filtered(dec, x.0, &mut self.down, &mut out.voice_refs[k]);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pipeline {
    channels: usize,
    gate: Gate,
    front: FrontEnd,
    gated: Vec<Vec<i32>>,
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
            gated: Vec::new(),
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
        let mut out = Output::default();
        self.process_into(block, &mut out);
        out
    }

    pub fn process_into(&mut self, block: &[Vec<i32>], out: &mut Output) {
        if block.len() != self.channels || block.iter().any(|c| c.len() != block[0].len()) {
            self.fault();
            self.discarded_blocks += 1;
            self.front.empty_into(out);
            return;
        }
        let gated = Wiped(&mut self.gated);
        gated.0.resize_with(block.len(), Vec::new);
        for (into, channel) in gated.0.iter_mut().zip(block) {
            into.clear();
            into.extend_from_slice(channel);
        }
        self.gate.process(gated.0);
        let closed_now = self.gate.closures() != self.closures;
        self.closures = self.gate.closures();
        if closed_now || !self.gate.is_open() {
            self.front.discard();
        }
        self.front.process_into(gated.0, out);
        if closed_now || !self.gate.is_open() {
            self.discarded_blocks += 1;
            for v in out.wideband.iter_mut().chain(out.voice_mics.iter_mut()) {
                v.iter_mut().for_each(|x| *x = 0.0);
            }
            self.front.discard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Sku, UL9_CHANNELS};
    use crate::mute::MuteReading;
    use crate::wipe::Wipe;

    #[test]
    fn no_sample_stays_in_the_scratch_after_a_block() {
        let layout = Layout::ul9(Sku::Tlv320adc5140);
        let policy = Policy::synthetic(layout.rate);
        let mut pipe = Pipeline::new(&layout, policy, true).unwrap();
        let mut out = Output::default();
        let mut heard = false;
        for index in 0..60 {
            let frame = index * 1920;
            pipe.anchor(Anchor::nominal(frame + 1920, layout.rate));
            pipe.observe(TimedReading {
                reading: MuteReading::Unmuted,
                taken_ns: Anchor::nominal(frame, layout.rate).mono_ns,
            });
            let block = vec![vec![1 << 29; 1920]; UL9_CHANNELS];
            pipe.process_into(&block, &mut out);
            heard |= out.voice_mics[0].iter().any(|&v| v != 0.0);
            assert!(pipe.gated.iter().flatten().all(|&v| v == 0));
            assert!(pipe.front.normalised.iter().all(|&v| v == 0.0));
            assert!(pipe.front.down.iter().all(|&v| v == 0.0));
        }
        assert!(heard);
        assert_eq!(pipe.gated.len(), UL9_CHANNELS);
        assert!(!pipe.front.down.is_empty());
        out.wipe();
        assert!(out.voice_mics.iter().flatten().all(|&v| v == 0.0));
        assert_eq!(out.voice_mics[0].len(), 320);
        pipe.process_into(&vec![vec![1; 3]; 2], &mut out);
        assert!(
            out.voice_mics
                .iter()
                .chain(&out.wideband)
                .all(Vec::is_empty)
        );
    }
}
