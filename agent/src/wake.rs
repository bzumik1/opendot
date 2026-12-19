use crate::voice::Voice;
use std::sync::Arc;
use voice_input::pcm;
use wake_word::Detector;

const CHUNK: usize = 160;

pub struct Listener {
    voice: Arc<Voice>,
    detector: Detector,
    delay: usize,
    heard: Option<Heard>,
}

struct Heard {
    epoch: u64,
    since_ns: u64,
    skip: Option<usize>,
}

impl Listener {
    pub fn new(voice: Arc<Voice>, detector: Detector, delay: usize) -> Self {
        Self {
            voice,
            detector,
            delay,
            heard: None,
        }
    }

    pub fn phrase(&self) -> &'static str {
        self.detector.known().phrase
    }

    #[cfg(test)]
    pub fn is_listening(&self) -> bool {
        self.heard.is_some()
    }

    pub fn clear(&mut self) {
        if self.heard.take().is_some() {
            self.detector.reset();
        }
    }

    pub fn hear(&mut self, samples: &[f32], captured_ns: u64, now_ns: u64) -> bool {
        let Some(epoch) = self.voice.listening() else {
            self.clear();
            return false;
        };
        if self.heard.as_ref().is_some_and(|h| h.epoch != epoch) {
            self.clear();
        }
        let heard = self.heard.get_or_insert(Heard {
            epoch,
            since_ns: now_ns,
            skip: None,
        });
        let Some(skip) = &mut heard.skip else {
            if captured_ns > heard.since_ns {
                heard.skip = Some(self.delay);
            }
            return false;
        };
        let skipped = (*skip).min(samples.len());
        *skip -= skipped;
        let mut chunk = [0i16; CHUNK];
        let mut detection = None;
        for part in samples[skipped..].chunks(CHUNK) {
            for (out, sample) in chunk.iter_mut().zip(part) {
                *out = pcm(*sample);
            }
            detection = self.detector.push(&chunk[..part.len()]);
            if detection.is_some() {
                break;
            }
        }
        chunk.fill(0);
        std::hint::black_box(&chunk);
        let Some(detection) = detection else {
            return false;
        };
        self.clear();
        let phrase = self.phrase();
        let started = self.voice.wake(epoch, phrase);
        let result = match &started {
            Ok(()) => "started".into(),
            Err(reason) => format!("refused, {reason}"),
        };
        eprintln!(
            "wake: heard {phrase:?}, probability {} of 255, {result}",
            detection.probability
        );
        started.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        proto::Message,
        voice::{Link, Mute, SUBSCRIBE_REQUEST},
    };
    use std::{env, fs, mem::take};

    const LEAD: usize = 32_000;
    const DELAY: usize = 5642;

    fn file(variable: &str) -> Vec<u8> {
        fs::read(env::var_os(variable).expect(variable)).unwrap()
    }

    fn subscribe(link: &Link) {
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
    }

    struct Rig<'a> {
        voice: &'a Arc<Voice>,
        link: Option<Link<'a>>,
        listener: Listener,
        now_ns: u64,
    }

    impl Rig<'_> {
        fn hear(&mut self, samples: &[f32]) -> u32 {
            let mut starts = 0;
            for block in samples.chunks(CHUNK) {
                self.now_ns += 10_000_000;
                starts += u32::from(self.listener.hear(block, self.now_ns, self.now_ns));
            }
            starts
        }
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn a_word_is_heard_once_and_only_without_an_interruption() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        let word: Vec<f32> = file("OPENDOT_WAKE_WORD_SPEECH")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0)
            .collect();
        let silence = vec![0.0; LEAD];
        let half = word.len() / 2 / CHUNK * CHUNK;
        type Event = fn(&mut Rig);
        let events: [(&str, u32, Event); 7] = [
            ("none", 1, |_| {}),
            ("the input closed", 0, |rig| rig.listener.clear()),
            ("muted", 0, |rig| {
                rig.voice.set_mute(Mute::On);
                rig.voice.set_mute(Mute::Off);
            }),
            ("unknown", 0, |rig| {
                rig.voice.set_mute(Mute::Unknown);
                rig.voice.set_mute(Mute::Off);
            }),
            ("another client", 0, |rig| {
                drop(take(&mut rig.link));
                let link = rig.voice.attach().unwrap();
                subscribe(&link);
                rig.link = Some(link);
            }),
            ("no client", 0, |rig| drop(take(&mut rig.link))),
            ("a run", 0, |rig| {
                rig.voice.start(1).unwrap();
                rig.voice.stop();
            }),
        ];
        for (name, expected, event) in events {
            let voice = Arc::new(Voice::synthetic());
            voice.set_mute(Mute::Off);
            let link = voice.attach().unwrap();
            subscribe(&link);
            let detector = Detector::load(&model).unwrap();
            let mut rig = Rig {
                voice: &voice,
                link: Some(link),
                listener: Listener::new(Arc::clone(&voice), detector, DELAY),
                now_ns: 0,
            };
            assert_eq!(rig.hear(&silence), 0);
            assert_eq!(rig.hear(&word[..half]), 0, "{name}");
            let before = voice.status().run;
            event(&mut rig);
            let started = rig.hear(&word[half..]) + rig.hear(&silence);
            assert_eq!(started, expected, "{name}");
            if expected == 1 {
                assert_eq!(voice.status().run, before + 1);
                voice.stop();
                assert_eq!(rig.hear(&silence) + rig.hear(&silence), 0);
                assert_eq!(rig.hear(&word) + rig.hear(&silence), 1);
            }
        }
    }
}
