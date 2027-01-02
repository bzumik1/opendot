use crate::output::{Level, Output};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const UNITY: i64 = 1 << 16;
const RAMPS_PER_SECOND: u32 = 50;
const PIECES_PER_SECOND: u32 = 200;
const RATES: std::ops::RangeInclusive<u32> = 8_000..=192_000;
pub const SAMPLE_BYTES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
}

impl Format {
    pub fn supported(self) -> bool {
        RATES.contains(&self.rate) && matches!(self.channels, 1 | 2)
    }

    pub fn frame_bytes(self) -> usize {
        usize::from(self.channels) * SAMPLE_BYTES
    }
}

pub trait Sink {
    fn begin(&mut self, format: Format);
    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool;
    fn drain(&mut self, cancel: &AtomicBool) -> bool;
    #[cfg(feature = "announce")]
    fn discard(&mut self) {}
    #[cfg(feature = "announce")]
    fn healthy(&self) -> bool {
        true
    }
    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        true
    }
    #[cfg(feature = "announce")]
    fn keep(&mut self, _: &AtomicBool) -> bool {
        true
    }
    fn owns_volume(&self) -> bool {
        false
    }
}

#[cfg(feature = "announce")]
impl<S: Sink + ?Sized> Sink for Box<S> {
    fn begin(&mut self, format: Format) {
        (**self).begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        (**self).write(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        (**self).drain(cancel)
    }

    fn discard(&mut self) {
        (**self).discard();
    }

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        (**self).started()
    }

    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        (**self).keep(cancel)
    }

    fn healthy(&self) -> bool {
        (**self).healthy()
    }

    fn owns_volume(&self) -> bool {
        (**self).owns_volume()
    }
}

fn target(level: Level) -> i64 {
    if level.muted {
        return 0;
    }
    i64::from(level.percent.min(100)) * UNITY / 100
}

fn scale(sample: i16, gain: i64) -> i16 {
    (i64::from(sample) * gain / UNITY).clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

struct Ramp {
    from: i64,
    to: i64,
    done: i64,
    frames: i64,
}

impl Ramp {
    fn new(gain: i64, rate: u32) -> Self {
        let frames = i64::from(rate / RAMPS_PER_SECOND).max(1);
        Ramp {
            from: gain,
            to: gain,
            done: frames,
            frames,
        }
    }

    fn gain(&self) -> i64 {
        self.from + (self.to - self.from) * self.done / self.frames
    }

    fn follow(&mut self, level: Level) {
        let to = target(level);
        if level.muted {
            (self.from, self.to, self.done) = (0, 0, self.frames);
        } else if to != self.to {
            (self.from, self.to, self.done) = (self.gain(), to, 0);
        }
    }

    fn next(&mut self) -> i64 {
        self.done = (self.done + 1).min(self.frames);
        self.gain()
    }
}

struct Stream {
    format: Format,
    ramp: Ramp,
    rest: Vec<u8>,
}

pub struct Attenuated<S> {
    sink: S,
    output: Arc<Output>,
    stream: Option<Stream>,
}

impl<S: Sink> Attenuated<S> {
    pub fn new(sink: S, output: Arc<Output>) -> Self {
        Attenuated {
            sink,
            output,
            stream: None,
        }
    }
}

impl<S: Sink> Sink for Attenuated<S> {
    fn begin(&mut self, format: Format) {
        self.stream = format.supported().then(|| Stream {
            format,
            ramp: Ramp::new(target(self.output.level()), format.rate),
            rest: Vec::new(),
        });
        if self.stream.is_some() {
            self.sink.begin(format);
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let Some(stream) = &mut self.stream else {
            return false;
        };
        let frame = stream.format.frame_bytes();
        let piece = (stream.format.rate / PIECES_PER_SECOND) as usize * frame;
        let mut pcm = pcm;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let (taken, left) = pcm.split_at(pcm.len().min(piece - stream.rest.len()));
            pcm = left;
            let mut bytes = std::mem::take(&mut stream.rest);
            bytes.extend_from_slice(taken);
            stream.rest = bytes.split_off(bytes.len() - bytes.len() % frame);
            if bytes.is_empty() {
                return true;
            }
            if !self.sink.owns_volume() {
                stream.ramp.follow(self.output.level());
                for frame in bytes.chunks_exact_mut(frame) {
                    let gain = stream.ramp.next();
                    for sample in frame.as_chunks_mut::<SAMPLE_BYTES>().0 {
                        *sample = scale(i16::from_le_bytes(*sample), gain).to_le_bytes();
                    }
                }
            }
            if !self.sink.write(&bytes, cancel) {
                return false;
            }
        }
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.stream.take().is_some() && !cancel.load(Ordering::SeqCst) && self.sink.drain(cancel)
    }

    #[cfg(feature = "announce")]
    fn discard(&mut self) {
        self.stream = None;
        self.sink.discard();
    }

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        self.sink.started()
    }

    #[cfg(feature = "announce")]
    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.keep(cancel)
    }

    #[cfg(feature = "announce")]
    fn healthy(&self) -> bool {
        self.sink.healthy()
    }
}

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
#[derive(Default)]
pub struct Meter {
    pub samples: usize,
    pub highest: i16,
    pub lowest: i16,
    pub drained: bool,
}

