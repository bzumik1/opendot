use crate::{
    tap_voice::TapSource,
    voice::{Attention, FRAME_SAMPLES, MAX_FRAMES, Opening, SAMPLE_RATE, Voice, WakeAudio},
};
use std::sync::Arc;
use voice_input::{Tap, pcm};
use wake_word::Detector;

const CHUNK: usize = 160;
const RUN_SAMPLES: usize = MAX_FRAMES as usize * FRAME_SAMPLES;
const PAIRED_SAMPLES: usize = SAMPLE_RATE * 1400 / 1000;

pub struct Listener {
    voice: Arc<Voice>,
    detector: Detector,
    tap: Tap,
    heard: Option<Heard>,
    #[cfg(all(test, feature = "simulated-voice-input"))]
    pub(crate) trace: Option<Vec<i16>>,
    #[cfg(all(test, feature = "simulated-voice-input"))]
    pub(crate) counted: Vec<u64>,
}

struct Heard {
    epoch: u64,
    since_ns: u64,
    skip: Option<usize>,
}

impl Heard {
    fn begin(epoch: u64, now: impl FnOnce() -> u64) -> Self {
        Self {
            epoch,
            since_ns: now(),
            skip: None,
        }
    }

    fn drop_leading(&mut self, tap: &Tap, samples: usize, end_ns: u64) -> usize {
        let Some(skip) = &mut self.skip else {
            if end_ns > self.since_ns {
                let since = tap.skipped_samples_since(end_ns - self.since_ns);
                self.skip = Some(tap.skipped_samples().max(since));
            }
            return samples;
        };
        let skipped = (*skip).min(samples);
        *skip -= skipped;
        skipped
    }
}

impl Listener {
    pub fn new(voice: Arc<Voice>, detector: Detector, tap: Tap) -> Self {
        tap.keep_history(voice.wake_history());
        let history = tap.clone();
        voice.on_forget(move || history.forget());
        Self {
            voice,
            detector,
            tap,
            heard: None,
            #[cfg(all(test, feature = "simulated-voice-input"))]
            trace: None,
            #[cfg(all(test, feature = "simulated-voice-input"))]
            counted: Vec::new(),
        }
    }

