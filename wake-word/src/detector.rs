use std::hint::black_box;

use sha2::{Digest, Sha256};

use crate::frontend::{CHANNELS, Frontend, quantize};
use crate::model::Model;
use crate::window::Stream;

pub const MAX_MODEL: usize = 256 * 1024;
const WARM_UP: u32 = 100;
const WINDOW: usize = 5;
const STEPS: usize = 3;

pub struct Known {
    pub name: &'static str,
    pub phrase: &'static str,
    pub sha256: &'static str,
    pub cutoff: u8,
}

pub const KNOWN: [Known; 3] = [
    Known {
        name: "okay_nabu",
        phrase: "Okay Nabu",
        sha256: "0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891",
        cutoff: 247,
    },
    Known {
        name: "hey_jarvis",
        phrase: "Hey Jarvis",
        sha256: "21a7976add39ee24ec96c63d96b7aaa18e24d1d9824b963e451da8feb4b78b77",
        cutoff: 247,
    },
    Known {
        name: "hey_mycroft",
        phrase: "Hey Mycroft",
        sha256: "c2a9b6ed51182db72e014781d5a4ece1929dc232a40b5b4be384f0295f0e1571",
        cutoff: 242,
    },
];

const NAME_LIMIT: usize = 32;
const PHRASE_LIMIT: usize = 40;

pub static LOCAL: Option<Known> = pin(
    option_env!("OPENDOT_WAKE_WORD_PIN_SHA256"),
    option_env!("OPENDOT_WAKE_WORD_PIN_NAME"),
    option_env!("OPENDOT_WAKE_WORD_PIN_PHRASE"),
    option_env!("OPENDOT_WAKE_WORD_PIN_CUTOFF"),
);

static LOCAL_PAIRED: Option<u8> = pair(&LOCAL, option_env!("OPENDOT_WAKE_WORD_PIN_PAIRED"));

const fn pair(local: &Option<Known>, paired: Option<&'static str>) -> Option<u8> {
    match (local, paired) {
        (_, None) => None,
        (Some(known), Some(paired)) => {
            let paired = parse_cutoff(paired, 64);
            assert!(
                paired < known.cutoff,
                "the paired cutoff has to be below the cutoff"
            );
            Some(paired)
        }
        (None, Some(_)) => panic!("the paired cutoff needs the wake word pin"),
    }
}

const fn pin(
    sha256: Option<&'static str>,
    name: Option<&'static str>,
    phrase: Option<&'static str>,
    cutoff: Option<&'static str>,
) -> Option<Known> {
    match (sha256, name, phrase, cutoff) {
        (None, None, None, None) => None,
        (Some(sha256), Some(name), Some(phrase), Some(cutoff)) => {
            assert!(
                is_digest(sha256),
                "the wake word pin needs a lowercase SHA-256"
            );
            assert!(
                is_name(name),
                "the wake word pin needs a name of a-z, 0-9 and _"
            );
            assert!(is_phrase(phrase), "the wake word pin needs a plain phrase");
            Some(Known {
                name,
                phrase,
                sha256,
                cutoff: parse_cutoff(cutoff, 128),
            })
        }
        _ => panic!("the wake word pin needs the hash, the name, the phrase and the cutoff"),
    }
}

const fn is_digest(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        i += 1;
    }
    bytes.len() == 64
}

const fn is_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'z' | b'_') {
            return false;
        }
        i += 1;
    }
    !bytes.is_empty() && bytes.len() <= NAME_LIMIT && bytes[0].is_ascii_lowercase()
}

const fn is_phrase(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b' ' | b'\'') {
            return false;
        }
        i += 1;
    }
    !bytes.is_empty()
        && bytes.len() <= PHRASE_LIMIT
        && bytes[0] != b' '
        && bytes[bytes.len() - 1] != b' '
}

