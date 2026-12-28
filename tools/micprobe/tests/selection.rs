mod common;

use common::at;
use micprobe::decimate::Decimator;
use micprobe::frame::{FULL_SCALE, Layout, Sku, UL9_CHANNELS};
use micprobe::mute::{Gate, MuteReading, Policy};
use micprobe::split::{FrontEnd, Output, Pipeline, Selection};
use micprobe::synth::Rng;
use micprobe::timeline::Anchor;

const RATE: u32 = 96_000;
const BLOCKS: [usize; 14] = [960, 1, 1, 5, 7, 11, 23, 959, 241, 100, 1920, 1, 6, 1003];
const SELECTIONS: [(&[usize], &[usize]); 6] = [
    (&[0], &[]),
    (&[1], &[]),
    (&[2], &[1]),
    (&[0, 2], &[0, 1]),
    (&[], &[0]),
    (&[0, 1, 2], &[0, 1]),
];

fn layout() -> Layout {
    Layout::ul9(Sku::Tlv320adc5140)
}

fn noise(rng: &mut Rng, frames: usize) -> Vec<Vec<i32>> {
    (0..UL9_CHANNELS)
        .map(|_| {
            (0..frames)
                .map(|_| (rng.uniform() * f64::from(i32::MAX)) as i32)
                .collect()
        })
        .collect()
}

fn feed(
    pipe: &mut Pipeline,
    frame: usize,
    block: &[Vec<i32>],
    reading: MuteReading,
    read_at: usize,
) -> Output {
    let frames = block[0].len();
    pipe.anchor(Anchor::nominal((frame + frames) as u64, RATE));
    pipe.observe(at(read_at, reading));
    pipe.process(block)
}

fn bits(channel: &[f32]) -> Vec<u32> {
    channel.iter().map(|v| v.to_bits()).collect()
}

fn assert_same_where_selected(full: &Output, some: &Output, mics: &[usize], refs: &[usize]) {
    assert_eq!(some.wideband, full.wideband);
    for (all, few, wanted) in [
        (&full.voice_mics, &some.voice_mics, mics),
        (&full.voice_refs, &some.voice_refs, refs),
    ] {
        assert_eq!(few.len(), all.len());
        for (k, (a, f)) in all.iter().zip(few).enumerate() {
            if wanted.contains(&k) {
                assert_eq!(bits(f), bits(a), "channel {k}");
            } else {
                assert!(f.is_empty(), "channel {k}");
            }
        }
    }
}

fn assert_same_history(full: &Pipeline, some: &Pipeline) {
    assert_eq!(some.gate().is_open(), full.gate().is_open());
    assert_eq!(some.gate().state(), full.gate().state());
    assert_eq!(some.gate().closures(), full.gate().closures());
    assert_eq!(some.gate().events(), full.gate().events());
    assert_eq!(some.gate().frames(), full.gate().frames());
    assert_eq!(some.discarded_blocks(), full.discarded_blocks());
}

#[test]
fn selected_channels_are_bit_identical_through_mutes_and_restarts() {
    for (mics, refs) in SELECTIONS {
        for wideband in [false, true] {
            let selection = Selection { mics, refs };
            let policy = Policy::synthetic(RATE);
            let mut full = Pipeline::new(&layout(), policy, wideband).unwrap();
            let mut some = Pipeline::selecting(&layout(), policy, wideband, selection).unwrap();
            let mut rng = Rng::new(7);
            let mut frame = 0;
            let mut released = 0;
            for index in 0..1500 {
                if index == 900 {
                    full.xrun();
                    some.xrun();
                }
                let block = noise(&mut rng, BLOCKS[index % BLOCKS.len()]);
                let reading = if (500..560).contains(&index) {
                    MuteReading::Muted
                } else {
                    MuteReading::Unmuted
                };
                let a = feed(&mut full, frame, &block, reading, frame);
                let b = feed(&mut some, frame, &block, reading, frame);
                assert_same_where_selected(&a, &b, mics, refs);
                assert_same_history(&full, &some);
                released += b
                    .voice_mics
                    .iter()
                    .chain(&b.voice_refs)
                    .flatten()
                    .filter(|&&v| v != 0.0)
                    .count();
                frame += block[0].len();
            }
            assert!(full.gate().closures() >= 2);
            assert!(released > 1000, "{mics:?} {refs:?} released {released}");
        }
    }
}

fn open_pair(mics: &[usize]) -> (Pipeline, Pipeline, usize, Rng) {
    let policy = Policy::synthetic(RATE);
    let selection = Selection { mics, refs: &[] };
    let mut full = Pipeline::new(&layout(), policy, false).unwrap();
    let mut some = Pipeline::selecting(&layout(), policy, false, selection).unwrap();
    let mut rng = Rng::new(11);
    let mut frame = 0;
    for _ in 0..200 {
        let block = noise(&mut rng, 960);
        feed(&mut full, frame, &block, MuteReading::Unmuted, frame);
        feed(&mut some, frame, &block, MuteReading::Unmuted, frame);
        frame += 960;
    }
    assert!(some.gate().is_open());
    (full, some, frame, rng)
}

#[test]
fn a_block_wrong_only_in_an_unselected_channel_closes_the_gate_as_before() {
    let short: fn(&mut Vec<Vec<i32>>) = |b| b[2].truncate(959);
    let short_reference: fn(&mut Vec<Vec<i32>>) = |b| b[5].truncate(1);
    let long_unwired: fn(&mut Vec<Vec<i32>>) = |b| b[3].push(1);
    let missing: fn(&mut Vec<Vec<i32>>) = |b| b.truncate(5);
    for damage in [short, short_reference, long_unwired, missing] {
        let (mut full, mut some, frame, mut rng) = open_pair(&[0]);
        let mut block = noise(&mut rng, 960);
        damage(&mut block);
        let a = feed(&mut full, frame, &block, MuteReading::Unmuted, frame);
        let b = feed(&mut some, frame, &block, MuteReading::Unmuted, frame);
        assert!(!some.gate().is_open());
        assert!(a.voice_mics.iter().chain(&b.voice_mics).all(Vec::is_empty));
        assert_same_history(&full, &some);
    }
}

