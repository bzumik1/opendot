use std::hint::black_box;

use sha2::{Digest, Sha256};

use crate::frontend::{CHANNELS, Frontend, quantize};
use crate::model::Model;

pub const MAX_MODEL: usize = 256 * 1024;
const WARM_UP: u32 = 100;
const WINDOW: usize = 5;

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

pub static STOP: Known = Known {
    name: "stop",
    phrase: "Stop",
    sha256: "b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146",
    cutoff: 127,
};

const NAME_LIMIT: usize = 32;
const PHRASE_LIMIT: usize = 40;

pub static LOCAL: Option<Known> = pin(
    option_env!("OPENDOT_WAKE_WORD_PIN_SHA256"),
    option_env!("OPENDOT_WAKE_WORD_PIN_NAME"),
    option_env!("OPENDOT_WAKE_WORD_PIN_PHRASE"),
    option_env!("OPENDOT_WAKE_WORD_PIN_CUTOFF"),
);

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
                cutoff: parse_cutoff(cutoff),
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

const fn parse_cutoff(text: &str) -> u8 {
    let bytes = text.as_bytes();
    assert!(
        !bytes.is_empty() && bytes.len() <= 3 && bytes[0] != b'0',
        "the wake word pin needs a cutoff from 128 to 254"
    );
    let mut value = 0;
    let mut i = 0;
    while i < bytes.len() {
        assert!(
            bytes[i].is_ascii_digit(),
            "the wake word pin needs a cutoff from 128 to 254"
        );
        value = value * 10 + (bytes[i] - b'0') as u16;
        i += 1;
    }
    assert!(
        value >= 128 && value <= 254,
        "the wake word pin needs a cutoff from 128 to 254"
    );
    value as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub probability: u8,
}

pub struct Detector {
    known: &'static Known,
    cutoff: u8,
    frontend: Frontend,
    model: Model,
    slots: usize,
    filled: usize,
    recent: [u8; WINDOW],
    last: usize,
    warm: u32,
    peak: u8,
}

impl Detector {
    pub fn load(data: &[u8]) -> Result<Detector, String> {
        let local = LOCAL.iter().filter(|local| local.sha256 != STOP.sha256);
        Detector::load_from(data, KNOWN.iter().chain(local))
    }

    pub fn load_stop(data: &[u8]) -> Result<Detector, String> {
        Detector::load_from(data, std::iter::once(&STOP))
    }

    #[cfg(feature = "evaluate")]
    pub fn evaluate(data: &[u8], known: &'static Known) -> Result<Detector, String> {
        Detector::load_from(data, std::iter::once(known))
    }

    fn load_from(
        data: &[u8],
        mut pinned: impl Iterator<Item = &'static Known>,
    ) -> Result<Detector, String> {
        if data.len() > MAX_MODEL {
            return Err("the model is too large".into());
        }
        let digest: String = Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let known = pinned
            .find(|known| known.sha256 == digest)
            .ok_or("the model is not one of the pinned ones")?;
        let mut model = Model::parse(data)?;
        let slots = model.input().len() / CHANNELS;
        Ok(Detector {
            known,
            cutoff: known.cutoff,
            frontend: Frontend::new(),
            model,
            slots,
            filled: 0,
            recent: [0; WINDOW],
            last: 0,
            warm: 0,
            peak: 0,
        })
    }

    pub fn known(&self) -> &'static Known {
        self.known
    }

    pub fn set_cutoff(&mut self, cutoff: u8) {
        self.cutoff = cutoff;
    }

    pub fn peak(&self) -> u8 {
        self.peak
    }

    pub fn memory(&self) -> usize {
        size_of::<Detector>() + self.model.memory()
    }

    pub fn reset(&mut self) {
        self.frontend.reset();
        self.model.reset();
        self.filled = 0;
        self.recent.fill(0);
        self.last = 0;
        self.warm = 0;
        self.peak = 0;
        black_box(&self.recent);
    }

    pub fn push(&mut self, mut samples: &[i16]) -> Option<Detection> {
        while !samples.is_empty() {
            let Some(complete) = self.step(&mut samples) else {
                continue;
            };
            if self.recent[self.last] < self.cutoff {
                self.warm = (self.warm + 1).min(WARM_UP);
            }
            if complete && self.warm == WARM_UP {
                let sum = self.sum();
                let probability = (sum / WINDOW as u32) as u8;
                self.peak = self.peak.max(probability);
                if sum > u32::from(self.cutoff) * WINDOW as u32 {
                    self.reset();
                    return Some(Detection { probability });
                }
            }
        }
        None
    }

    pub fn reaches(&mut self, mut samples: &[i16], cutoff: u8) -> bool {
        let mut reached = false;
        while !samples.is_empty() {
            if self.step(&mut samples) == Some(true) {
                reached |= self.sum() >= u32::from(cutoff) * WINDOW as u32;
            }
        }
        reached
    }

    fn step(&mut self, samples: &mut &[i16]) -> Option<bool> {
        let features = self.frontend.push(samples)?;
        let at = self.filled * CHANNELS;
        self.model.input()[at..at + CHANNELS].copy_from_slice(&quantize(&features));
        self.filled += 1;
        let complete = self.filled == self.slots;
        if complete {
            self.filled = 0;
            self.last = (self.last + 1) % WINDOW;
            self.recent[self.last] = self.model.run();
        }
        Some(complete)
    }

    fn sum(&self) -> u32 {
        self.recent.iter().map(|&value| u32::from(value)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pinned_model_is_loaded() {
        for data in [&b""[..], b"TFL3", &[0; 4096]] {
            let error = Detector::load(data).err().unwrap();
            assert!(error.contains("pinned"), "{error}");
        }
        let error = Detector::load(&vec![0; MAX_MODEL + 1]).err().unwrap();
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn the_stop_model_is_no_wake_word() {
        assert!(KNOWN.iter().all(|known| known.sha256 != STOP.sha256));
        assert!(is_digest(STOP.sha256));
        let error = Detector::load_stop(&[0; 4096]).err().unwrap();
        assert!(error.contains("pinned"), "{error}");
    }

    #[test]
    #[ignore = "needs OPENDOT_STOP_WORD_MODEL"]
    fn each_pin_refuses_the_others_model() {
        let path = std::env::var_os("OPENDOT_STOP_WORD_MODEL").unwrap();
        let data = std::fs::read(path).unwrap();
        assert!(Detector::load(&data).is_err());
        assert_eq!(Detector::load_stop(&data).unwrap().known().name, "stop");
        let wake = std::env::var_os("OPENDOT_WAKE_WORD_MODEL");
        if let Some(path) = wake {
            assert!(Detector::load_stop(&std::fs::read(path).unwrap()).is_err());
        }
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
