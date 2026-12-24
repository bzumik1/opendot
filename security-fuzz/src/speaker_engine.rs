use crate::source::Source;
use opendot_speaker_dsp::{
    Ceiling, Engine, FLAT_CEILING_DBFS, Fault, Layout, Limit, Profile, Rate, Refusal, Start,
    Tuning, checksum_line,
};
use std::time::{Duration, Instant};

const FRAMES: usize = 3_000;
const CLEAN: usize = 1_000;
const HOUR: u64 = 3_600_000;
const HEAD: &str = "opendot-speaker-profile 1\namplifier max98396\nsource measured\n";
const HERTZ: [&str; 5] = ["20", "100", "1000", "8000", "20000"];
const GAINS: [&str; 5] = ["-24", "-12", "-3", "-0.01", "0"];
const SHAPES: [(&str, [&str; 3]); 3] = [
    ("peak", ["0.1", "1", "10"]),
    ("low-shelf", ["0.1", "0.4", "0.7"]),
    ("high-shelf", ["0.1", "0.4", "0.7"]),
];
const SPECIAL: [u32; 12] = [
    0,
    0x3f80_0000,
    0xbf80_0000,
    0x7fc0_0000,
    0x7f80_0000,
    0xff80_0000,
    0x7f7f_ffff,
    0xff7f_ffff,
    1,
    0x8001_0000,
    0x7fff_0000,
    0x8000_0000,
];

fn profile(source: &mut Source) -> Vec<u8> {
    let mut body = String::from(HEAD);
    for limit in Limit::ALL {
        let db = match source.below(8) {
            0 => -40.0,
            1 => limit.highest(),
            _ => continue,
        };
        body += &format!("limit {} {db}\n", limit.name());
    }
    let first = source.pick(&[None, Some(1), Some(50), Some(99)]);
    for up_to in first.into_iter().chain([100]) {
        body += &format!("step {up_to}\n");
        for _ in 0..source.below(4) {
            let (shape, widths) = source.pick(&SHAPES);
            body += &format!(
                "{shape} {} {} {}\n",
                source.pick(&HERTZ),
                source.pick(&GAINS),
                source.pick(&widths)
            );
        }
    }
    body += &checksum_line(&body);
    body.into_bytes()
}

fn signal(source: &mut Source, length: usize) -> Vec<u32> {
    match source.below(4) {
        0 => {
            let first = source.below(SPECIAL.len());
            let run = 1 + source.below(64);
            (0..length)
                .map(|at| SPECIAL[(first + at / run) % SPECIAL.len()])
                .collect()
        }
        1 => {
            let words = source.block().as_chunks::<4>().0;
            (0..length)
                .map(|at| {
                    words
                        .get(at % words.len().max(1))
                        .map_or(0, |word| u32::from_le_bytes(*word))
                })
                .collect()
        }
        2 => {
            let half = 1 + source.below(200);
            (0..length).map(|at| SPECIAL[1 + (at / half) % 2]).collect()
        }
        _ => {
            let mut seed = u64::from(source.u32()) | 1;
            (0..length)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u32
                })
                .collect()
        }
    }
}

fn play(source: &mut Source, engine: &mut Engine, started: bool, frames: usize, now: Instant) {
    let layout = source.pick(&[Layout::Mono, Layout::Stereo]);
    let kind = source.below(4);
    let extra = usize::from(source.below(8) == 0);
    let odd = kind == 2 && source.below(8) == 0;
    let length = frames * layout.channels() + extra;
    let words = signal(source, length);
    let expected = if odd {
        Err(Fault::Partial)
    } else if !started {
        Err(Fault::NotStarted)
    } else if !length.is_multiple_of(layout.channels()) {
        Err(Fault::Partial)
    } else {
        Ok(())
    };
    let limit = engine.ceiling().limit();
    let integers = words.iter().map(|word| (word >> 16) as i16);
    let (result, out): (_, Vec<i16>) = match kind {
        0 => {
            let mut pcm: Vec<i16> = integers.collect();
            (engine.process(&mut pcm, layout, now), pcm)
        }
        1 => {
            let mut pcm: Vec<[u8; 2]> = integers.map(i16::to_le_bytes).collect();
            let result = engine.process(&mut pcm, layout, now);
            (result, pcm.into_iter().map(i16::from_le_bytes).collect())
        }
        2 => {
            let mut pcm: Vec<u8> = integers.flat_map(i16::to_le_bytes).collect();
            pcm.resize(pcm.len() + usize::from(odd), 0x55);
            let result = engine.process_s16le(&mut pcm, layout, now);
            if odd {
                assert_eq!(pcm.last(), Some(&0), "a refused call left a byte");
            }
            let samples = pcm.as_chunks::<2>().0.iter();
            (
                result,
                samples.map(|pair| i16::from_le_bytes(*pair)).collect(),
            )
        }
        _ => {
            let mut pcm: Vec<f32> = words.iter().map(|word| f32::from_bits(*word)).collect();
            let result = engine.process(&mut pcm, layout, now);
            assert_eq!(result, expected);
            let limit = f32::from(limit) / 32_768.0;
            for sample in &pcm {
                assert!(sample.is_finite() && sample.abs() <= limit, "{sample}");
                assert!(result.is_ok() || *sample == 0.0, "a refused call played");
            }
            return;
        }
    };
    assert_eq!(result, expected);
    for sample in out {
        assert!(sample.unsigned_abs() <= limit.unsigned_abs(), "{sample}");
        assert!(result.is_ok() || sample == 0, "a refused call played");
    }
}

