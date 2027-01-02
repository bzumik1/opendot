use crate::output::Output;
use opendot_peripherals::{files::Tree, thermal};
use opendot_speaker_dsp::{Ceiling, Engine, Layout, Rate, Start, Tuning};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const TEMPERATURE_EVERY: Duration = Duration::from_secs(10);

pub trait Voicing {
    const OWNS_VOLUME: bool;

    fn begin(&mut self);
    fn shape(&mut self, pcm: &mut [u8]) -> bool;
    fn tail_frames(&self) -> usize;
}

type Thermometer = Box<dyn FnMut() -> Option<f64> + Send>;

pub struct Tone {
    engine: Engine,
    output: Arc<Output>,
    thermometer: Thermometer,
    measured: Option<Instant>,
}

pub fn processor() -> Thermometer {
    let mut reader = thermal::Reader::default();
    let files = Tree::new("/");
    Box::new(move || {
        let temperature = reader.read(&files).ok()?;
        Some(f64::from(temperature.millidegrees) / 1000.0)
    })
}

impl Tone {
    pub fn new(
        tuning: Tuning,
        requested: super::speaker::Ceiling,
        output: Arc<Output>,
        thermometer: Thermometer,
    ) -> Result<Self, String> {
        if tuning.rate() != Rate::Hz96000 {
            return Err("the speaker tuning is not for 96 kHz".into());
        }
        let ceiling = Ceiling::new(requested.dbfs()).ok_or("the speaker ceiling is refused")?;
        let engine = Engine::new(tuning, ceiling);
        match engine.tuning().outcome() {
            Ok(source) => eprintln!("output: speaker profile loaded, source {source:?}"),
            Err(reason) => eprintln!("output: speaker plays flat: {reason}"),
        }
        eprintln!("output: speaker ceiling {} dBFS", engine.ceiling().dbfs());
        Ok(Self {
            engine,
            output,
            thermometer,
            measured: None,
        })
    }

    fn measure(&mut self, now: Instant) {
        let due = self
            .measured
            .is_none_or(|at| now.saturating_duration_since(at) >= TEMPERATURE_EVERY);
        if due {
            self.measured = Some(now);
            self.engine.set_temperature((self.thermometer)(), now);
        }
    }
}

impl Voicing for Tone {
    const OWNS_VOLUME: bool = true;

    fn begin(&mut self) {
        let now = Instant::now();
        self.measure(now);
        let level = self.output.level();
        self.engine.begin(
            Start {
                percent: level.percent,
                muted: level.muted,
                bypass: false,
            },
            now,
        );
    }

    fn shape(&mut self, pcm: &mut [u8]) -> bool {
        let now = Instant::now();
        self.measure(now);
        let level = self.output.level();
        self.engine.set_level(level.percent, level.muted);
        let limit = self.engine.ceiling().limit().unsigned_abs();
        self.engine.process_s16le(pcm, Layout::Stereo, now).is_ok()
            && pcm
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pair| i16::from_le_bytes(*pair).unsigned_abs() <= limit)
    }

    fn tail_frames(&self) -> usize {
        self.engine.tail_frames()
    }
}

#[cfg(test)]
impl Voicing for super::speaker::Ceiling {
    const OWNS_VOLUME: bool = false;

    fn begin(&mut self) {}

    fn shape(&mut self, pcm: &mut [u8]) -> bool {
        let scaled = self.apply(pcm);
        pcm.copy_from_slice(&scaled);
        true
    }

