use std::{env, fs, path::Path};

use wake_word::{CHANNELS, Detector, Frontend, KNOWN, Model, quantize};

const FEATURES: u64 = 0x8c2d_7b5c_6fdb_3291;
const PROBABILITIES: [(&str, u64); 3] = [
    ("okay_nabu", 0x2f3f_5810_f553_e7d0),
    ("hey_jarvis", 0x7fb9_ab58_b017_4237),
    ("hey_mycroft", 0x9c1b_4551_db10_408d),
];

fn signal() -> Vec<i16> {
    let mut state = 1u32;
    (0..48_000)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (state >> 16) as i32 % 2001 - 1000;
            let period = 40 + i / 400;
            let ramp = (i % period) * 16_000 / period - 8_000;
            let value = match i / 4_000 % 3 {
                0 => noise.div_euclid(4),
                1 => ramp + noise,
                _ => ramp.div_euclid(8) + noise,
            };
            value as i16
        })
        .collect()
}

fn digest(values: impl Iterator<Item = u64>) -> u64 {
    values.fold(0xcbf2_9ce4_8422_2325, |digest, value| {
        (digest ^ value).wrapping_mul(0x0100_0000_01b3)
    })
}

fn features(block: usize) -> Vec<[u16; CHANNELS]> {
    let mut frontend = Frontend::new();
    let mut out = Vec::new();
    for mut samples in signal().chunks(block) {
        while !samples.is_empty() {
            out.extend(frontend.push(&mut samples));
        }
    }
    out
}

#[test]
fn features_equal_the_reference_for_any_block_size() {
    for block in [1, 159, 160, 1500, 48_000] {
        let features = features(block);
        assert_eq!(features.len(), 298);
        let digest = digest(features.iter().flatten().map(|&value| value.into()));
        assert_eq!(digest, FEATURES, "blocks of {block}");
    }
}

#[test]
#[ignore = "needs OPENDOT_WAKE_WORD_MODELS"]
fn probabilities_equal_the_reference() {
    let directory = env::var_os("OPENDOT_WAKE_WORD_MODELS").expect("OPENDOT_WAKE_WORD_MODELS");
    for (name, expected) in PROBABILITIES {
        let data = fs::read(Path::new(&directory).join(name).with_extension("tflite")).unwrap();
        assert_eq!(Detector::load(&data).unwrap().known().name, name);
        let mut model = Model::parse(&data).unwrap();
        let slots = model.input().len() / CHANNELS;
        let features: Vec<_> = features(160).iter().map(quantize).collect();
        let probabilities = features.chunks_exact(slots).map(|rows| {
            model.input().copy_from_slice(rows.as_flattened());
            model.run().into()
        });
        assert_eq!(digest(probabilities), expected, "{name}");
    }
    assert_eq!(KNOWN.len(), PROBABILITIES.len());
}

#[test]
#[ignore = "needs OPENDOT_WAKE_WORD_MODELS"]
fn armed_sound_of_a_stock_model_is_counted_to_the_sample() {
    const WARM: usize = 480 + 99 * 160;
    let directory = env::var_os("OPENDOT_WAKE_WORD_MODELS").expect("OPENDOT_WAKE_WORD_MODELS");
    let samples = signal();
    for (name, _) in PROBABILITIES {
        let data = fs::read(Path::new(&directory).join(name).with_extension("tflite")).unwrap();
        for block in [1, 159, 160, 161, 1500, samples.len()] {
            let mut detector = Detector::load(&data).unwrap();
            for part in samples.chunks(block) {
                assert!(detector.push(part).is_none(), "{name}");
            }
            assert!(detector.peak() < detector.known().cutoff, "{name}");
            let armed = (samples.len() - WARM) as u64;
            assert_eq!(detector.take_armed(), armed, "{name} {block}");
            assert_eq!(detector.take_armed(), 0);
            detector.reset();
            detector.push(&samples[..WARM]);
            assert_eq!(detector.take_armed(), 0, "{name} {block}");
            detector.push(&samples[..1]);
            assert_eq!(detector.take_armed(), 1, "{name} {block}");
        }
    }
}