    pub fn phrase(&self) -> &'static str {
        self.detector.known().phrase
    }

    #[cfg(all(test, feature = "simulated-voice-input"))]
    pub fn is_listening(&self) -> bool {
        self.heard.is_some()
    }

    #[cfg(any(
        feature = "simulated-voice-input",
        all(feature = "satellite", opendot_ul9)
    ))]
    pub fn into_detector(mut self) -> Detector {
        self.clear();
        self.detector.reset();
        self.detector
    }

    pub fn clear(&mut self) {
        if self.heard.take().is_some() {
            let armed = self.detector.take_armed();
            #[cfg(all(test, feature = "simulated-voice-input"))]
            self.counted.push(armed);
            let armed = armed * 1000 / SAMPLE_RATE as u64;
            eprintln!("wake: not listening, armed for {armed} ms");
            self.detector.reset();
            self.tap.forget();
        }
    }

    pub fn hear(&mut self, samples: &[f32], end_ns: u64, now: impl FnOnce() -> u64) -> bool {
        let Some(Attention {
            epoch,
            audio,
            paired,
        }) = self.voice.attention()
        else {
            self.clear();
            return false;
        };
        if self.heard.as_ref().is_some_and(|h| h.epoch != epoch) {
            self.clear();
        }
        let heard = self.heard.get_or_insert_with(|| {
            eprintln!("wake: listening");
            Heard::begin(epoch, now)
        });
        let skipped = heard.drop_leading(&self.tap, samples.len(), end_ns);
        let samples = &samples[skipped..];
        let kept = if audio {
            let Some(kept) = self.voice.retain(epoch, || self.tap.remember(samples)) else {
                self.clear();
                return false;
            };
            kept
        } else {
            0
        };
        self.detector
            .pair(paired.is_some() && kept.saturating_sub(samples.len()) >= PAIRED_SAMPLES);
        let mut chunk = [0i16; CHUNK];
        let mut detection = None;
        let mut after = samples.len();
        for part in samples.chunks(CHUNK) {
            after -= part.len();
            for (out, sample) in chunk.iter_mut().zip(part) {
                *out = pcm(*sample);
            }
            #[cfg(all(test, feature = "simulated-voice-input"))]
            if let Some(trace) = &mut self.trace {
                trace.extend_from_slice(&chunk[..part.len()]);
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
        let phrase = self.phrase();
        let paired = paired.filter(|_| !detection.sure);
        let started = self.voice.wake_with(epoch, phrase, paired, || {
            let (session, wake) = self.tap.start_with_history(RUN_SAMPLES, after)?;
            Some(Opening {
                source: Box::new(TapSource(session)),
                audio: WakeAudio {
                    bytes: (wake * size_of::<i16>()) as u32,
                    probability: detection.probability,
                    cutoff: detection.cutoff,
                },
            })
        });
        self.clear();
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

#[cfg(all(test, feature = "simulated-voice-input"))]
#[path = "../../wake-word/tests/synthetic/mod.rs"]
mod synthetic;

#[cfg(all(test, feature = "simulated-voice-input"))]
mod tests {
    use super::synthetic::{encode, steps};
    use super::*;
    use crate::voice::AudioSource;
    use crate::{
        api::tests::NoiseClient,
        proto::{Fields, Message, Value},
        voice::{
            Link, Mute, SUBSCRIBE_REQUEST, WakeWord,
            tests::{audio, connect, serve, subscribe as ask, timing, wait_phase},
        },
    };
    use micprobe::{
        decimate::VOICE_TAPS,
        frame::{UL9_RATE, VOICE_RATE},
    };
    use sha2::{Digest, Sha256};
    use std::{
        env, fs,
        mem::take,
        sync::atomic::{AtomicU64, Ordering},
    };
    use voice_input::{
        Input,
        simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, policy},
    };
    use wake_word::Known;

    const LEAD: usize = 32_000;
    const FACTOR: usize = (UL9_RATE / VOICE_RATE) as usize;
    const BASE_NS: u64 = 1_000_000_000_000;

    fn tap() -> Tap {
        let microphones = Microphones::new(Arc::new(|| START_NS), 1);
        let (_, tap) = Input::ul9(
            microphones.switch(),
            POLARITY,
            0,
            policy(SYNTHETIC_LATENCY_MS),
            Arc::new(|| START_NS),
        )
        .unwrap();
        tap
    }

    fn ns(frames: i64, rate: f64) -> u64 {
        BASE_NS
            .checked_add_signed((frames as f64 / rate * 1e9) as i64)
            .unwrap()
    }

    struct Crossing {
        elapsed_ns: u64,
        first_frame: i64,
        dropped_after: usize,
    }

    fn cross(tap: &Tap, samples: usize, offset: i64, error: i64, ppm: i32) -> Crossing {
        let rate = f64::from(UL9_RATE) * (1.0 + f64::from(ppm) / 1e6);
        let held = (policy(SYNTHETIC_LATENCY_MS).retention() + VOICE_TAPS - 1) as i64;
        let block = (samples * FACTOR) as i64;
        let mut heard = Heard::begin(1, || BASE_NS);
        let mut end = offset - 3 * block;
        let mut crossed = None;
        let mut dropped_after = 0;
        for _ in 0..1_000_000 {
            end += block;
            let dropped = heard.drop_leading(tap, samples, ns(end + error, rate));
            if heard.skip.is_none() {
                assert_eq!(dropped, samples);
                continue;
            }
            let Some(elapsed_ns) = crossed else {
                crossed = Some(ns(end + error, rate) - BASE_NS);
                assert_eq!(dropped, samples);
                continue;
            };
            dropped_after += dropped;
            if dropped < samples {
                return Crossing {
                    elapsed_ns,
                    first_frame: end - held - ((samples - 1 - dropped) * FACTOR) as i64,
                    dropped_after,
                };
            }
        }
        panic!("nothing was ever passed on");
    }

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
                let now_ns = self.now_ns;
                starts += u32::from(self.listener.hear(block, now_ns, || now_ns));
            }
            starts
        }
    }

    #[test]
    fn the_start_is_never_before_the_listening_and_never_under_the_delay() {
        let tap = tap();
        let error = policy(SYNTHETIC_LATENCY_MS).max_sync_error as i64;
        let delay = tap.skipped_samples();
        for ppm in [-500, 0, 500] {
            for samples in [1, 2, 7, 16, 160, 480, 1600] {
                let block = (samples * FACTOR) as i64;
                let offsets = [
                    -error,
                    -1,
                    0,
                    1,
                    error / 2,
                    error,
                    error + 1,
                    block / 2,
                    block,
                    2 * block + 1,
                    40_000,
                    96_000,
                    1_000_000,
                ];
                for offset in offsets {
                    for fault in [-error, 0, error] {
                        let crossing = cross(&tap, samples, offset, fault, ppm);
                        let what = format!("{ppm} {samples} {offset} {fault}");
                        assert!(crossing.first_frame >= 0, "{what}");
                        assert_eq!(
                            crossing.dropped_after,
                            delay.max(tap.skipped_samples_since(crossing.elapsed_ns)),
                            "{what}"
                        );
                        assert!(crossing.dropped_after >= delay, "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_long_crossing_keeps_the_whole_delay() {
        let tap = tap();
        let delay = tap.skipped_samples();
        assert!(tap.skipped_samples_since(10_000_000) < delay);
        assert_eq!(tap.skipped_samples_since(u64::MAX), 0);
        for elapsed_ns in [
            6_000_000,
            10_000_000,
            350_000_000,
            1_000_000_000,
            60_000_000_000,
            u64::MAX / 2,
        ] {
            for first in [1, 160, 100_000] {
                let mut heard = Heard::begin(1, || BASE_NS);
                assert_eq!(heard.drop_leading(&tap, first, BASE_NS + elapsed_ns), first);
                let mut dropped = 0;
                while dropped < delay {
                    let step = (delay - dropped).min(37);
                    assert_eq!(heard.drop_leading(&tap, 37, BASE_NS + elapsed_ns), step);
                    dropped += step;
                }
                assert_eq!(heard.drop_leading(&tap, 37, BASE_NS + elapsed_ns), 0);
            }
        }
    }

    #[test]
    fn a_short_crossing_adds_the_clock_error() {
        let tap = tap();
        let delay = tap.skipped_samples();
        let mut heard = Heard::begin(1, || BASE_NS);
        assert_eq!(heard.drop_leading(&tap, 4, BASE_NS), 4);
        assert_eq!(heard.skip, None);
        assert_eq!(heard.drop_leading(&tap, 4, BASE_NS - 1), 4);
        assert_eq!(heard.skip, None);
        assert_eq!(heard.drop_leading(&tap, 4, BASE_NS + 1), 4);
        let skip = heard.skip.unwrap();
        assert!(skip > delay, "{skip} {delay}");
        assert_eq!(skip, tap.skipped_samples_since(1));
    }

    #[test]
    fn the_clock_is_read_once_when_a_history_begins() {
        let reads = std::cell::Cell::new(0);
        let heard = Heard::begin(7, || {
            reads.set(reads.get() + 1);
            BASE_NS
        });
        assert_eq!((reads.get(), heard.epoch, heard.since_ns), (1, 7, BASE_NS));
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
                listener: Listener::new(Arc::clone(&voice), detector, tap()),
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

    const HISTORY: usize = 24_000;
    const RUN_REQUEST: u32 = 90;
    const RUN_RESPONSE: u16 = 91;
    const AUDIO: u32 = 106;

    struct Told {
        voice: Arc<Voice>,
        addr: std::net::SocketAddr,
        client: Option<NoiseClient>,
        listener: Listener,
        microphones: Microphones,
        input: Input<voice_input::simulation::Switch>,
        now: Arc<AtomicU64>,
        frames: u64,
        open: bool,
        fed: Vec<i16>,
    }

    impl Told {
        fn new(model: &[u8], flags: u64, frames: u64) -> Self {
            let detector = Detector::load(model).unwrap();
            let mut told = Self::with(detector, HISTORY, flags, frames);
            assert!(!told.hear(LEAD));
            told
        }

        fn with(detector: Detector, history: usize, flags: u64, frames: u64) -> Self {
            let (voice, addr) = serve(timing());
            assert!(voice.offer_wake_word(WakeWord {
                id: "okay_nabu",
                phrase: detector.known().phrase,
                history,
                light: false,
            }));
            let mut client = connect(addr);
            ask(&mut client, flags);
            let now = Arc::new(AtomicU64::new(START_NS));
            let clock = {
                let now = Arc::clone(&now);
                Arc::new(move || now.load(Ordering::SeqCst))
            };
            let microphones = Microphones::new(clock.clone(), 1);
            let (input, tap) = Input::ul9(
                microphones.switch(),
                POLARITY,
                0,
                policy(SYNTHETIC_LATENCY_MS),
                clock,
            )
            .unwrap();
            let mut told = Self {
                listener: Listener::new(Arc::clone(&voice), detector, tap),
                voice,
                addr,
                client: Some(client),
                microphones,
                input,
                now,
                frames,
                open: false,
                fed: Vec::new(),
            };
            told.settle(true);
            told
        }

        fn period(&mut self) -> bool {
            let (channels, captured) = self.microphones.block_of(self.frames);
            let due = self.microphones.timebase().ns(self.microphones.frame());
            self.now.store(due, Ordering::SeqCst);
            let block = micprobe::frame::Capture {
                rate: UL9_RATE,
                channels,
            };
            let end_ns = captured.mono_ns - captured.uncertainty_ns;
            let (listener, fed) = (&mut self.listener, &mut self.fed);
            let mut started = false;
            let state = self
                .input
                .period_with(&block.to_s32le(), captured, |samples| {
                    fed.extend(samples.iter().map(|s| pcm(*s)));
                    started = listener.hear(samples, end_ns, || due);
                });
            let open = state == voice_input::State::Open;
            if open != self.open {
                self.open = open;
                self.voice.set_mute(if open { Mute::Off } else { Mute::On });
            }
            if !open {
                self.listener.clear();
            }
            started
        }

        fn settle(&mut self, open: bool) {
            for _ in 0..1_000_000 {
                if self.open == open {
                    return;
                }
                assert!(!self.period());
            }
            panic!("the input never changed to open {open}");
        }

        fn hear(&mut self, samples: usize) -> bool {
            let end = self.fed.len() + samples;
            while self.fed.len() < end {
                if self.period() {
                    return true;
                }
            }
            false
        }

        fn word(&mut self) {
            self.microphones.say(spoken().into());
            assert!(self.hear(LEAD));
        }

        fn sent(&mut self) -> (usize, Vec<i16>) {
            let live = self.fed.len() + 8_000;
            while self.fed.len() < live {
                assert!(!self.period());
            }
            let client = self.client.as_mut().unwrap();
            let request = client.expect(RUN_REQUEST);
            let told = Fields::new(&request)
                .find_map(|field| match field.unwrap() {
                    (7, Value::Varint(bytes)) => Some(bytes as usize / 2),
                    _ => None,
                })
                .unwrap_or(0);
            client.send(RUN_RESPONSE, &[]);
            let mut samples = Vec::new();
            while samples.len() < told + 4_000 {
                let frame = audio(&client.expect(AUDIO)).unwrap();
                samples.extend(
                    frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|s| i16::from_le_bytes(*s)),
                );
            }
            (told, samples)
        }
    }

    fn spoken() -> Vec<i16> {
        file("OPENDOT_WAKE_WORD_SPEECH")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| (f32::from(i16::from_le_bytes(*s)) * 1.5) as i16)
            .collect()
    }

    fn place(fed: &[i16], sent: &[i16]) -> Option<usize> {
        fed.windows(sent.len()).position(|part| part == sent)
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn the_wake_audio_is_exactly_what_was_heard_around_the_decision() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        for frames in [480, 291, 1920, 4800] {
            let mut told = Told::new(&model, 1 | 8, frames);
            told.listener.trace = Some(Vec::new());
            told.word();
            let begins = told.fed.len() - HISTORY;
            let trace = told.listener.trace.take().unwrap();
            let decided = trace.len() - 4_000;
            let decided = place(&told.fed, &trace[decided..]).unwrap() + 4_000;
            let (length, sent) = told.sent();
            assert_eq!(length, decided - begins, "{frames}");
            assert_eq!(place(&told.fed, &sent), Some(begins), "{frames}");
        }
        let told = Told::new(&model, 1 | 8, 480);
        let (session, length) = told
            .listener
            .tap
            .start_with_history(RUN_SAMPLES, 0)
            .unwrap();
        assert_eq!(length, HISTORY);
        let queued = TapSource(session).queued() as usize;
        assert_eq!(queued, HISTORY / FRAME_SAMPLES);
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn nothing_from_before_an_interruption_is_in_the_wake_audio() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        type Event = fn(&mut Told);
        let events: [(&str, Event); 9] = [
            ("the switch", |told| {
                told.microphones.press(0);
                told.settle(false);
                told.microphones.release(4_800);
                told.settle(true);
            }),
            ("muted", |told| {
                told.voice.set_mute(Mute::On);
                told.voice.set_mute(Mute::Off);
            }),
            ("unknown", |told| {
                told.voice.set_mute(Mute::Unknown);
                told.voice.set_mute(Mute::Off);
            }),
            ("lost frames", |told| {
                told.input.xrun();
                told.open = false;
                told.listener.clear();
                told.settle(true);
            }),
            ("another client", |told| {
                drop(told.client.take());
                while told.voice.attention().is_some() {
                    std::thread::yield_now();
                }
                let mut client = connect(told.addr);
                ask(&mut client, 1 | 8);
                told.client = Some(client);
            }),
            ("another client for a moment", |told| {
                waits_for_a_moment(&told.voice, told.client.as_mut().unwrap());
            }),
            ("another client that is refused", |told| {
                waits_and_is_refused(&told.voice, told.client.as_mut().unwrap());
            }),
            ("asked anew", |told| {
                let client = told.client.as_mut().unwrap();
                ask(client, 1);
                ask(client, 1 | 8);
            }),
            ("a run", |told| {
                told.voice.start(1).unwrap();
                let client = told.client.as_mut().unwrap();
                client.expect(RUN_REQUEST);
                client.send(RUN_RESPONSE, &[]);
                client.expect(AUDIO);
                client.expect(AUDIO);
                client.send(92, &[8, 2]);
                wait_phase(&told.voice, "idle");
            }),
        ];
        for (name, event) in events {
            let detector = Detector::load(&model).unwrap();
            let mut told = Told::with(detector, 2 * HISTORY, 1 | 8, 480);
            assert!(!told.hear(LEAD));
            event(&mut told);
            told.listener.trace = Some(Vec::new());
            let before = told.fed.len();
            assert!(!told.hear(4_000), "{name}");
            told.word();
            let heard = told.listener.trace.take().unwrap().len();
            let (length, sent) = told.sent();
            assert!(heard < 2 * HISTORY, "{name} {heard}");
            assert_eq!(length, heard, "{name}");
            let at = place(&told.fed, &sent).unwrap();
            assert!(at >= before, "{name} {at} {before}");
        }
    }

    fn withdrawn(voice: &Voice, client: &mut NoiseClient, flags: u64) {
        let before = voice.attention();
        ask(client, flags);
        while voice.attention() == before {
            std::thread::yield_now();
        }
    }

    type Revoke = fn(&Voice, &mut NoiseClient);
    fn waits_for_a_moment(voice: &Voice, _: &mut NoiseClient) {
        let link = voice.attach().unwrap();
        subscribe(&link);
        assert!(voice.attention().is_none());
        drop(link);
        assert!(voice.attention().is_some());
    }

    fn waits_and_is_refused(voice: &Voice, client: &mut NoiseClient) {
        client.answers_pings = false;
        let link = voice.attach().unwrap();
        subscribe(&link);
        client.expect(7);
        client.send(8, &[]);
        while voice.attention().is_none() {
            std::thread::yield_now();
        }
        client.answers_pings = true;
    }

    const REVOKED: [(&str, Revoke); 8] = [
        ("muted", |voice, _| voice.set_mute(Mute::On)),
        ("muted for a moment", |voice, _| {
            voice.set_mute(Mute::On);
            voice.set_mute(Mute::Off);
        }),
        ("unknown", |voice, _| voice.set_mute(Mute::Unknown)),
        ("a run", |voice, _| voice.start(1).unwrap()),
        ("no longer asked", |voice, client| {
            withdrawn(voice, client, 1)
        }),
        ("no audio over the connection", |voice, client| {
            withdrawn(voice, client, 8);
        }),
        ("another client for a moment", waits_for_a_moment),
        ("another client that is refused", waits_and_is_refused),
    ];

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_revoked_history_is_wiped_without_another_block() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        for (name, revoke) in [("nothing", None)]
            .into_iter()
            .chain(REVOKED.map(|(name, revoke)| (name, Some(revoke))))
        {
            let mut told = Told::new(&model, 1 | 8, 480);
            if let Some(revoke) = revoke {
                revoke(&told.voice, told.client.as_mut().unwrap());
            }
            let kept = told.listener.tap.start_with_history(RUN_SAMPLES, 0);
            assert_eq!(kept.is_some(), revoke.is_none(), "{name}");
        }
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_cleared_listener_leaves_no_history() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        for clear in [false, true] {
            let mut told = Told::new(&model, 1 | 8, 480);
            let epoch = told.voice.attention().unwrap().epoch;
            if clear {
                told.listener.clear();
            }
            let kept = told.listener.tap.start_with_history(RUN_SAMPLES, 0);
            assert_eq!(kept.is_some(), !clear);
            assert_eq!(told.voice.attention().unwrap().epoch, epoch);
        }
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_block_whose_permission_ends_on_the_way_ends_the_listening() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        for (name, revoke) in [("nothing", None)]
            .into_iter()
            .chain(REVOKED.map(|(name, revoke)| (name, Some(revoke))))
        {
            let mut told = Told::new(&model, 1 | 8, 480);
            told.listener.clear();
            let (voice, client) = (&told.voice, told.client.as_mut().unwrap());
            let due = told.now.load(Ordering::SeqCst);
            let started = told.listener.hear(&[0.1; 480], due, || {
                if let Some(revoke) = revoke {
                    revoke(voice, client);
                }
                due
            });
            assert!(!started);
            assert_eq!(told.listener.is_listening(), revoke.is_none(), "{name}");
        }
    }

    fn eager(paired: u8) -> Detector {
        steps_with(254, paired)
    }

    fn steps_with(cutoff: u8, paired: u8) -> Detector {
        let data = encode(&[steps()]);
        let known = Box::leak(Box::new(Known {
            name: "steps",
            phrase: "Steps",
            sha256: Sha256::digest(&data)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
                .leak(),
            cutoff,
        }));
        Detector::evaluate_paired(&data, known, paired).unwrap()
    }

    #[test]
    fn the_paired_cutoff_needs_the_whole_history_and_a_client_that_checks() {
        for frames in [480, 1920] {
            let mut told = Told::with(eager(1), HISTORY, 1 | 8, frames);
            assert!(told.hear(LEAD));
            let client = told.client.as_mut().unwrap();
            let request = client.expect(RUN_REQUEST);
            let (mut length, mut cutoff) = (0, 0.0);
            for field in Fields::new(&request) {
                match field.unwrap() {
                    (7, Value::Varint(bytes)) => length = bytes as usize / 2,
                    (9, Value::Fixed32(bits)) => cutoff = f32::from_bits(bits),
                    _ => {}
                }
            }
            assert_eq!(cutoff, 1.0 / 255.0);
            let least = PAIRED_SAMPLES + CHUNK;
            assert!(
                (least..least + 12 * CHUNK + 2 * 640).contains(&length),
                "{length}"
            );
        }
        for (history, flags, hears) in [
            (HISTORY, 1, false),
            (HISTORY, 4, false),
            (22_400 + 80 - 1, 1 | 8, false),
            (22_400 + 80, 1 | 8, true),
        ] {
            let mut told = Told::with(eager(1), history, flags, 480);
            assert_eq!(told.hear(3 * LEAD), hears, "{history} {flags}");
        }
    }

    #[test]
    fn a_decision_below_the_ordinary_cutoff_starts_nothing_without_its_audio() {
        let mut told = Told::with(eager(1), HISTORY, 1 | 8, 480);
        let mut session = told.listener.tap.start(8 * LEAD).unwrap();
        for _ in 0..3 * LEAD / 2_000 {
            assert!(!told.hear(2_000));
            while let voice_input::Read::Samples = session.read(&mut [0; CHUNK]) {}
        }
        assert!(told.listener.tap.start(1).is_none());
        assert_eq!(told.voice.status().run, 0);
        drop(session);
        assert!(told.hear(3 * LEAD));
        assert_eq!(told.voice.status().run, 1);
    }

    #[test]
    fn a_decision_at_the_ordinary_cutoff_needs_no_audio() {
        let mut told = Told::with(steps_with(1, 1), HISTORY, 1 | 8, 480);
        let mut session = told.listener.tap.start(8 * LEAD).unwrap();
        assert!(told.voice.attention().unwrap().paired.is_some());
        let started = (0..3 * LEAD / 2_000).any(|_| {
            while let voice_input::Read::Samples = session.read(&mut [0; CHUNK]) {}
            told.hear(2_000)
        });
        assert!(started);
        assert_eq!(told.voice.status().run, 1);
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_model_that_runs_step_by_step_takes_no_paired_cutoff() {
        let data = file("OPENDOT_WAKE_WORD_MODEL");
        let known = Detector::load(&data).unwrap().known();
        for paired in [64, known.cutoff] {
            assert!(Detector::evaluate_paired(&data, known, paired).is_err());
        }
    }

    #[test]
    fn an_interruption_wipes_the_history_at_once() {
        let mut told = Told::with(eager(254), HISTORY, 1 | 8, 480);
        assert!(!told.hear(LEAD));
        assert_eq!(told.listener.tap.remember(&[]), HISTORY);
        told.voice.set_mute(Mute::On);
        assert_eq!(told.listener.tap.remember(&[]), 0);
    }

    #[test]
    fn only_sound_that_could_have_been_accepted_counts_as_armed() {
        let reference = |passed: &[i16], cutoff| {
            let mut detector = steps_with(cutoff, 64);
            let hit = passed.iter().any(|&one| detector.push(&[one]).is_some());
            (hit, detector.take_armed())
        };
        for frames in [480, 291, 477, 483, 957, 1920] {
            for cutoff in [100, 254] {
                let mut told = Told::with(steps_with(cutoff, 64), HISTORY, 1, frames);
                let mut hits = 0;
                for samples in [1_000, LEAD, 2 * LEAD, 5 * LEAD] {
                    told.voice.set_mute(Mute::On);
                    told.voice.set_mute(Mute::Off);
                    told.listener.clear();
                    told.listener.counted.clear();
                    told.listener.trace = Some(Vec::new());
                    let hit = told.hear(samples);
                    if samples == LEAD {
                        told.voice.set_mute(Mute::On);
                        assert!(!told.period());
                    } else {
                        told.listener.clear();
                    }
                    let passed = told.listener.trace.take().unwrap();
                    let (found, armed) = reference(&passed, cutoff);
                    assert_eq!(hit, found, "{frames} {cutoff} {samples}");
                    assert_eq!(told.listener.counted, [armed], "{frames} {samples}");
                    assert_eq!(armed > 0, samples > 16_000, "{frames} {samples}");
                    hits += u32::from(hit);
                    if hit {
                        break;
                    }
                }
                assert_eq!(hits > 0, cutoff == 100);
            }
        }
    }

    #[test]
    fn a_ringing_timer_suspends_the_paired_cutoff() {
        let mut told = Told::with(eager(1), HISTORY, 1 | 8, 480);
        let (timers, _) = crate::timers::tests::service(crate::timers::RING_LIMIT);
        assert!(told.voice.set_timers(Arc::clone(&timers)));
        let rang = crate::timers::tests::message(3, "a", "", 0, 0, false);
        timers.receive(crate::timers::decode(&rang).unwrap().unwrap());
        assert!(!told.hear(3 * LEAD));
        assert_eq!(told.listener.tap.remember(&[]), HISTORY);
        assert!(timers.describe().contains("1 ringing"));
        assert!(timers.dismiss(crate::timers::Dismissal::Action));
        assert!(told.hear(LEAD));
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn nothing_is_kept_for_a_client_that_did_not_ask() {
        let model = file("OPENDOT_WAKE_WORD_MODEL");
        for flags in [1, 4, 5] {
            let mut told = Told::new(&model, flags, 480);
            assert!(!told.hear(LEAD));
            assert!(
                told.listener
                    .tap
                    .start_with_history(RUN_SAMPLES, 0)
                    .is_none()
            );
            told.word();
            assert_eq!(told.sent().0, 0);
        }
    }
}
