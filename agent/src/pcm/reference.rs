use super::{Format, Label, SAMPLE_BYTES, Sink};
use std::{
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI16, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

pub const RATE: u32 = 16_000;
const CAPACITY: usize = 400_000;
const HEADER: usize = 4;
const RECORD: usize = 32_768;
const PIECE: usize = 160;
const NEVER: u64 = u64::MAX;

struct Ring {
    cells: Box<[AtomicI16]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    gap: AtomicBool,
    origin: Instant,
    played: AtomicU64,
}

impl Ring {
    fn cell(&self, index: usize) -> &AtomicI16 {
        &self.cells[index % self.cells.len()]
    }

    fn millis(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(NEVER - 1)
    }
}

pub fn reference() -> (Writer, Reader) {
    sized(CAPACITY)
}

fn sized(capacity: usize) -> (Writer, Reader) {
    let ring = Arc::new(Ring {
        cells: (0..capacity).map(|_| AtomicI16::new(0)).collect(),
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
        gap: AtomicBool::new(false),
        origin: Instant::now(),
        played: AtomicU64::new(NEVER),
    });
    let writer = Writer {
        ring: Arc::clone(&ring),
        format: None,
        label: Label::Speech,
    };
    let reader = Reader {
        ring,
        resampler: Resampler::default(),
    };
    (writer, reader)
}

pub struct Writer {
    ring: Arc<Ring>,
    format: Option<Format>,
    label: Label,
}

impl Writer {
    fn record(&self, pcm: &[u8]) {
        let Some(format) = self.format else {
            return;
        };
        if self.label == Label::Chime {
            return;
        }
        self.ring
            .played
            .store(self.ring.millis(), Ordering::Release);
        let channels = usize::from(format.channels);
        let step = RECORD / channels * channels * SAMPLE_BYTES;
        for part in pcm.chunks(step) {
            self.push(format, part);
        }
    }

    fn push(&self, format: Format, pcm: &[u8]) {
        let ring = &*self.ring;
        let samples = pcm.as_chunks::<SAMPLE_BYTES>().0;
        let head = ring.head.load(Ordering::Relaxed);
        let used = head.wrapping_sub(ring.tail.load(Ordering::Acquire));
        if HEADER + samples.len() > ring.cells.len() - used {
            ring.gap.store(true, Ordering::Release);
            return;
        }
        let header = [
            samples.len() as u16,
            format.rate as u16,
            (format.rate >> 16) as u16,
            format.channels,
        ];
        for (at, &value) in header.iter().enumerate() {
            ring.cell(head + at).store(value as i16, Ordering::Relaxed);
        }
        for (at, sample) in samples.iter().enumerate() {
            ring.cell(head + HEADER + at)
                .store(i16::from_le_bytes(*sample), Ordering::Relaxed);
        }
        ring.head
            .store(head + HEADER + samples.len(), Ordering::Release);
    }
}

pub struct Reader {
    ring: Arc<Ring>,
    resampler: Resampler,
}

impl Reader {
    pub fn take_gap(&mut self) -> bool {
        if !self.ring.gap.swap(false, Ordering::AcqRel) {
            return false;
        }
        let head = self.ring.head.load(Ordering::Acquire);
        let mut at = self.ring.tail.load(Ordering::Relaxed);
        while at != head {
            self.ring.cell(at).store(0, Ordering::Relaxed);
            at = at.wrapping_add(1);
        }
        self.ring.tail.store(head, Ordering::Release);
        self.resampler = Resampler::default();
        true
    }

    pub fn gapped(&self) -> bool {
        self.ring.gap.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn pending(&self) -> bool {
        self.ring.head.load(Ordering::Acquire) != self.ring.tail.load(Ordering::Relaxed)
    }

    pub fn played_within(&self, span: Duration) -> bool {
        let played = self.ring.played.load(Ordering::Acquire);
        played != NEVER && u128::from(self.ring.millis() - played) < span.as_millis()
    }

    pub fn take(&mut self, budget: Duration, mut heard: impl FnMut(&[i16])) -> bool {
        let written = self.ring.head.load(Ordering::Acquire);
        let mut spent = Duration::ZERO;
        while self.ring.tail.load(Ordering::Relaxed) != written {
            if spent >= budget {
                return false;
            }
            spent += self.record(&mut heard);
        }
        true
    }

    fn record(&mut self, heard: &mut impl FnMut(&[i16])) -> Duration {
        let ring = &*self.ring;
        let tail = ring.tail.load(Ordering::Relaxed);
        let header: [u16; HEADER] =
            std::array::from_fn(|at| ring.cell(tail + at).load(Ordering::Relaxed) as u16);
        let len = usize::from(header[0]);
        let rate = u32::from(header[1]) | u32::from(header[2]) << 16;
        let channels = usize::from(header[3]).max(1);
        self.resampler.follow(rate);
        let mut piece = [0i16; PIECE];
        let mut filled = 0;
        for frame in 0..len / channels {
            let first = tail + HEADER + frame * channels;
            let sum: i32 = (0..channels)
                .map(|channel| i32::from(ring.cell(first + channel).swap(0, Ordering::Relaxed)))
                .sum();
            self.resampler.push(sum / channels as i32, |sample| {
                piece[filled] = sample;
                filled += 1;
                if filled == PIECE {
                    heard(&piece);
                    filled = 0;
                }
            });
        }
        if filled > 0 {
            heard(&piece[..filled]);
        }
        piece.fill(0);
        black_box(&piece);
        ring.tail.store(tail + HEADER + len, Ordering::Release);
        let frames = (len / channels) as u64;
        Duration::from_micros(frames * 1_000_000 / u64::from(rate.max(1)))
    }
}

#[derive(Default)]
struct Resampler {
    rate: u32,
    phase: u32,
    sum: i64,
    count: i64,
    last: i16,
}

impl Resampler {
    fn follow(&mut self, rate: u32) {
        if self.rate != rate {
            *self = Resampler {
                rate,
                ..Resampler::default()
            };
        }
    }

    fn push(&mut self, sample: i32, mut out: impl FnMut(i16)) {
        self.sum += i64::from(sample);
        self.count += 1;
        self.phase += RATE;
        while self.phase >= self.rate.max(1) {
            self.phase -= self.rate.max(1);
            if self.count > 0 {
                self.last = (self.sum / self.count) as i16;
                (self.sum, self.count) = (0, 0);
            }
            out(self.last);
        }
    }
}

pub struct Tapped<S> {
    sink: S,
    writer: Writer,
}

impl<S: Sink> Tapped<S> {
    pub fn new(sink: S, writer: Writer) -> Self {
        Tapped { sink, writer }
    }
}

impl<S: Sink> Sink for Tapped<S> {
    fn begin(&mut self, format: Format) {
        self.writer.format = format.supported().then_some(format);
        self.sink.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.writer.record(pcm);
        self.sink.write(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.drain(cancel)
    }

    fn label(&mut self, label: Label) {
        self.writer.label = label;
        self.sink.label(label);
    }

    fn discard(&mut self) {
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

    #[derive(Default)]
    struct Null(usize);

    impl Sink for Null {
        fn begin(&mut self, _: Format) {}
        fn write(&mut self, pcm: &[u8], _: &AtomicBool) -> bool {
            self.0 += pcm.len();
            true
        }
        fn drain(&mut self, _: &AtomicBool) -> bool {
            true
        }
    }

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn drain(reader: &mut Reader, budget: Duration) -> Vec<i16> {
        let mut heard = Vec::new();
        reader.take(budget, |piece| heard.extend_from_slice(piece));
        heard
    }

    const FORMAT: Format = Format {
        rate: 48_000,
        channels: 2,
    };

    #[test]
    fn what_is_written_comes_out_as_16_khz_mono() {
        let (writer, mut reader) = reference();
        let mut sink = Tapped::new(Null::default(), writer);
        let cancel = AtomicBool::new(false);
        assert!(!reader.played_within(Duration::from_secs(2)));
        sink.begin(FORMAT);
        let block: Vec<i16> = (0..480).flat_map(|_| [1000, 3000]).collect();
        assert!(sink.write(&pcm(&block), &cancel));
        assert_eq!(sink.sink.0, 1920);
        assert!(reader.pending());
        assert!(reader.played_within(Duration::from_secs(2)));
        assert_eq!(drain(&mut reader, Duration::from_secs(1)), [2000; 160]);
        assert!(!reader.pending());
        assert!(!reader.take_gap());
        assert!(
            reader
                .ring
                .cells
                .iter()
                .skip(HEADER)
                .all(|c| c.load(Ordering::Relaxed) == 0)
        );
    }

    #[test]
    fn a_chime_is_not_kept() {
        let (writer, reader) = reference();
        let mut sink = Tapped::new(Null::default(), writer);
        let cancel = AtomicBool::new(false);
        sink.begin(FORMAT);
        sink.label(Label::Chime);
        assert!(sink.write(&pcm(&[5; 960]), &cancel));
        assert!(!reader.pending() && !reader.played_within(Duration::from_secs(2)));
        sink.label(Label::Media);
        assert!(sink.write(&pcm(&[5; 960]), &cancel));
        assert!(reader.pending());
    }

    #[test]
    fn a_full_store_marks_a_gap_and_playback_goes_on() {
        let (writer, mut reader) = sized(2_000);
        let mut sink = Tapped::new(Null::default(), writer);
        let cancel = AtomicBool::new(false);
        sink.begin(FORMAT);
        for _ in 0..3 {
            assert!(sink.write(&pcm(&[7; 960]), &cancel));
        }
        assert_eq!(sink.sink.0, 3 * 1920);
        assert!(reader.take_gap());
        assert!(!reader.take_gap());
        assert!(!reader.pending());
        assert!(
            reader
                .ring
                .cells
                .iter()
                .all(|c| c.load(Ordering::Relaxed) == 0)
        );
        assert!(sink.write(&pcm(&[7; 960]), &cancel));
        assert_eq!(drain(&mut reader, Duration::from_secs(1)).len(), 160);
    }

    #[test]
    fn one_call_takes_only_its_budget() {
        let (writer, mut reader) = reference();
        let mut sink = Tapped::new(Null::default(), writer);
        let cancel = AtomicBool::new(false);
        sink.begin(FORMAT);
        for _ in 0..20 {
            sink.write(&pcm(&[1; 960]), &cancel);
        }
        assert_eq!(drain(&mut reader, Duration::from_millis(40)).len(), 4 * 160);
        assert!(reader.pending());
    }

    #[test]
    fn every_supported_rate_gives_a_second_for_a_second() {
        for rate in [8_000, 16_000, 22_050, 44_100, 96_000, 192_000] {
            let (writer, mut reader) = reference();
            let mut sink = Tapped::new(Null::default(), writer);
            sink.begin(Format { rate, channels: 1 });
            sink.write(&pcm(&vec![9; rate as usize]), &AtomicBool::new(false));
            let heard = drain(&mut reader, Duration::from_secs(5));
            assert!(heard.len().abs_diff(16_000) <= 1, "{rate}: {}", heard.len());
            assert!(!reader.take_gap(), "{rate}");
        }
    }
}