const fn parse_cutoff(text: &str, least: u16) -> u8 {
    let bytes = text.as_bytes();
    assert!(
        !bytes.is_empty() && bytes.len() <= 3 && bytes[0] != b'0',
        "the wake word pin needs a cutoff from 128 (paired: 64) to 254"
    );
    let mut value = 0;
    let mut i = 0;
    while i < bytes.len() {
        assert!(
            bytes[i].is_ascii_digit(),
            "the wake word pin needs a cutoff from 128 (paired: 64) to 254"
        );
        value = value * 10 + (bytes[i] - b'0') as u16;
        i += 1;
    }
    assert!(
        value >= least && value <= 254,
        "the wake word pin needs a cutoff from 128 (paired: 64) to 254"
    );
    value as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub probability: u8,
    pub cutoff: u8,
    pub sure: bool,
}

struct Windowed {
    model: Model,
    slots: usize,
    filled: usize,
    recent: [u8; WINDOW],
    last: usize,
    warm: u32,
}

impl Windowed {
    fn push(&mut self, features: &[i8; CHANNELS], cutoff: u8) -> Option<(u32, usize)> {
        let at = self.filled * CHANNELS;
        self.model.input()[at..at + CHANNELS].copy_from_slice(features);
        self.filled += 1;
        let complete = self.filled == self.slots;
        if complete {
            self.filled = 0;
            self.last = (self.last + 1) % WINDOW;
            self.recent[self.last] = self.model.run();
        }
        if self.recent[self.last] < cutoff {
            self.warm = (self.warm + 1).min(WARM_UP);
        }
        (complete && self.warm == WARM_UP).then(|| (total(&self.recent), WINDOW))
    }
}

struct Stepped {
    model: Stream,
    recent: [u8; STEPS],
    warm: u32,
}

impl Stepped {
    fn push(&mut self, features: &[i8; CHANNELS]) -> Option<(u32, usize)> {
        let ready = self.warm == WARM_UP;
        self.warm = (self.warm + 1).min(WARM_UP);
        let score = self.model.push(features)?;
        self.recent.rotate_left(1);
        self.recent[STEPS - 1] = score;
        ready.then(|| (total(&self.recent), STEPS))
    }
}

fn total(scores: &[u8]) -> u32 {
    scores.iter().map(|&score| u32::from(score)).sum()
}

enum Engine {
    Windowed(Windowed),
    Stepped(Stepped),
}

impl Engine {
    fn parse(data: &[u8]) -> Result<Engine, String> {
        let windowed = match Model::parse(data) {
            Ok(mut model) => {
                return Ok(Engine::Windowed(Windowed {
                    slots: model.input().len() / CHANNELS,
                    model,
                    filled: 0,
                    recent: [0; WINDOW],
                    last: 0,
                    warm: 0,
                }));
            }
            Err(error) => error,
        };
        match Stream::parse(data) {
            Ok(model) => Ok(Engine::Stepped(Stepped {
                model,
                recent: [0; STEPS],
                warm: 0,
            })),
            Err(stepped) => Err(format!("{windowed}; as a stepped model: {stepped}")),
        }
    }

    fn warm(&self) -> bool {
        match self {
            Engine::Windowed(engine) => engine.warm == WARM_UP,
            Engine::Stepped(engine) => engine.warm == WARM_UP,
        }
    }

    fn reset(&mut self) {
        match self {
            Engine::Windowed(engine) => {
                engine.model.reset();
                engine.filled = 0;
                engine.recent.fill(0);
                engine.last = 0;
                engine.warm = 0;
                black_box(&engine.recent);
            }
            Engine::Stepped(engine) => {
                engine.model.reset();
                engine.recent.fill(0);
                engine.warm = 0;
                black_box(&engine.recent);
            }
        }
    }
}

pub struct Detector {
    known: &'static Known,
    paired: Option<u8>,
    cutoff: u8,
    frontend: Frontend,
    engine: Engine,
    peak: u8,
    armed: u64,
}