#[test]
fn the_cut_check_still_reads_the_unselected_microphones() {
    for silent in [vec![1], vec![2], vec![1, 2], vec![0, 1, 2]] {
        let (mut full, mut some, mut frame, mut rng) = open_pair(&[0]);
        for _ in 0..20 {
            let mut block = noise(&mut rng, 960);
            for &mic in &silent {
                block[mic].fill(0);
            }
            feed(&mut full, frame, &block, MuteReading::Unmuted, frame);
            feed(&mut some, frame, &block, MuteReading::Unmuted, frame);
            frame += 960;
        }
        assert!(!some.gate().is_open(), "{silent:?}");
        assert_same_history(&full, &some);
    }
}

#[test]
fn a_cut_in_the_middle_of_a_block_releases_nothing() {
    for silent in [0, 2] {
        let (mut full, mut some, mut frame, mut rng) = open_pair(&[0]);
        let mut gate = Gate::new(Policy::synthetic(RATE), layout().mics());
        let mut replay = Rng::new(11);
        for start in (0..frame).step_by(960) {
            let mut block = noise(&mut replay, 960);
            gate.anchor(Anchor::nominal((start + 960) as u64, RATE));
            gate.observe(at(start, MuteReading::Unmuted));
            gate.process(&mut block);
        }
        let closures = full.gate().closures();
        let mut block = noise(&mut rng, 8000);
        block[silent][1000..].fill(0);
        let mut gated = block.clone();
        gate.anchor(Anchor::nominal((frame + 8000) as u64, RATE));
        gate.observe(at(frame, MuteReading::Unmuted));
        gate.process(&mut gated);
        assert!(!gate.is_open());
        assert!(gated[0].iter().any(|&v| v != 0), "nothing passed the gate");
        let a = feed(&mut full, frame, &block, MuteReading::Unmuted, frame);
        let b = feed(&mut some, frame, &block, MuteReading::Unmuted, frame);
        assert_eq!(full.gate().closures(), closures + 1);
        assert_eq!(b.voice_mics[0].len(), 8000 / 6);
        assert!(
            a.voice_mics
                .iter()
                .chain(&b.voice_mics)
                .flatten()
                .all(|&v| v == 0.0),
            "microphone {silent}"
        );
        assert_same_history(&full, &some);
        frame += 8000;
        let block = noise(&mut rng, 960);
        let b = feed(&mut some, frame, &block, MuteReading::Unmuted, frame);
        assert!(b.voice_mics[0].iter().all(|&v| v == 0.0));
    }
}

fn alone(history: &mut Decimator, channel: &[i32]) -> Vec<u32> {
    let x: Vec<f64> = channel.iter().map(|&v| f64::from(v) / FULL_SCALE).collect();
    history
        .run(&x)
        .into_iter()
        .map(|v| (v as f32).to_bits())
        .collect()
}

#[test]
fn each_selected_channel_is_its_own_input_filtered_with_its_own_history() {
    for (mics, refs) in SELECTIONS {
        let layout = layout();
        let selection = Selection { mics, refs };
        let mut front = FrontEnd::selecting(&layout, false, selection).unwrap();
        let mut own = vec![Decimator::to_voice(RATE).unwrap(); UL9_CHANNELS];
        let mut rng = Rng::new(13);
        for (index, &frames) in BLOCKS.iter().cycle().take(100).enumerate() {
            if index == 40 {
                front.discard();
                for &mic in &layout.mics() {
                    own[mic].clear_history();
                }
            }
            if index == 71 {
                front.restart();
                own.iter_mut().for_each(Decimator::restart);
            }
            let block = noise(&mut rng, frames);
            let out = front.process(&block);
            for (got, inputs, wanted) in [
                (&out.voice_mics, layout.mics(), mics),
                (&out.voice_refs, layout.refs(), refs),
            ] {
                for &k in wanted {
                    let channel = inputs[k];
                    assert_eq!(
                        bits(&got[k]),
                        alone(&mut own[channel], &block[channel]),
                        "block {index}, channel {channel}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_discard_forgets_the_selected_microphones_and_a_restart_every_selected_channel() {
    for mic in 0..3 {
        let selection = Selection {
            mics: &[mic],
            refs: &[1],
        };
        let mut front = FrontEnd::selecting(&layout(), false, selection).unwrap();
        let mut rng = Rng::new(17);
        let silence = vec![vec![0; 960]; UL9_CHANNELS];
        let heard = |channel: &[f32]| channel.iter().any(|&v| v != 0.0);
        front.process(&noise(&mut rng, 960));
        front.discard();
        let out = front.process(&silence);
        assert!(!heard(&out.voice_mics[mic]) && heard(&out.voice_refs[1]));
        front.process(&noise(&mut rng, 960));
        front.restart();
        let out = front.process(&silence);
        assert!(!heard(&out.voice_mics[mic]) && !heard(&out.voice_refs[1]));
    }
}

#[test]
fn a_selection_of_a_channel_the_layout_lacks_is_refused() {
    let policy = Policy::synthetic(RATE);
    for (mics, refs) in [(&[3][..], &[][..]), (&[], &[2])] {
        let selection = Selection { mics, refs };
        assert!(FrontEnd::selecting(&layout(), false, selection).is_none());
        assert!(Pipeline::selecting(&layout(), policy, false, selection).is_none());
    }
}
