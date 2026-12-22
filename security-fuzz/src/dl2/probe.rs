use super::*;
use crate::{pcm::Attenuated, source::Source};

const RATES: [u32; 14] = [
    48_000, 44_100, 8_000, 96_000, 192_000, 95_999, 96_001, 8_001, 191_999, 22_050, 11_025, 7_999,
    192_001, 0,
];

#[derive(Clone, Debug, PartialEq)]
struct Heard {
    streams: usize,
    frames: u64,
    loud: bool,
    sum: u64,
}

struct Ear {
    heard: Heard,
    writes: usize,
    broken_after: usize,
}

impl Ear {
    fn new(broken_after: usize) -> Self {
        Self {
            heard: Heard {
                streams: 0,
                frames: 0,
                loud: false,
                sum: 0,
            },
            writes: 0,
            broken_after,
        }
    }
}

impl Sink for &mut Ear {
    fn begin(&mut self, format: Format) {
        assert_eq!(format, FORMAT);
        self.heard.streams += 1;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        assert!(self.heard.streams > 0, "sound before a format");
        assert!(!cancel.load(Ordering::SeqCst), "sound after a stop");
        assert!(!pcm.is_empty() && pcm.len() <= BLOCK_BYTES);
        let (frames, []) = pcm.as_chunks::<4>() else {
            panic!("half a frame");
        };
        for [a, b, c, d] in frames {
            assert_eq!((a, b), (c, d), "the two sides differ");
            let sample = u16::from_le_bytes([*a, *b]);
            self.heard.loud |= sample != 0;
            self.heard.frames += 1;
            self.heard.sum = self.heard.sum.rotate_left(7) ^ u64::from(sample).wrapping_mul(0x9e37);
        }
        self.writes += 1;
        self.writes <= self.broken_after
    }

    fn drain(&mut self, _: &AtomicBool) -> bool {
        true
    }
}

fn format(source: &mut Source) -> Format {
    let rate = match source.byte() % 4 {
        0 => source.number() as u32,
        _ => source.pick(&RATES),
    };
    Format {
        rate,
        channels: source.pick(&[1, 2, 1, 2, 0, 3, u16::MAX]),
    }
}

fn output(percent: u8, muted: bool) -> Arc<Output> {
    let output = Arc::new(Output::default());
    output.set_percent(percent, "a probe");
    output.set_muted(muted, "a probe");
    output
}

fn play(format: Format, output: &Arc<Output>, pcm: &[u8], piece: usize) -> Option<Heard> {
    let mut ear = Ear::new(usize::MAX);
    let cancel = AtomicBool::new(false);
    let mut chain = Attenuated::new(Dl2::new(&mut ear, Arc::clone(output)), Arc::clone(output));
    chain.begin(format);
    for piece in pcm.chunks(piece) {
        if !chain.write(piece, &cancel) {
            return None;
        }
    }
    let played = chain.drain(&cancel);
    drop(chain);
    played.then_some(ear.heard)
}

pub fn whole(data: &[u8]) {
    let mut source = Source::new(data);
    let format = format(&mut source);
    let muted = source.byte().is_multiple_of(8);
    let piece = 1 + source.below(700);
    let times = source.pick(&[1, 1, 1, 2, 8, 24]);
    let pcm = source.rest().repeat(times);
    let output = output(100, muted);
    let heard = play(format, &output, &pcm, 4096);
    assert_eq!(heard.is_some(), format.supported());
    assert_eq!(heard, play(format, &output, &pcm, piece));
    if let Some(heard) = heard {
        let frames = (pcm.len() / format.frame_bytes()) as u64;
        let expected = (frames * u64::from(FORMAT.rate)).div_ceil(u64::from(format.rate));
        assert_eq!(heard.frames, expected);
        assert!(!(muted && heard.loud), "sound while muted");
    }
}

pub fn orders(data: &[u8]) {
    let mut source = Source::new(data);
    let broken_after = match source.byte() {
        limit @ 0..=31 => usize::from(limit),
        _ => usize::MAX,
    };
    let mut ear = Ear::new(broken_after);
    let output = output(source.byte(), false);
    let cancel = AtomicBool::new(false);
    let mut chain = Attenuated::new(Dl2::new(&mut ear, Arc::clone(&output)), Arc::clone(&output));
    let mut open = false;
    let mut streams = 0;
    while !source.is_empty() {
        match source.byte() % 8 {
            0 if streams < 6 => {
                let format = format(&mut source);
                chain.begin(format);
                open = format.supported();
                streams += 1;
            }
            1 => {
                let ended = chain.drain(&cancel);
                assert!(open || !ended, "an end without a stream");
                assert!(!chain.drain(&cancel), "a second end of one stream");
                open = false;
            }
            2 => {
                chain.discard();
                open = false;
            }
            3 => output.set_muted(source.bool(), "a probe"),
            4 => output.set_percent(source.byte(), "a probe"),
            5 => cancel.store(source.byte().is_multiple_of(4), Ordering::SeqCst),
            _ => {
                let written = chain.write(source.block(), &cancel);
                assert!(open || !written, "sound without a stream");
                assert!(!(written && cancel.load(Ordering::SeqCst)));
            }
        }
    }
}