impl Detector {
    pub fn load(data: &[u8]) -> Result<Detector, String> {
        let mut detector = Detector::load_from(data, KNOWN.iter().chain(&LOCAL))?;
        if LOCAL
            .as_ref()
            .is_some_and(|local| std::ptr::eq(local, detector.known))
        {
            detector.allow_pairing(LOCAL_PAIRED)?;
        }
        Ok(detector)
    }

    #[cfg(feature = "evaluate")]
    pub fn evaluate(data: &[u8], known: &'static Known) -> Result<Detector, String> {
        Detector::load_from(data, std::iter::once(known))
    }

    #[cfg(feature = "evaluate")]
    pub fn evaluate_paired(
        data: &[u8],
        known: &'static Known,
        paired: u8,
    ) -> Result<Detector, String> {
        let mut detector = Detector::evaluate(data, known)?;
        detector.allow_pairing(Some(paired))?;
        Ok(detector)
    }

    fn load_from(
        data: &[u8],
        mut pinned: impl Iterator<Item = &'static Known>,
    ) -> Result<Detector, String> {
        if data.len() > MAX_MODEL {
            return Err("the wake word model is too large".into());
        }
        let digest: String = Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let known = pinned
            .find(|known| known.sha256 == digest)
            .ok_or("the wake word model is not one of the pinned ones")?;
        Ok(Detector {
            known,
            paired: None,
            cutoff: known.cutoff,
            frontend: Frontend::new(),
            engine: Engine::parse(data)?,
            peak: 0,
            armed: 0,
        })
    }

    fn allow_pairing(&mut self, paired: Option<u8>) -> Result<(), String> {
        let stepped = matches!(self.engine, Engine::Stepped(_));
        if paired.is_some_and(|paired| !stepped || paired > self.known.cutoff) {
            return Err("this wake word model has no paired cutoff".into());
        }
        self.paired = paired;
        Ok(())
    }

    pub fn known(&self) -> &'static Known {
        self.known
    }

    pub fn take_armed(&mut self) -> u64 {
        std::mem::take(&mut self.armed)
    }

    pub fn peak(&self) -> u8 {
        self.peak
    }

    pub fn memory(&self) -> usize {
        size_of::<Detector>()
            + match &self.engine {
                Engine::Windowed(engine) => engine.model.memory(),
                Engine::Stepped(engine) => engine.model.memory(),
            }
    }

    pub fn reset(&mut self) {
        self.frontend.reset();
        self.engine.reset();
        self.cutoff = self.known.cutoff;
        self.peak = 0;
    }

    pub fn pair(&mut self, on: bool) {
        self.cutoff = self.paired.filter(|_| on).unwrap_or(self.known.cutoff);
    }

    pub fn push(&mut self, mut samples: &[i16]) -> Option<Detection> {
        while !samples.is_empty() {
            let before = samples.len();
            let features = self.frontend.push(&mut samples);
            if self.engine.warm() {
                self.armed += (before - samples.len()) as u64;
            }
            let Some(features) = features else {
                continue;
            };
            let features = quantize(&features);
            let result = match &mut self.engine {
                Engine::Windowed(engine) => engine.push(&features, self.cutoff),
                Engine::Stepped(engine) => engine.push(&features),
            };
            let Some((sum, count)) = result else {
                continue;
            };
            let probability = (sum / count as u32) as u8;
            self.peak = self.peak.max(probability);
            if sum > u32::from(self.cutoff) * count as u32 {
                let cutoff = self.cutoff;
                let sure = sum > u32::from(self.known.cutoff) * count as u32;
                self.reset();
                return Some(Detection {
                    probability,
                    cutoff,
                    sure,
                });
            }
        }
        None
    }
}

#[cfg(test)]
#[path = "../tests/synthetic/mod.rs"]
mod synthetic;

#[cfg(test)]
mod tests {
    use super::synthetic::{encode, steps};
    use super::*;
    use crate::window::Window;

