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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub probability: u8,
}

pub struct Detector {
    known: &'static Known,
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
        if data.len() > MAX_MODEL {
            return Err("the wake word model is too large".into());
        }
        let digest: String = Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let known = KNOWN
            .iter()
            .find(|known| known.sha256 == digest)
            .ok_or("the wake word model is not one of the pinned ones")?;
        let mut model = Model::parse(data)?;
        let slots = model.input().len() / CHANNELS;
        Ok(Detector {
            known,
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
            let Some(features) = self.frontend.push(&mut samples) else {
                continue;
            };
            let at = self.filled * CHANNELS;
            self.model.input()[at..at + CHANNELS].copy_from_slice(&quantize(&features));
            self.filled += 1;
            let complete = self.filled == self.slots;
            if complete {
                self.filled = 0;
                self.last = (self.last + 1) % WINDOW;
                self.recent[self.last] = self.model.run();
            }
            if self.recent[self.last] < self.known.cutoff {
                self.warm = (self.warm + 1).min(WARM_UP);
            }
            if complete && self.warm == WARM_UP {
                let sum: u32 = self.recent.iter().map(|&value| u32::from(value)).sum();
                let probability = (sum / WINDOW as u32) as u8;
                self.peak = self.peak.max(probability);
                if sum > u32::from(self.known.cutoff) * WINDOW as u32 {
                    self.reset();
                    return Some(Detection { probability });
                }
            }
        }
        None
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
}