    fn tail_frames(&self) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dl2::{self, Dl2},
        pcm::{Attenuated, Format, Sink},
        speaker::{
            Speaker,
            tests::{FakeBoard, Handle, lock},
        },
    };
    use opendot_speaker_dsp::Refusal;
    use std::sync::atomic::AtomicBool;

    fn play(percent: u8, muted: bool, requested: i32, celsius: Option<f64>) -> (Vec<i16>, usize) {
        let output = Arc::new(Output::default());
        output.set_percent(percent, "test");
        output.set_muted(muted, "test");
        let tone = Tone::new(
            Tuning::flat(Rate::Hz96000, Refusal::Missing),
            crate::speaker::Ceiling::new(requested).unwrap(),
            Arc::clone(&output),
            Box::new(move || celsius),
        )
        .unwrap();
        let tail = tone.tail_frames();
        let handle = Handle::default();
        let speaker = Speaker::new(FakeBoard(Arc::clone(&handle)), tone).unwrap();
        let mut chain = Attenuated::new(Dl2::new(speaker, Arc::clone(&output)), output);
        let wave: Vec<u8> = (0..48_000usize)
            .flat_map(|frame| {
                let sample = if (frame / 24) % 2 == 0 {
                    i16::MAX
                } else {
                    i16::MIN
                };
                let bytes = sample.to_le_bytes();
                [bytes[0], bytes[1], bytes[0], bytes[1]]
            })
            .collect();
        let cancel = AtomicBool::new(false);
        chain.begin(Format {
            rate: 48_000,
            channels: 2,
        });
        assert!(chain.write(&wave, &cancel));
        assert!(chain.drain(&cancel));
        assert!(chain.healthy());
        let played = lock(&handle)
            .played
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        (played, tail)
    }

    fn flat() -> (Speaker<FakeBoard, Tone>, Handle, Arc<Output>) {
        let output = Arc::new(Output::default());
        let tone = Tone::new(
            Tuning::flat(Rate::Hz96000, Refusal::Missing),
            crate::speaker::Ceiling::new(-31).unwrap(),
            Arc::clone(&output),
            Box::new(|| Some(30.0)),
        )
        .unwrap();
        let handle = Handle::default();
        let speaker = Speaker::new(FakeBoard(Arc::clone(&handle)), tone).unwrap();
        (speaker, handle, output)
    }

    #[test]
    fn a_source_that_ends_late_counts_as_one_more_gap() {
        let cancel = AtomicBool::new(false);
        let block = [0; 3_840];
        for (gaps, played, before, after) in [
            (0, true, "1 of 8, ", "playing on"),
            (8, false, "9, ", "given up"),
        ] {
            let (speaker, handle, output) = flat();
            let mut chain = Attenuated::new(Dl2::new(speaker, Arc::clone(&output)), output);
            chain.begin(Format {
                rate: 48_000,
                channels: 2,
            });
            assert!(chain.write(&block, &cancel));
            for _ in 0..gaps {
                lock(&handle).xruns = 1;
                assert!(chain.write(&block, &cancel));
            }
            lock(&handle).xruns = 1;
            assert_eq!(chain.drain(&cancel), played);
            assert!(chain.healthy());
            assert_eq!(lock(&handle).opens, if played { 2 } else { 9 });

            let (mut speaker, handle, _) = flat();
            speaker.begin(dl2::FORMAT);
            assert!(speaker.write(&block, &cancel));
            for _ in 0..gaps {
                lock(&handle).xruns = 1;
                assert!(speaker.write(&block, &cancel));
            }
            lock(&handle).xruns = 1;
            assert_eq!(speaker.drain(&cancel), played);
            let line = speaker.underruns().last().unwrap();
            assert!(line.starts_with(before) && line.ends_with(after), "{line}");
            assert_eq!(speaker.underruns().len(), gaps + 1);
        }
    }

    #[test]
    fn only_a_gap_before_the_closing_zeros_is_after_the_last_sample() {
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle, _) = flat();
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&[0; 3_840], &cancel));
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.xrun_after = shared.writes + 1;
        }
        assert!(speaker.drain(&cancel));
        assert_eq!(lock(&handle).opens, 1);
        let [line] = speaker.underruns() else {
            panic!("{:?}", speaker.underruns());
        };
        assert!(line.starts_with("after the last sample, "), "{line}");
    }

    #[test]
    fn filled_silence_passes_the_ceiling_and_is_silent_at_once_after_a_mute() {
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle, output) = flat();
        output.set_percent(100, "test");
        speaker.begin(dl2::FORMAT);
        let loud: Vec<u8> = i16::MAX.to_le_bytes().repeat(2 * 96);
        let low: Vec<u8> = i16::MIN.to_le_bytes().repeat(2 * 96);
        let wave = [loud, low].concat();
        for _ in 0..100 {
            assert!(speaker.write(&wave, &cancel));
        }
        let sound = lock(&handle).played.len();
        for _ in 0..3 {
            assert!(speaker.keep(&cancel));
        }
        let samples = |from: usize| -> Vec<i16> {
            lock(&handle).played[from..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair))
                .collect()
        };
        let limit = 32_768.0 * 10f64.powf(-31.0 / 20.0);
        let filled = samples(sound);
        assert!(peak(&filled) > limit * 0.3 && peak(&filled) <= limit);

        for _ in 0..10 {
            assert!(speaker.write(&wave, &cancel));
        }
        output.set_muted(true, "test");
        assert!(speaker.keep(&cancel));
        let muted = lock(&handle).played.len();
        assert!(speaker.keep(&cancel) && speaker.write(&wave, &cancel));
        assert_eq!(peak(&samples(muted)), 0.0);
    }

    fn peak(pcm: &[i16]) -> f64 {
        f64::from(pcm.iter().map(|s| s.unsigned_abs()).max().unwrap())
    }

    #[test]
    fn the_whole_chain_stays_under_the_flat_ceiling_and_plays_its_tail() {
        let limit = 32_768.0 * 10f64.powf(-31.0 / 20.0);
        for requested in [-12, -31] {
            let (played, tail) = play(100, false, requested, Some(30.0));
            assert!(peak(&played) <= limit);
            assert!(peak(&played) > limit * 0.6);
            assert!(played.len() >= (96_000 + tail) * 2);
        }
    }

    #[test]
    fn the_volume_is_applied_once_and_zero_and_mute_are_exact_silence() {
        let quiet = peak(&play(10, false, -31, Some(30.0)).0);
        let limit = 32_768.0 * 10f64.powf(-31.0 / 20.0);
        assert!(quiet > limit * 0.08 && quiet < limit * 0.2, "{quiet}");
        assert_eq!(peak(&play(0, false, -31, Some(30.0)).0), 0.0);
        assert_eq!(peak(&play(100, true, -31, Some(30.0)).0), 0.0);
    }

    #[test]
    fn an_unreadable_temperature_plays_twelve_decibels_quieter() {
        let warm = peak(&play(100, false, -31, Some(30.0)).0);
        let unknown = peak(&play(100, false, -31, None).0);
        assert!((20.0 * (unknown / warm).log10() + 12.0).abs() < 0.2);
    }
}