    fn noise(seconds: usize) -> Vec<i16> {
        let mut state = 26_001_226u32;
        (0..seconds * 16_000)
            .map(|at| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let loud = (state >> 16) as i32 % 12_001 - 6_000;
                (loud >> (at / 5_000 % 7)) as i16
            })
            .collect()
    }

    fn stepped(cutoff: u8, paired: Option<u8>) -> Detector {
        let data = encode(&[steps()]);
        let digest: String = Sha256::digest(&data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let known = Box::leak(Box::new(Known {
            name: "steps",
            phrase: "Steps",
            sha256: digest.leak(),
            cutoff,
        }));
        let mut detector = Detector::load_from(&data, std::iter::once(&*known)).unwrap();
        detector.allow_pairing(paired).unwrap();
        detector
    }

    fn expected(samples: &[i16], cutoff: u8) -> Vec<(usize, u8)> {
        let sums = summed(samples, cutoff).into_iter();
        sums.map(|(at, sum)| (at, (sum / 3) as u8)).collect()
    }

    fn summed(samples: &[i16], cutoff: u8) -> Vec<(usize, u32)> {
        let mut model = Window::parse(&encode(&[steps()])).unwrap();
        let mut found = Vec::new();
        let mut start = 0;
        'epoch: loop {
            let mut frontend = Frontend::new();
            let mut rows = vec![[-128; CHANNELS]; model.rows()];
            let mut scores = vec![0u32; 2];
            let mut frames = 0;
            for (at, block) in samples[start..].as_chunks::<160>().0.iter().enumerate() {
                let Some(features) = frontend.push(&mut &block[..]) else {
                    continue;
                };
                frames += 1;
                rows.remove(0);
                rows.push(quantize(&features));
                if frames % 4 != 0 {
                    continue;
                }
                model.input().copy_from_slice(rows.as_flattened());
                scores.push(model.run().into());
                let sum: u32 = scores[scores.len() - 3..].iter().sum();
                if frames > 100 && sum > 3 * u32::from(cutoff) {
                    start += (at + 1) * 160;
                    found.push((start, sum));
                    continue 'epoch;
                }
            }
            return found;
        }
    }

    fn found(detector: &mut Detector, samples: &[i16], block: usize) -> Vec<(usize, Detection)> {
        samples
            .chunks(block)
            .enumerate()
            .filter_map(|(at, part)| Some(((at + 1) * block, detector.push(part)?)))
            .collect()
    }

    #[test]
    fn a_stepped_model_is_judged_by_three_scores_after_the_warm_up() {
        let samples = noise(60);
        let mut counts = Vec::new();
        for cutoff in [0, 60, 100, 120, 128, 140, 160, 200, 254] {
            let expected = expected(&samples, cutoff);
            let got: Vec<_> = found(&mut stepped(cutoff, None), &samples, 160)
                .into_iter()
                .map(|(at, detection)| {
                    assert_eq!(detection.cutoff, cutoff);
                    (at, detection.probability)
                })
                .collect();
            assert_eq!(got, expected, "{cutoff}");
            counts.push(got.len());
        }
        assert_eq!(counts[0], 60 * 16_000 / (106 * 160));
        assert_eq!(counts.last(), Some(&0));
        assert!(
            counts.iter().any(|&count| count > 1 && count < counts[0]),
            "{counts:?}"
        );
    }

    #[test]
    fn armed_sound_is_counted_to_the_sample() {
        const WARM: u64 = 480 + 99 * 160;
        let samples = noise(20);
        for cutoff in [0, 90, 120, 254] {
            let mut each = stepped(cutoff, None);
            let hit = samples
                .iter()
                .position(|&sample| each.push(&[sample]).is_some());
            let heard = hit.map_or(samples.len(), |at| at + 1) as u64;
            assert_eq!(hit.is_none(), cutoff == 254);
            assert_eq!(each.take_armed(), heard - WARM);
            assert_eq!(each.take_armed(), 0);
            for block in [7, 159, 160, 161, 319, 320, 16_321, samples.len()] {
                let mut detector = stepped(cutoff, None);
                let found = samples
                    .chunks(block)
                    .any(|part| detector.push(part).is_some());
                assert_eq!(found, hit.is_some());
                assert_eq!(detector.take_armed(), heard - WARM, "{cutoff} {block}");
            }
        }
        let mut detector = stepped(254, None);
        detector.push(&samples[..WARM as usize]);
        assert_eq!(detector.take_armed(), 0);
        detector.push(&samples[..1]);
        detector.reset();
        assert_eq!(detector.take_armed(), 1);
        detector.push(&samples[..WARM as usize]);
        assert_eq!(detector.take_armed(), 0);
    }

    #[test]
    fn a_reset_stepped_detector_equals_a_new_one() {
        let samples = noise(20);
        let mut used = stepped(100, Some(90));
        for cut in [1, 777, 16_000, 17_123, 40_007] {
            used.pair(true);
            used.push(&samples[..cut]);
            used.reset();
            let new = found(&mut stepped(100, Some(90)), &samples, 160);
            assert_eq!(found(&mut used, &samples, 160), new, "{cut}");
            used.reset();
            assert_eq!(used.peak(), 0);
        }
    }

    #[test]
    fn the_paired_cutoff_counts_only_while_it_is_asked_for() {
        let samples = noise(60);
        let spread: Vec<_> = (100..200)
            .map(|cutoff| expected(&samples, cutoff).len())
            .collect();
        let at = spread
            .windows(2)
            .position(|pair| pair[0] != pair[1])
            .unwrap();
        let (paired, cutoff) = (100 + at as u8, 101 + at as u8);
        let mut detector = stepped(cutoff, Some(paired));
        let (low, high) = (expected(&samples, paired), expected(&samples, cutoff));
        assert_ne!(low, high);
        let places = |found: Vec<(usize, Detection)>, cutoff| -> Vec<(usize, u8)> {
            found
                .into_iter()
                .map(|(at, detection)| {
                    assert_eq!(detection.cutoff, cutoff);
                    (at, detection.probability)
                })
                .collect()
        };
        assert_eq!(places(found(&mut detector, &samples, 160), cutoff), high);
        detector.reset();
        let mut got = Vec::new();
        for (at, part) in samples.chunks(160).enumerate() {
            detector.pair(true);
            got.extend(detector.push(part).map(|found| ((at + 1) * 160, found)));
        }
        assert_eq!(places(got, paired), low);
        detector.reset();
        detector.pair(true);
        detector.pair(false);
        assert_eq!(places(found(&mut detector, &samples, 160), cutoff), high);
        let mut plain = stepped(cutoff, None);
        plain.pair(true);
        assert_eq!(places(found(&mut plain, &samples, 160), cutoff), high);
    }

    #[test]
    fn a_decision_is_sure_when_it_also_passes_the_ordinary_cutoff() {
        let samples = noise(60);
        let paired = 100;
        let sums = summed(&samples, paired);
        let mut seen = [0; 3];
        for &(_, sum) in &sums {
            let cutoff = (sum / 3) as u8;
            if cutoff < paired || seen[sum as usize % 3] > 0 {
                continue;
            }
            seen[sum as usize % 3] += 1;
            let mut detector = stepped(cutoff, Some(paired));
            let mut got = Vec::new();
            for (at, part) in samples.chunks(160).enumerate() {
                detector.pair(true);
                got.extend(detector.push(part).map(|found| ((at + 1) * 160, found)));
            }
            assert_eq!(got.len(), sums.len());
            for ((at, detection), (place, sum)) in got.into_iter().zip(&sums) {
                assert_eq!(at, *place);
                assert_eq!(detection.cutoff, paired);
                assert_eq!(
                    detection.sure,
                    *sum > 3 * u32::from(cutoff),
                    "{sum} {cutoff}"
                );
            }
            let plain = found(&mut stepped(cutoff, Some(paired)), &samples, 160);
            assert!(plain.iter().all(|(_, detection)| detection.sure));
        }
        assert_eq!(seen, [1; 3]);
    }

    #[test]
    fn a_paired_cutoff_above_the_cutoff_is_refused() {
        let mut detector = stepped(150, None);
        assert!(detector.allow_pairing(Some(151)).is_err());
        assert!(detector.allow_pairing(Some(150)).is_ok());
    }

    #[test]
    fn only_a_pinned_model_is_loaded() {
        for data in [&b""[..], b"TFL3", &[0; 4096]] {
            let error = Detector::load(data).err().unwrap();
            assert!(error.contains("pinned"), "{error}");
        }
        let error = Detector::load(&vec![0; MAX_MODEL + 1]).err().unwrap();
        assert!(error.contains("too large"), "{error}");
    }

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_complete_pin_is_accepted() {
        assert!(pin(None, None, None, None).is_none());
        let known = pin(
            Some(DIGEST),
            Some("okay_nabu_open"),
            Some("Okay Nabu"),
            Some("247"),
        )
        .unwrap();
        assert_eq!(known.sha256, DIGEST);
        assert_eq!(known.name, "okay_nabu_open");
        assert_eq!(known.phrase, "Okay Nabu");
        assert_eq!(known.cutoff, 247);
    }

    #[test]
    fn an_incomplete_or_malformed_pin_is_refused() {
        let good = [Some(DIGEST), Some("a"), Some("A"), Some("200")];
        let refused = |at: usize, value: Option<&'static str>| {
            let mut pins = good;
            pins[at] = value;
            std::panic::catch_unwind(|| pin(pins[0], pins[1], pins[2], pins[3])).is_err()
        };
        for at in 0..good.len() {
            assert!(refused(at, None), "missing {at}");
            assert!(refused(at, Some("")), "empty {at}");
        }
        for digest in [
            &DIGEST[1..],
            "0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(refused(0, Some(digest)), "{digest}");
        }
        for name in [
            "Okay",
            "1a",
            "_a",
            "a-b",
            "a/b",
            "abcdefghijklmnopqrstuvwxyz0123456",
        ] {
            assert!(refused(1, Some(name)), "{name}");
        }
        for phrase in [
            " A",
            "A ",
            "A\n",
            "A\"",
            "Á",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(refused(2, Some(phrase)), "{phrase}");
        }
        for cutoff in ["0", "127", "255", "256", "0200", "20x", "-20", "9999"] {
            assert!(refused(3, Some(cutoff)), "{cutoff}");
        }
    }

    #[test]
    fn a_paired_cutoff_needs_a_pin_and_is_below_its_cutoff() {
        let local = pin(Some(DIGEST), Some("a"), Some("A"), Some("200"));
        assert_eq!(pair(&None, None), None);
        assert_eq!(pair(&local, None), None);
        assert_eq!(pair(&local, Some("64")), Some(64));
        assert_eq!(pair(&local, Some("199")), Some(199));
        for refused in ["200", "201", "63", "", "20x"] {
            let result = std::panic::catch_unwind(|| pair(&local, Some(refused)));
            assert!(result.is_err(), "{refused}");
        }
        assert!(std::panic::catch_unwind(|| pair(&None, Some("150"))).is_err());
    }

    #[test]
    fn a_pin_adds_exactly_its_own_model() {
        assert_eq!(
            LOCAL.is_some(),
            option_env!("OPENDOT_WAKE_WORD_PIN_SHA256").is_some()
        );
        if let Some(local) = &LOCAL {
            assert!(KNOWN.iter().all(|known| known.sha256 != local.sha256));
        }
    }
}
