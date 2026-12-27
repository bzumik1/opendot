use crate::{
    output::Output,
    pcm::{Format, Sink},
};
use std::{
    borrow::Cow,
    f64::consts::PI,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

pub const FORMAT: Format = Format {
    rate: 96_000,
    channels: 2,
};
const LOBES: f64 = 24.0;
const PASS: f64 = 0.9;
const BETA: f64 = 8.0;
const STEPS: usize = 256;
const SLICE_FRAMES: usize = 240;
const BLOCK_BYTES: usize = 3_840;
const COMPACT: u64 = 4_096;
const TABLED_PHASES: u64 = 640;

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn bessel(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let (mut term, mut sum) = (1.0, 1.0);
    for k in 1..64 {
        term *= quarter / f64::from(k * k);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

static BELOW: LazyLock<(Vec<f64>, u64)> = LazyLock::new(|| windowed(PASS));

fn kernel(rate: u32) -> (Cow<'static, [f64]>, u64) {
    if rate == FORMAT.rate {
        let mut table = vec![0.0; STEPS + 2];
        table[0] = 1.0;
        return (table.into(), 1);
    }
    if rate < FORMAT.rate {
        let (table, radius) = &*BELOW;
        return (Cow::Borrowed(table), *radius);
    }
    let (table, radius) = windowed(PASS * (f64::from(FORMAT.rate) / f64::from(rate)));
    (table.into(), radius)
}

fn windowed(cut: f64) -> (Vec<f64>, u64) {
    let radius = (LOBES / cut).ceil() as usize;
    let table = (0..=radius * STEPS + 1)
        .map(|index| {
            let reach = index as f64 / STEPS as f64;
            let edge = reach / radius as f64;
            if edge >= 1.0 {
                return 0.0;
            }
            let sinc = if reach == 0.0 {
                1.0
            } else {
                (PI * cut * reach).sin() / (PI * cut * reach)
            };
            cut * sinc * bessel(BETA * (1.0 - edge * edge).sqrt()) / bessel(BETA)
        })
        .collect();
    (table, radius as u64)
}

struct Resampler {
    up: u64,
    down: u64,
    radius: u64,
    table: Cow<'static, [f64]>,
    weights: Vec<f64>,
    sums: Vec<f64>,
    window: Vec<f64>,
    base: u64,
    total: u64,
    next: u64,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        let common = gcd(FORMAT.rate.into(), rate.into());
        let (table, radius) = kernel(rate);
        let mut filter = Self {
            up: u64::from(FORMAT.rate) / common,
            down: u64::from(rate) / common,
            radius,
            table,
            weights: Vec::new(),
            sums: Vec::new(),
            window: Vec::new(),
            base: 0,
            total: 0,
            next: 0,
        };
        if rate <= FORMAT.rate && filter.up <= TABLED_PHASES {
            filter.tabulate();
        }
        filter
    }

    fn taps(&self) -> usize {
        2 * self.radius as usize
    }

    #[inline(always)]
    fn weight(&self, offset: i64, fraction: f64) -> f64 {
        let reach = (offset as f64 - fraction).abs() * STEPS as f64;
        let step = reach as usize;
        let blend = reach - step as f64;
        self.table[step] * (1.0 - blend) + self.table[step + 1] * blend
    }

    fn tabulate(&mut self) {
        let radius = self.radius as i64;
        self.weights = Vec::with_capacity(self.taps() * self.up as usize);
        self.sums = Vec::with_capacity(self.up as usize);
        for output in 0..self.up {
            let fraction = (output * self.down % self.up) as f64 / self.up as f64;
            let mut sum = 0.0;
            for offset in 1 - radius..=radius {
                let weight = self.weight(offset, fraction);
                sum += weight;
                self.weights.push(weight);
            }
            self.sums.push(sum);
        }
    }

    fn untabulate(&mut self) {
        self.weights = Vec::new();
        self.sums = Vec::new();
    }

    fn stored(&self, row: usize, sum: f64, whole: u64) -> f64 {
        let taps = self.taps();
        let first = whole as i64 + 1 - self.radius as i64;
        let skip = (-first).max(0) as usize;
        let heard = &self.window[(first + skip as i64 - self.base as i64) as usize..];
        let mut signal = 0.0;
        for (weight, sample) in self.weights[row * taps..][..taps][skip..].iter().zip(heard) {
            signal += weight * sample;
        }
        signal / sum
    }

    fn computed(&self, part: u64, whole: u64) -> f64 {
        let fraction = part as f64 / self.up as f64;
        let (whole, radius) = (whole as i64, self.radius as i64);
        let (mut weights, mut signal) = (0.0, 0.0);
        for index in whole + 1 - radius..=whole + radius {
            let weight = self.weight(index - whole, fraction);
            weights += weight;
            if index >= 0 && (index as u64) < self.total {
                signal += weight * self.window[(index as u64 - self.base) as usize];
            }
        }
        signal / weights
    }

    fn value(&self, output: u64) -> f64 {
        let position = output * self.down;
        let (whole, part) = (position / self.up, position % self.up);
        let row = (output % self.up) as usize;
        match self.sums.get(row) {
            Some(&sum) => self.stored(row, sum, whole),
            None => self.computed(part, whole),
        }
    }

    fn push(&mut self, sample: f64) {
        self.window.push(sample);
        self.total += 1;
    }

    fn silence(&mut self) {
        self.window.fill(0.0);
    }

    fn clear(&mut self) {
        self.window = Vec::new();
    }

    fn compact(&mut self) {
        let keep = (self.next * self.down / self.up + 1).saturating_sub(self.radius);
        if keep > self.base + COMPACT {
            self.window.drain(..(keep - self.base) as usize);
            self.base = keep;
        }
    }

    fn pull(&mut self, flush: bool) -> Option<i16> {
        let position = self.next * self.down;
        let ready = if flush {
            position < self.total * self.up
        } else {
            self.total > position / self.up + self.radius
        };
        if !ready {
            return None;
        }
        let value = self.value(self.next);
        self.next += 1;
        Some(value.round().clamp(-32768.0, 32767.0) as i16)
    }
}

struct Stream {
    frame: usize,
    filter: Resampler,
    rest: Vec<u8>,
    block: Vec<u8>,
    dead: bool,
    started: bool,
}

impl Stream {
    fn new(format: Format) -> Self {
        Self {
            frame: format.frame_bytes(),
            filter: Resampler::new(format.rate),
            rest: Vec::new(),
            block: Vec::new(),
            dead: false,
            started: false,
        }
    }

    fn stop(&mut self) {
        self.dead = true;
        self.filter.clear();
        self.rest.clear();
        self.block.clear();
    }
}

fn mono(frame: &[u8]) -> f64 {
    let sample = |at: usize| f64::from(i16::from_le_bytes([frame[at], frame[at + 1]]));
    if frame.len() == 2 {
        sample(0)
    } else {
        (sample(0) + sample(2)) / 2.0
    }
}

fn release<S: Sink>(sink: &mut S, stream: &mut Stream, cancel: &AtomicBool) -> bool {
    if stream.block.is_empty() {
        return true;
    }
    let written = !cancel.load(Ordering::SeqCst) && sink.write(&stream.block, cancel);
    stream.block.clear();
    written
}

fn emit<S: Sink>(sink: &mut S, stream: &mut Stream, flush: bool, cancel: &AtomicBool) -> bool {
    while let Some(sample) = stream.filter.pull(flush) {
        let bytes = sample.to_le_bytes();
        stream.block.extend_from_slice(&bytes);
        stream.block.extend_from_slice(&bytes);
        if stream.block.len() >= BLOCK_BYTES && !release(sink, stream, cancel) {
            return false;
        }
    }
    stream.filter.compact();
    release(sink, stream, cancel)
}

pub struct Dl2<S> {
    sink: S,
    output: Arc<Output>,
    stream: Option<Stream>,
    old: Option<Stream>,
}

impl<S: Sink> Dl2<S> {
    pub fn new(sink: S, output: Arc<Output>) -> Self {
        Self {
            sink,
            output,
            stream: None,
            old: None,
        }
    }

    fn settle(&mut self, cancel: &AtomicBool) -> bool {
        let Some(mut old) = self.old.take() else {
            return true;
        };
        if self.output.level().muted {
            old.filter.silence();
        }
        !cancel.load(Ordering::SeqCst) && emit(&mut self.sink, &mut old, true, cancel)
    }
}

fn start<S: Sink>(sink: &mut S, stream: &mut Stream) {
    if !stream.started {
        stream.started = true;
        sink.begin(FORMAT);
    }
}

impl<S: Sink> Sink for Dl2<S> {
    fn begin(&mut self, format: Format) {
        if let Some(mut old) = self.stream.take()
            && old.started
            && !old.dead
        {
            old.filter.untabulate();
            self.old = Some(old);
        }
        self.stream = format.supported().then(|| Stream::new(format));
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let settled = self.settle(cancel);
        let Some(stream) = &mut self.stream else {
            return false;
        };
        if stream.dead {
            return false;
        }
        if !settled {
            stream.stop();
            return false;
        }
        start(&mut self.sink, stream);
        let muted = self.output.level().muted;
        if muted {
            stream.filter.silence();
        }
        for slice in pcm.chunks(SLICE_FRAMES * stream.frame) {
            if cancel.load(Ordering::SeqCst) {
                stream.stop();
                return false;
            }
            for &byte in slice {
                stream.rest.push(byte);
                if stream.rest.len() == stream.frame {
                    let sample = if muted { 0.0 } else { mono(&stream.rest) };
                    stream.rest.clear();
                    stream.filter.push(sample);
                }
            }
            if !emit(&mut self.sink, stream, false, cancel) {
                stream.stop();
                return false;
            }
        }
        true
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        let settled = self.settle(cancel);
        let Some(mut stream) = self.stream.take() else {
            return false;
        };
        if stream.dead || !settled || cancel.load(Ordering::SeqCst) {
            return false;
        }
        start(&mut self.sink, &mut stream);
        if self.output.level().muted {
            stream.filter.silence();
        }
        emit(&mut self.sink, &mut stream, true, cancel) && self.sink.drain(cancel)
    }

    fn discard(&mut self) {
        self.stream = None;
        self.old = None;
        self.sink.discard();
    }

    fn healthy(&self) -> bool {
        self.sink.healthy()
    }

    fn owns_volume(&self) -> bool {
        self.sink.owns_volume()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::Attenuated;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder {
        segments: Vec<Vec<i16>>,
        formats: Vec<Format>,
        writes: usize,
        fail_after: Option<usize>,
        largest: usize,
        drains: usize,
        discards: usize,
        drains_ok: bool,
    }

    impl Sink for Recorder {
        fn begin(&mut self, format: Format) {
            self.formats.push(format);
            self.segments.push(Vec::new());
        }

        fn write(&mut self, pcm: &[u8], _: &AtomicBool) -> bool {
            self.writes += 1;
            if self.fail_after.is_some_and(|limit| self.writes > limit) {
                return false;
            }
            self.largest = self.largest.max(pcm.len());
            let samples = pcm
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair));
            self.segments.last_mut().unwrap().extend(samples);
            true
        }

        fn drain(&mut self, _: &AtomicBool) -> bool {
            self.drains += 1;
            self.drains_ok
        }

        fn discard(&mut self) {
            self.discards += 1;
        }
    }

    impl Sink for Arc<Mutex<Recorder>> {
        fn begin(&mut self, format: Format) {
            self.lock().unwrap().begin(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            self.lock().unwrap().write(pcm, cancel)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            self.lock().unwrap().drain(cancel)
        }

        fn discard(&mut self) {
            self.lock().unwrap().discard();
        }
    }

    fn format(rate: u32, channels: u16) -> Format {
        Format { rate, channels }
    }

    fn adapter() -> (Dl2<Recorder>, Arc<Output>) {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let recorder = Recorder {
            drains_ok: true,
            ..Recorder::default()
        };
        (Dl2::new(recorder, Arc::clone(&output)), output)
    }

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn play(rate: u32, channels: u16, samples: &[i16], pieces: &[usize]) -> Vec<i16> {
        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(rate, channels));
        let pcm = bytes(samples);
        let mut rest = &pcm[..];
        for size in pieces.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (piece, after) = rest.split_at((*size).min(rest.len()));
            assert!(dl2.write(piece, &cancel));
            rest = after;
        }
        assert!(dl2.drain(&cancel));
        assert_eq!(dl2.sink.formats, [FORMAT]);
        dl2.sink.segments.remove(0)
    }

    fn whole(rate: u32, channels: u16, samples: &[i16]) -> Vec<i16> {
        play(rate, channels, samples, &[usize::MAX])
    }

    fn left(out: &[i16]) -> Vec<i16> {
        for frame in out.as_chunks::<2>().0 {
            assert_eq!(frame[0], frame[1]);
        }
        out.iter().step_by(2).copied().collect()
    }

    fn tone(rate: u32, hertz: f64, amplitude: f64, frames: usize) -> Vec<i16> {
        (0..frames)
            .map(|n| {
                (amplitude * (2.0 * PI * hertz * n as f64 / f64::from(rate)).sin()).round() as i16
            })
            .collect()
    }

    fn amplitude(samples: &[i16], hertz: f64) -> f64 {
        let (mut sin, mut cos) = (0.0, 0.0);
        for (n, sample) in samples.iter().enumerate() {
            let phase = 2.0 * PI * hertz * n as f64 / 96_000.0;
            sin += f64::from(*sample) * phase.sin();
            cos += f64::from(*sample) * phase.cos();
        }
        2.0 * sin.hypot(cos) / samples.len() as f64
    }

    fn noise(count: usize) -> Vec<i16> {
        let mut state = 12_345u32;
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 16) as i16) / 2 * 2
            })
            .collect()
    }

    fn frames_out(frames: usize, rate: u32) -> usize {
        (frames * 96_000).div_ceil(rate as usize)
    }

    const RATES: [u32; 12] = [
        8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200,
        96_000,
    ];

    #[test]
    fn dc_keeps_its_level_at_every_rate_and_the_duration_is_exact() {
        for rate in RATES {
            let frames = rate as usize / 2;
            let out = left(&whole(rate, 1, &vec![12_000; frames]));
            assert_eq!(out.len(), frames_out(frames, rate), "{rate}");
            for sample in &out[1_500..out.len() - 1_500] {
                assert!((sample - 12_000).abs() <= 1, "{rate}: {sample}");
            }
            let (high, low) = (out.iter().max().unwrap(), out.iter().min().unwrap());
            assert!(*high <= 13_800 && *low >= -1_800, "{rate}: {high} {low}");
        }
    }

    #[test]
    fn full_scale_never_wraps_or_exceeds_the_input() {
        for rate in [8_000, 44_100, 96_000, 192_000] {
            let mut square = Vec::new();
            for run in 0..8 {
                let value = if run % 2 == 0 { i16::MAX } else { i16::MIN };
                square.extend(std::iter::repeat_n(value, rate as usize / 20));
            }
            let out = left(&whole(rate, 1, &square));
            assert_eq!(out.len(), frames_out(square.len(), rate));
            let run = out.len() / 8;
            for (index, chunk) in out.chunks(run).take(8).enumerate() {
                let middle = &chunk[run / 4..run * 3 / 4];
                if index % 2 == 0 {
                    assert!(middle.iter().all(|s| *s > 30_000), "{rate}");
                } else {
                    assert!(middle.iter().all(|s| *s < -30_000), "{rate}");
                }
            }
        }
    }

    #[test]
    fn an_impulse_lands_on_its_own_time_without_gain() {
        for (rate, at, expected) in [
            (48_000, 100, 200),
            (16_000, 100, 600),
            (44_100, 441, 960),
            (8_000, 50, 600),
            (96_000, 77, 77),
        ] {
            let mut input = vec![0i16; at * 2 + 100];
            input[at] = 20_000;
            let out = left(&whole(rate, 1, &input));
            let (peak, value) = out
                .iter()
                .enumerate()
                .max_by_key(|(_, s)| s.unsigned_abs())
                .unwrap();
            assert_eq!(peak, expected, "{rate}");
            assert!((17_000..=20_000).contains(value), "{rate}: {value}");
            assert!(out.iter().all(|s| s.abs() <= 20_000), "{rate}");
        }
    }

    #[test]
    fn stereo_is_averaged_into_dual_mono() {
        let signal = noise(1_200);
        let both: Vec<i16> = signal.iter().flat_map(|s| [*s, *s]).collect();
        let opposite: Vec<i16> = signal.iter().flat_map(|s| [*s, -*s]).collect();
        let one_side: Vec<i16> = signal.iter().flat_map(|s| [*s, 0]).collect();
        let halves: Vec<i16> = signal.iter().map(|s| s / 2).collect();
        let reference = left(&whole(16_000, 1, &signal));
        assert_eq!(left(&whole(16_000, 2, &both)), reference);
        assert!(left(&whole(16_000, 2, &opposite)).iter().all(|s| *s == 0));
        assert_eq!(
            left(&whole(16_000, 2, &one_side)),
            left(&whole(16_000, 1, &halves))
        );
        let extreme = [i16::MIN, i16::MIN].repeat(100);
        assert!(whole(48_000, 2, &extreme).iter().all(|s| *s < 1_000));
    }

    #[test]
    fn the_duration_is_exact_for_any_rate_and_length() {
        for rate in [
            8_000, 8_001, 11_025, 12_345, 22_050, 44_100, 96_000, 191_999, 192_000,
        ] {
            for frames in [0, 1, 2, 3, 100, 1_001] {
                let out = whole(rate, 1, &vec![1_000; frames]);
                assert_eq!(out.len(), 2 * frames_out(frames, rate), "{rate} {frames}");
            }
        }
    }

    #[test]
    fn the_output_does_not_depend_on_how_the_input_was_cut() {
        let signal = noise(6_000);
        let patterns: [&[usize]; 6] = [
            &[1],
            &[3, 7, 2, 5],
            &[0, 1, 0, 2],
            &[479, 481],
            &[4_001],
            &[2, 4_000],
        ];
        for (rate, channels) in [
            (8_000, 1),
            (22_050, 2),
            (44_100, 1),
            (96_000, 2),
            (192_000, 1),
        ] {
            let single = whole(rate, channels, &signal);
            for pieces in patterns {
                assert_eq!(
                    play(rate, channels, &signal, pieces),
                    single,
                    "{rate} {pieces:?}"
                );
            }
        }
    }

    #[test]
    fn zero_length_writes_and_odd_boundaries_are_harmless() {
        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        assert!(!dl2.write(&[1, 2], &cancel));
        dl2.begin(format(16_000, 2));
        let pcm = bytes(&noise(400));
        let mut offset = 0;
        for size in [0, 1, 0, 3, 0, 2, 5] {
            assert!(dl2.write(&pcm[offset..offset + size], &cancel));
            offset += size;
        }
        assert!(dl2.write(&pcm[offset..], &cancel) && dl2.drain(&cancel));
        let split = dl2.sink.segments.remove(0);
        assert_eq!(split, whole(16_000, 2, &noise(400)));
    }

    #[test]
    fn a_big_write_is_released_in_bounded_blocks_with_bounded_memory() {
        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(8_000, 1));
        assert!(dl2.write(&bytes(&noise(160_000)), &cancel));
        assert!(dl2.sink.largest <= BLOCK_BYTES);
        let stream = dl2.stream.as_ref().unwrap();
        assert!(stream.filter.window.len() < 2 * COMPACT as usize + SLICE_FRAMES);
        assert_eq!(dl2.sink.segments[0].len() / 2 + 27 * 12, 160_000 * 12);
        assert!(dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[0].len(), 2 * 160_000 * 12);
    }

    #[test]
    fn tones_pass_and_neither_images_nor_aliases_appear() {
        let out = left(&whole(16_000, 1, &tone(16_000, 3_000.0, 20_000.0, 4_000)));
        let middle = &out[4_800..14_400];
        assert!((amplitude(middle, 3_000.0) - 20_000.0).abs() < 200.0);
        for image in [13_000.0, 19_000.0, 29_000.0] {
            assert!(amplitude(middle, image) < 20.0, "{image}");
        }

        let wide = tone(192_000, 10_000.0, 20_000.0, 38_400);
        let out = left(&whole(192_000, 1, &wide));
        assert!((amplitude(&out[4_800..14_400], 10_000.0) - 20_000.0).abs() < 200.0);

        let high = tone(192_000, 60_000.0, 20_000.0, 38_400);
        let out = left(&whole(192_000, 1, &high));
        let middle = &out[4_800..14_400];
        assert!(amplitude(middle, 36_000.0) < 20.0);
        assert!(middle.iter().all(|s| s.abs() < 40));
    }

    #[test]
    fn volume_and_mute_are_kept() {
        let output = Arc::new(Output::default());
        output.set_percent(50, "test");
        let recorder = Arc::new(Mutex::new(Recorder {
            drains_ok: true,
            ..Recorder::default()
        }));
        let mut chain = Attenuated::new(
            Dl2::new(Arc::clone(&recorder), Arc::clone(&output)),
            Arc::clone(&output),
        );
        let cancel = AtomicBool::new(false);
        chain.begin(format(48_000, 1));
        assert!(chain.write(&bytes(&vec![20_000; 9_600]), &cancel));
        let before = recorder.lock().unwrap().segments[0].len();
        output.set_muted(true, "test");
        assert!(chain.write(&bytes(&vec![20_000; 9_600]), &cancel));
        assert!(chain.drain(&cancel));
        let record = recorder.lock().unwrap();
        let out = left(&record.segments[0]);
        assert_eq!(out.len(), 38_400);
        assert!(
            out[1_500..before / 2 - 100]
                .iter()
                .all(|s| (s - 10_000).abs() <= 1)
        );
        assert!(out.iter().all(|s| (-1_500..=11_500).contains(s)));
        assert!(record.segments[0][before..].iter().all(|s| *s == 0));
        drop(record);

        chain.begin(format(22_050, 2));
        assert!(chain.write(&bytes(&noise(4_000)), &cancel) && chain.drain(&cancel));
        let record = recorder.lock().unwrap();
        assert!(!record.segments[1].is_empty());
        assert!(record.segments[1].iter().all(|s| *s == 0));
    }

    #[test]
    fn a_new_stream_never_hears_the_old_one() {
        let cancel = AtomicBool::new(false);
        let loud = bytes(&vec![12_000; 480]);
        let quiet = bytes(&vec![0; 480]);

        let (mut dl2, _) = adapter();
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        dl2.discard();
        assert_eq!(dl2.sink.discards, 1);
        assert!(!dl2.write(&loud, &cancel) && !dl2.drain(&cancel));
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&quiet, &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[1].len(), 960 * 2);
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));

        let (mut dl2, _) = adapter();
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel) && dl2.drain(&cancel));
        assert!(!dl2.write(&loud, &cancel) && !dl2.drain(&cancel));
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&quiet, &cancel) && dl2.drain(&cancel));
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));

        let (mut dl2, _) = adapter();
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        dl2.begin(format(16_000, 1));
        assert!(dl2.write(&bytes(&vec![0; 160]), &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[0].len(), 2 * 960);
        assert_eq!(dl2.sink.segments[0], whole(48_000, 1, &[12_000; 480]));
        assert_eq!(dl2.sink.segments[1].len(), 2 * 960);
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));
    }

    #[test]
    fn cancel_ends_the_stream_without_more_audio() {
        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        let loud = bytes(&vec![12_000; 480]);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let (writes, delivered) = (dl2.sink.writes, dl2.sink.segments[0].len());
        cancel.store(true, Ordering::SeqCst);
        assert!(!dl2.write(&loud, &cancel));
        assert!(!dl2.write(&loud, &AtomicBool::new(false)));
        assert!(!dl2.drain(&cancel));
        assert_eq!(
            (dl2.sink.writes, dl2.sink.segments[0].len()),
            (writes, delivered)
        );
        assert_eq!(dl2.sink.drains, 0);

        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        cancel.store(true, Ordering::SeqCst);
        assert!(!dl2.write(&loud, &cancel));
        cancel.store(false, Ordering::SeqCst);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&bytes(&vec![0; 480]), &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[1].len(), 960 * 2);
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));
    }

    #[test]
    fn a_mute_after_the_last_write_silences_the_flushed_tail() {
        let cancel = AtomicBool::new(false);
        let loud = bytes(&vec![12_000; 4_000]);
        let expected = 2 * frames_out(4_000, 8_000);

        let (mut dl2, output) = adapter();
        dl2.begin(format(8_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let before = dl2.sink.segments[0].len();
        assert!(before > 0 && before < expected);
        output.set_muted(true, "test");
        assert!(dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[0].len(), expected);
        assert!(dl2.sink.segments[0][before..].iter().all(|s| *s == 0));

        let (mut dl2, output) = adapter();
        dl2.begin(format(8_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let before = dl2.sink.segments[0].len();
        output.set_muted(true, "test");
        dl2.begin(format(8_000, 1));
        assert!(dl2.write(&bytes(&[0; 800]), &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments[0].len(), expected);
        assert!(dl2.sink.segments[0][before..].iter().all(|s| *s == 0));
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));
    }

    #[test]
    fn the_old_tail_waits_for_the_next_write_and_obeys_its_cancel() {
        let loud = bytes(&vec![12_000; 480]);
        let quiet = bytes(&vec![0; 160]);

        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let (writes, delivered) = (dl2.sink.writes, dl2.sink.segments[0].len());
        dl2.begin(format(16_000, 1));
        dl2.begin(format(16_000, 1));
        assert_eq!(
            (
                dl2.sink.writes,
                dl2.sink.segments.len(),
                dl2.sink.segments[0].len()
            ),
            (writes, 1, delivered)
        );
        cancel.store(true, Ordering::SeqCst);
        assert!(!dl2.write(&quiet, &cancel));
        cancel.store(false, Ordering::SeqCst);
        assert!(!dl2.write(&quiet, &cancel) && !dl2.drain(&cancel));
        assert_eq!(
            (
                dl2.sink.writes,
                dl2.sink.segments.len(),
                dl2.sink.segments[0].len()
            ),
            (writes, 1, delivered)
        );
        assert_eq!(dl2.sink.drains, 0);
        dl2.begin(format(16_000, 1));
        assert!(dl2.write(&quiet, &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments.len(), 2);
        assert_eq!(dl2.sink.segments[0].len(), delivered);
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));

        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let (writes, delivered) = (dl2.sink.writes, dl2.sink.segments[0].len());
        dl2.begin(format(16_000, 1));
        cancel.store(true, Ordering::SeqCst);
        assert!(!dl2.drain(&cancel));
        assert_eq!(
            (
                dl2.sink.writes,
                dl2.sink.segments.len(),
                dl2.sink.segments[0].len()
            ),
            (writes, 1, delivered)
        );
        assert_eq!(dl2.sink.drains, 0);

        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        dl2.begin(format(16_000, 1));
        dl2.discard();
        assert!(!dl2.write(&quiet, &cancel) && !dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments.len(), 1);
    }

    #[test]
    fn a_failed_old_tail_fails_the_next_stream() {
        let cancel = AtomicBool::new(false);
        let loud = bytes(&vec![12_000; 480]);
        let quiet = bytes(&vec![0; 160]);

        let (mut dl2, _) = adapter();
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let (writes, delivered) = (dl2.sink.writes, dl2.sink.segments[0].len());
        dl2.sink.fail_after = Some(writes);
        dl2.begin(format(16_000, 1));
        assert!(!dl2.write(&quiet, &cancel));
        assert_eq!(dl2.sink.writes, writes + 1);
        assert_eq!(
            (dl2.sink.segments.len(), dl2.sink.segments[0].len()),
            (1, delivered)
        );
        assert!(!dl2.write(&quiet, &cancel) && !dl2.drain(&cancel));
        assert_eq!((dl2.sink.writes, dl2.sink.drains), (writes + 1, 0));
        dl2.sink.fail_after = None;
        dl2.begin(format(16_000, 1));
        assert!(dl2.write(&quiet, &cancel) && dl2.drain(&cancel));
        assert_eq!(dl2.sink.segments.len(), 2);
        assert!(dl2.sink.segments[1].iter().all(|s| *s == 0));

        let (mut dl2, _) = adapter();
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel));
        let writes = dl2.sink.writes;
        dl2.sink.fail_after = Some(writes);
        dl2.begin(format(16_000, 1));
        assert!(!dl2.drain(&cancel));
        assert_eq!((dl2.sink.writes, dl2.sink.drains), (writes + 1, 0));
        assert_eq!(dl2.sink.segments.len(), 1);
    }

    #[test]
    fn write_and_drain_failures_reach_the_caller() {
        let cancel = AtomicBool::new(false);
        let loud = bytes(&vec![12_000; 480]);

        let (mut dl2, _) = adapter();
        dl2.sink.fail_after = Some(0);
        dl2.begin(format(48_000, 1));
        assert!(!dl2.write(&loud, &cancel));
        assert_eq!(dl2.sink.writes, 1);
        assert!(!dl2.write(&loud, &cancel) && !dl2.drain(&cancel));
        assert_eq!((dl2.sink.writes, dl2.sink.drains), (1, 0));
        dl2.sink.fail_after = None;
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel) && dl2.drain(&cancel));

        let (mut dl2, _) = adapter();
        dl2.sink.fail_after = Some(1);
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&bytes(&vec![12_000; 240]), &cancel));
        assert!(!dl2.drain(&cancel));
        assert_eq!(dl2.sink.drains, 0);

        let (mut dl2, _) = adapter();
        dl2.sink.drains_ok = false;
        dl2.begin(format(48_000, 1));
        assert!(dl2.write(&loud, &cancel) && !dl2.drain(&cancel));
        assert_eq!(dl2.sink.drains, 1);
    }

    fn formula(filter: &Resampler, heard: &[f64], next: u64) -> f64 {
        let position = next * filter.down;
        let fraction = (position % filter.up) as f64 / filter.up as f64;
        let (whole, radius) = ((position / filter.up) as i64, filter.radius as i64);
        let (mut weights, mut signal) = (0.0, 0.0);
        for index in whole + 1 - radius..=whole + radius {
            let reach = ((index - whole) as f64 - fraction).abs() * STEPS as f64;
            let step = reach as usize;
            if step + 1 >= filter.table.len() {
                continue;
            }
            let blend = reach - step as f64;
            let weight = filter.table[step] * (1.0 - blend) + filter.table[step + 1] * blend;
            weights += weight;
            if index >= 0 && (index as usize) < heard.len() {
                signal += weight * heard[index as usize];
            }
        }
        signal / weights
    }

    fn rounded(value: f64) -> i16 {
        value.round().clamp(-32768.0, 32767.0) as i16
    }

    fn check(filter: &mut Resampler, heard: &[f64], flush: bool) {
        loop {
            let next = filter.next;
            let expected = formula(filter, heard, next);
            let Some(sample) = filter.pull(flush) else {
                return;
            };
            assert_eq!(sample, rounded(expected), "{next}");
            assert_eq!(filter.value(next).to_bits(), expected.to_bits(), "{next}");
        }
    }

    fn square(count: usize) -> Vec<i16> {
        (0..count)
            .map(|n| if n / 37 % 2 == 0 { i16::MAX } else { i16::MIN })
            .collect()
    }

    const UNUSUAL_RATES: [u32; 5] = [8_001, 95_999, 176_400, 191_999, 192_000];

    #[test]
    fn every_output_matches_the_direct_formula_to_the_last_bit() {
        let signals = [
            noise(9_000),
            square(1_000),
            vec![0; 300],
            noise(0),
            noise(1),
            noise(2),
            noise(60),
        ];
        for rate in RATES.into_iter().chain(UNUSUAL_RATES) {
            for signal in &signals {
                for piece in [1, 240, 5_000] {
                    let mut filter = Resampler::new(rate);
                    let mut heard = Vec::new();
                    for (index, block) in signal.chunks(piece).enumerate() {
                        if index == 2 {
                            filter.silence();
                            heard.fill(0.0);
                        }
                        for &sample in block {
                            filter.push(f64::from(sample));
                            heard.push(f64::from(sample));
                        }
                        check(&mut filter, &heard, false);
                        filter.compact();
                    }
                    check(&mut filter, &heard, true);
                    assert_eq!(filter.next as usize, frames_out(signal.len(), rate));
                }
            }
        }
    }

    #[test]
    fn only_small_tables_are_kept() {
        for rate in RATES {
            let filter = Resampler::new(rate);
            let tabled = if rate == 11_025 { 0 } else { filter.up };
            assert_eq!(filter.sums.len() as u64, tabled, "{rate}");
            assert_eq!(filter.weights.len(), filter.sums.len() * filter.taps());
        }
        for rate in [8_001, 95_999, 96_150, 176_400, 192_000] {
            let filter = Resampler::new(rate);
            assert!(
                filter.weights.is_empty() && filter.sums.is_empty(),
                "{rate}"
            );
        }
    }

    #[test]
    fn rates_below_the_output_share_one_kernel() {
        for rate in [8_000, 11_025, 22_050, 48_000, 95_999] {
            let cut = PASS * (f64::from(FORMAT.rate) / f64::from(rate)).min(1.0);
            let (own, radius) = windowed(cut);
            let (shared, width) = kernel(rate);
            assert!(matches!(shared, Cow::Borrowed(_)), "{rate}");
            assert_eq!(width, radius);
            let bits = |table: &[f64]| table.iter().map(|w| w.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&shared), bits(&own), "{rate}");
        }
    }

    #[test]
    fn every_stored_row_gives_the_direct_formula_to_the_last_bit() {
        let mut ends = std::collections::BTreeMap::new();
        for rate in 8_000..=FORMAT.rate {
            let up = u64::from(FORMAT.rate) / gcd(FORMAT.rate.into(), rate.into());
            if up <= TABLED_PHASES {
                ends.entry(up).or_insert((rate, rate)).1 = rate;
            }
        }
        for (up, (lowest, highest)) in ends {
            for rate in [lowest, highest] {
                let mut filter = Resampler::new(rate);
                let count = filter.down as usize + filter.taps();
                let mut heard = Vec::new();
                for sample in noise(count) {
                    filter.push(f64::from(sample));
                    heard.push(f64::from(sample));
                }
                check(&mut filter, &heard, true);
                assert!(filter.next >= up, "{rate}");
            }
        }
    }

    #[test]
    fn a_replaced_stream_drops_its_table_and_ends_on_the_same_samples() {
        let signal = noise(2_000);
        let (mut dl2, _) = adapter();
        let cancel = AtomicBool::new(false);
        dl2.begin(format(22_050, 1));
        assert!(dl2.write(&bytes(&signal), &cancel));
        dl2.begin(format(22_050, 1));
        let old = &dl2.old.as_ref().unwrap().filter;
        assert_eq!((old.weights.capacity(), old.sums.capacity()), (0, 0));
        assert!(!dl2.stream.as_ref().unwrap().filter.weights.is_empty());
        assert!(dl2.write(&bytes(&signal), &cancel) && dl2.drain(&cancel));
        let alone = whole(22_050, 1, &signal);
        assert_eq!(dl2.sink.segments, [alone.clone(), alone]);
    }

    struct Quiet;

    impl Sink for Quiet {
        fn begin(&mut self, _: Format) {}

        fn write(&mut self, _: &[u8], _: &AtomicBool) -> bool {
            true
        }

        fn drain(&mut self, _: &AtomicBool) -> bool {
            true
        }
    }

    const HEAP_LIMIT: usize = 505 * 1024;

    #[test]
    fn replacing_streams_stays_within_the_heap_limit() {
        let shared = BELOW.0.capacity() * size_of::<f64>();
        let cancel = AtomicBool::new(false);
        let pcm = bytes(&noise(6_000));
        for (first, second) in [
            (22_050, 22_050),
            (89_850, 22_050),
            (44_100, 89_850),
            (192_000, 22_050),
            (192_000, 192_000),
            (11_025, 11_025),
        ] {
            let used = heap::peak(|| {
                let mut dl2 = Dl2::new(Quiet, Arc::new(Output::default()));
                for rate in [first, second, first] {
                    dl2.begin(format(rate, 1));
                    assert!(dl2.write(&pcm, &cancel));
                }
                assert!(dl2.drain(&cancel));
            });
            let held = used + shared;
            println!("MEASURE {first} then {second}: {used} + {shared} bytes");
            assert!(held <= HEAP_LIMIT, "{first} then {second}: {held} bytes");
        }
    }

    mod heap {
        use std::{
            alloc::{GlobalAlloc, Layout, System},
            cell::Cell,
        };

        thread_local! {
            static LIVE: Cell<isize> = const { Cell::new(0) };
            static PEAK: Cell<isize> = const { Cell::new(0) };
        }

        struct Counted;

        #[global_allocator]
        static HEAP: Counted = Counted;

        fn note(change: isize) {
            let _ = LIVE.try_with(|live| {
                let now = live.get().wrapping_add(change);
                live.set(now);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
            });
        }

        unsafe impl GlobalAlloc for Counted {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                note(layout.size().cast_signed());
                unsafe { System.alloc(layout) }
            }

            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                note(layout.size().cast_signed());
                unsafe { System.alloc_zeroed(layout) }
            }

            unsafe fn realloc(&self, old: *mut u8, layout: Layout, size: usize) -> *mut u8 {
                note(size.cast_signed() - layout.size().cast_signed());
                unsafe { System.realloc(old, layout, size) }
            }

            unsafe fn dealloc(&self, old: *mut u8, layout: Layout) {
                note(-layout.size().cast_signed());
                unsafe { System.dealloc(old, layout) }
            }
        }

        pub fn peak(work: impl FnOnce()) -> usize {
            let before = LIVE.get();
            PEAK.set(before);
            work();
            usize::try_from(PEAK.get() - before).unwrap_or(0)
        }
    }

    #[test]
    fn a_stream_after_a_cancelled_one_matches_the_direct_formula() {
        let signal = noise(2_000);
        for rate in RATES {
            let (mut dl2, _) = adapter();
            dl2.begin(format(rate, 1));
            assert!(dl2.write(&bytes(&square(500)), &AtomicBool::new(false)));
            assert!(!dl2.write(&bytes(&signal), &AtomicBool::new(true)));
            dl2.begin(format(rate, 1));
            let cancel = AtomicBool::new(false);
            assert!(dl2.write(&bytes(&signal), &cancel) && dl2.drain(&cancel));
            let filter = Resampler::new(rate);
            let heard: Vec<f64> = signal.iter().map(|s| f64::from(*s)).collect();
            let direct: Vec<i16> = (0..frames_out(signal.len(), rate) as u64)
                .map(|next| rounded(formula(&filter, &heard, next)))
                .collect();
            assert_eq!(left(dl2.sink.segments.last().unwrap()), direct, "{rate}");
        }
    }

    #[test]
    fn unsupported_formats_play_nothing() {
        let cancel = AtomicBool::new(false);
        for unsupported in [
            format(7_999, 1),
            format(192_001, 1),
            format(48_000, 3),
            format(48_000, 0),
        ] {
            let (mut dl2, _) = adapter();
            dl2.begin(unsupported);
            assert!(!dl2.write(&[0; 8], &cancel) && !dl2.drain(&cancel));
            assert!(dl2.sink.formats.is_empty());
        }
    }
}