fn clean(engine: &mut Engine, bypass: bool, now: Instant) -> Vec<u32> {
    let start = Start {
        percent: 100,
        muted: false,
        bypass,
    };
    engine.set_temperature(Some(20.0), now);
    engine.begin(start, now);
    let mut pcm: Vec<f32> = (0..CLEAN)
        .map(|at| if at / 24 % 2 == 0 { 0.25 } else { -0.25 })
        .collect();
    assert_eq!(engine.process(&mut pcm, Layout::Mono, now), Ok(()));
    pcm.into_iter().map(f32::to_bits).collect()
}

pub fn calls(data: &[u8]) {
    let mut source = Source::new(data);
    let rate = source.pick(&Rate::ALL);
    let text = (source.below(4) != 0).then(|| profile(&mut source));
    if let Some(text) = &text {
        assert!(
            Profile::parse(text).is_ok(),
            "the built profile must be read"
        );
    }
    let tuning = || match &text {
        Some(text) => Tuning::load(Ok(text.clone()), rate),
        None => Tuning::flat(rate, Refusal::Missing),
    };
    let requested = Ceiling::new(-60 + source.below(49) as i32).expect("the ceiling is in range");
    let mut engine = Engine::new(tuning(), requested);
    assert!(engine.ceiling().dbfs() <= requested.dbfs());
    assert!(engine.tuning().outcome().is_ok() || engine.ceiling().dbfs() <= FLAT_CEILING_DBFS);

    let origin = Instant::now();
    let mut at = 1_000_000;
    let mut latest = at;
    let mut budget = FRAMES;
    let mut started = false;
    for _ in 0..24 {
        if source.is_empty() {
            break;
        }
        let now = origin + Duration::from_millis(at);
        match source.below(5) {
            0 => {
                let start = Start {
                    percent: source.byte(),
                    muted: source.bool(),
                    bypass: source.bool(),
                };
                engine.begin(start, now);
                started = true;
            }
            1 => engine.set_level(source.byte(), source.bool()),
            2 => {
                let celsius = match source.below(3) {
                    0 => None,
                    1 => Some(f64::from_bits(source.u64())),
                    _ => Some(f64::from(source.byte()) - 60.0),
                };
                engine.set_temperature(celsius, now);
            }
            3 => {
                let step = source.pick(&[0, 1, 10, 100, 1_000, 59_000, 61_000, HOUR]);
                at = match source.bool() {
                    true => at.saturating_sub(step),
                    false => at + step,
                };
                latest = latest.max(at);
            }
            _ => {
                let frames = source
                    .pick(&[0, 1, 2, 127, 128, 129, 480, 1_000])
                    .min(budget);
                budget -= frames;
                play(&mut source, &mut engine, started, frames, now);
            }
        }
        assert!(!engine.failed(), "an input broke the engine");
    }

    let later = origin + Duration::from_millis(latest + HOUR);
    let bypass = source.bool();
    let used = clean(&mut engine, bypass, later);
    let mut fresh = Engine::new(tuning(), requested);
    let expected = clean(&mut fresh, bypass, later);
    assert!(expected.iter().any(|bits| f32::from_bits(*bits) != 0.0));
    assert!(used == expected, "earlier input changed a later stream");
}