impl Sink for Meter {
    fn begin(&mut self, _: Format) {
        *self = Meter::default();
    }

    fn write(&mut self, pcm: &[u8], _: &AtomicBool) -> bool {
        for sample in pcm.as_chunks::<SAMPLE_BYTES>().0 {
            let sample = i16::from_le_bytes(*sample);
            self.samples += 1;
            self.highest = self.highest.max(sample);
            self.lowest = self.lowest.min(sample);
        }
        true
    }

    fn drain(&mut self, _: &AtomicBool) -> bool {
        self.drained = true;
        true
    }
}

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
pub fn measure(output: &Arc<Output>) -> Option<Meter> {
    const FORMAT: Format = Format {
        rate: 48_000,
        channels: 2,
    };
    const FRAMES: usize = 4_800;
    let cancel = AtomicBool::new(false);
    let mut pcm = Vec::new();
    for frame in 0..FRAMES {
        let sample = if frame / 24 % 2 == 0 {
            i16::MAX
        } else {
            i16::MIN
        };
        pcm.extend_from_slice(&sample.to_le_bytes());
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    let mut player = Attenuated::new(Meter::default(), Arc::clone(output));
    player.begin(FORMAT);
    let played = player.write(&pcm, &cancel) && player.drain(&cancel);
    (played && player.sink.drained).then_some(player.sink)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONO: Format = Format {
        rate: 48_000,
        channels: 1,
    };
    const STEREO: Format = Format {
        rate: 48_000,
        channels: 2,
    };
    const RAMP: usize = 960;
    const PIECE: usize = 240;
    static GO: AtomicBool = AtomicBool::new(false);

    type Hook = Box<dyn FnMut(usize, &AtomicBool) -> bool>;

    struct Recorder {
        samples: Vec<i16>,
        begun: Vec<Format>,
        pieces: usize,
        drains: usize,
        hook: Hook,
    }

    impl Sink for Recorder {
        fn begin(&mut self, format: Format) {
            self.begun.push(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            assert_eq!(pcm.len() % 2, 0);
            self.samples
                .extend(pcm.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            self.pieces += 1;
            (self.hook)(self.pieces, cancel)
        }

        fn drain(&mut self, _: &AtomicBool) -> bool {
            self.drains += 1;
            true
        }
    }

    fn at(percent: u8, muted: bool) -> Arc<Output> {
        let output = Arc::new(Output::default());
        output.set_percent(percent, "test");
        output.set_muted(muted, "test");
        output
    }

    fn player(output: &Arc<Output>, hook: Hook) -> Attenuated<Recorder> {
        let recorder = Recorder {
            samples: Vec::new(),
            begun: Vec::new(),
            pieces: 0,
            drains: 0,
            hook,
        };
        Attenuated::new(recorder, Arc::clone(output))
    }

    fn plain(output: &Arc<Output>) -> Attenuated<Recorder> {
        player(output, Box::new(|_, _| true))
    }

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn played(percent: u8, muted: bool, samples: &[i16]) -> Vec<i16> {
        let mut player = plain(&at(percent, muted));
        player.begin(MONO);
        assert!(player.write(&bytes(samples), &GO));
        player.sink.samples
    }

    #[test]
    fn full_volume_changes_no_sample() {
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        assert_eq!(played(100, false, &every), every);
    }

    #[test]
    fn every_sample_is_attenuated_and_never_amplified() {
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        for percent in 0..=100u8 {
            for (input, output) in every.iter().zip(played(percent, false, &every)) {
                let (input, output) = (f64::from(*input), f64::from(output));
                let ideal = input * f64::from(percent) / 100.0;
                assert!(output.abs() <= ideal.abs(), "{percent} {input} {output}");
                assert!((output - ideal).abs() < 1.51, "{percent} {input} {output}");
            }
        }
    }

    #[test]
    fn known_amplitudes() {
        let input = [i16::MIN, -10_000, -1, 0, 1, 10_000, i16::MAX];
        assert_eq!(
            played(50, false, &input),
            [-16_384, -5_000, 0, 0, 0, 5_000, 16_383]
        );
        assert_eq!(played(0, false, &input), [0; 7]);
        assert_eq!(played(100, true, &input), [0; 7]);
        assert_eq!(scale(i16::MIN, UNITY / 4), -8_192);
    }

    #[test]
    fn a_gain_above_unity_saturates_and_no_level_gives_one() {
        assert_eq!(scale(i16::MAX, 2 * UNITY), i16::MAX);
        assert_eq!(scale(i16::MIN, 2 * UNITY), i16::MIN);
        assert_eq!(scale(20_000, 2 * UNITY), i16::MAX);
        assert_eq!(scale(-20_000, 2 * UNITY), i16::MIN);
        for percent in 0..=u8::MAX {
            let gain = target(Level {
                percent,
                muted: false,
            });
            assert!((0..=UNITY).contains(&gain), "{percent}");
        }
    }

    #[test]
    fn a_volume_change_is_a_short_ramp_without_a_jump() {
        for (from, to) in [(100, 20), (20, 100), (0, 100), (100, 0)] {
            let output = at(from, false);
            let change = Arc::clone(&output);
            let mut player = player(
                &output,
                Box::new(move |piece, _| {
                    if piece == 2 {
                        change.set_percent(to, "test");
                    }
                    true
                }),
            );
            player.begin(MONO);
            assert!(player.write(&bytes(&[i16::MAX; 4_800]), &GO));
            let samples = player.sink.samples;
            let ideal = |percent: u8| i32::from(i16::MAX) * i32::from(percent) / 100;
            let (first, last) = (ideal(from), ideal(to));
            let near = |sample: i16, ideal: i32| (i32::from(sample) - ideal).abs() <= 1;
            let start = 2 * PIECE;
            assert!(samples[..start].iter().all(|s| near(*s, first)));
            assert!(samples[start + RAMP - 1..].iter().all(|s| near(*s, last)));
            assert!(near(samples[start + RAMP / 2 - 1], (first + last) / 2));
            let most = (last - first).abs() / RAMP as i32 + 2;
            for pair in samples.windows(2) {
                let step = i32::from(pair[1]) - i32::from(pair[0]);
                assert!(step.abs() <= most, "{from} {to} {step}");
                assert!(step == 0 || (step > 0) == (to > from), "{from} {to} {step}");
            }
        }
    }

    #[test]
    fn a_change_during_a_ramp_goes_on_from_the_gain_reached() {
        let output = at(100, false);
        let change = Arc::clone(&output);
        let mut player = player(
            &output,
            Box::new(move |piece, _| {
                match piece {
                    1 => change.set_percent(0, "test"),
                    3 => change.set_percent(100, "test"),
                    _ => return true,
                };
                true
            }),
        );
        player.begin(MONO);
        assert!(player.write(&bytes(&[i16::MAX; 2_400]), &GO));
        let samples = player.sink.samples;
        for pair in samples.windows(2) {
            assert!((i32::from(pair[1]) - i32::from(pair[0])).abs() <= 36);
        }
        assert!((16_000..=16_800).contains(samples.iter().min().unwrap()));
        assert_eq!(samples.last(), Some(&i16::MAX));
    }

    #[test]
    fn mute_is_silent_from_the_next_sample_and_unmute_rises_from_zero() {
        let output = at(100, false);
        let change = Arc::clone(&output);
        let mut player = player(
            &output,
            Box::new(move |piece, _| {
                match piece {
                    2 => change.set_muted(true, "test"),
                    5 => change.set_muted(false, "test"),
                    _ => return true,
                };
                true
            }),
        );
        player.begin(STEREO);
        assert!(player.write(&bytes(&[i16::MIN; 2 * 2_400]), &GO));
        let samples = player.sink.samples;
        let (mute, unmute) = (2 * 2 * PIECE, 2 * 5 * PIECE);
        assert!(samples[..mute].iter().all(|s| *s == i16::MIN));
        assert!(samples[mute..unmute].iter().all(|s| *s == 0));
        assert!(samples[unmute] > -40);
        assert!(samples[unmute..].windows(2).all(|p| p[1] <= p[0]));
        assert!(samples[unmute..].chunks(2).all(|f| f[0] == f[1]));
        assert_eq!(samples.last(), Some(&i16::MIN));
    }

    #[test]
    fn mute_also_cuts_a_ramp() {
        let output = at(100, false);
        let change = Arc::clone(&output);
        let mut player = player(
            &output,
            Box::new(move |piece, _| {
                match piece {
                    1 => change.set_percent(10, "test"),
                    2 => change.set_muted(true, "test"),
                    _ => return true,
                };
                true
            }),
        );
        player.begin(MONO);
        assert!(player.write(&bytes(&[i16::MAX; 1_200]), &GO));
        assert!(player.sink.samples[PIECE..2 * PIECE].iter().all(|s| *s > 0));
        assert!(player.sink.samples[2 * PIECE..].iter().all(|s| *s == 0));
    }

    #[test]
    fn frames_split_anywhere_give_the_same_sound() {
        let input: Vec<i16> = (0..3_000)
            .map(|i| (i * 7919 % 65_536 - 32_768) as i16)
            .collect();
        let input = bytes(&input);
        let mut whole = plain(&at(37, false));
        whole.begin(STEREO);
        assert!(whole.write(&input, &GO));
        for size in [1, 2, 3, 5, 4_096] {
            let mut split = plain(&at(37, false));
            split.begin(STEREO);
            for part in input.chunks(size) {
                assert!(split.write(part, &GO));
            }
            assert!(split.drain(&GO));
            assert_eq!(split.sink.samples, whole.sink.samples, "{size}");
        }
    }

    #[test]
    fn an_incomplete_last_frame_is_not_played_nor_kept() {
        let mut player = plain(&at(100, false));
        player.begin(STEREO);
        assert!(player.write(&[1, 0, 2, 0, 3, 0, 4], &GO));
        assert!(player.drain(&GO));
        player.begin(STEREO);
        assert!(player.write(&bytes(&[5, 6]), &GO));
        assert_eq!(player.sink.samples, [1, 2, 5, 6]);
    }

    #[test]
    fn unsupported_formats_play_nothing() {
        for (rate, channels) in [(0, 1), (7_999, 1), (192_001, 1), (48_000, 0), (48_000, 3)] {
            let mut player = plain(&at(100, false));
            player.begin(MONO);
            player.begin(Format { rate, channels });
            assert!(!player.write(&[0; 8], &GO) && !player.drain(&GO));
            assert_eq!(player.sink.begun, [MONO]);
            assert!(player.sink.samples.is_empty() && player.sink.drains == 0);
        }
        let mut player = plain(&at(100, false));
        assert!(!player.write(&[0; 8], &GO));
    }

    #[test]
    fn cancel_and_a_failing_sink_stop_at_the_piece() {
        let mut cancelled = player(
            &at(100, false),
            Box::new(|piece, cancel| {
                cancel.store(piece == 2, Ordering::SeqCst);
                true
            }),
        );
        let cancel = AtomicBool::new(false);
        cancelled.begin(MONO);
        assert!(!cancelled.write(&bytes(&[1; 4_800]), &cancel));
        assert_eq!(cancelled.sink.samples.len(), 2 * PIECE);
        assert!(!cancelled.drain(&cancel));
        assert_eq!(cancelled.sink.drains, 0);

        let mut failing = player(&at(100, false), Box::new(|_, _| false));
        failing.begin(MONO);
        assert!(!failing.write(&bytes(&[1; 4_800]), &GO));
        assert_eq!(failing.sink.pieces, 1);
    }

    #[test]
    fn the_measurement_follows_the_shared_level() {
        for (percent, muted, highest, lowest) in [
            (100, false, i16::MAX, i16::MIN),
            (50, false, 16_383, -16_384),
            (0, false, 0, 0),
            (100, true, 0, 0),
        ] {
            let meter = measure(&at(percent, muted)).unwrap();
            assert_eq!((meter.highest, meter.lowest), (highest, lowest));
            assert_eq!(meter.samples, 9_600);
        }
    }
}
