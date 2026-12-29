use crate::{
    voice::{Counters, StopToken, Target, Voice},
    wake::Heard,
};
use std::{
    hint::black_box,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use voice_input::{State, Tap, pcm};
use wake_word::{Detector, STOP};

pub const RINGING_CUTOFF: u8 = 242;
pub const PLAYING_CUTOFF: u8 = 242;
#[cfg(feature = "announce")]
const VETO_CUTOFF: u8 = STOP.cutoff;

const CHUNK: usize = 160;
const SECOND: usize = 16_000;
const DEAF: usize = SECOND;
#[cfg_attr(not(feature = "announce"), allow(dead_code))]
const VETO: usize = 2 * SECOND;
const SPOKEN_BEFORE: Duration = Duration::from_millis(500);
const STALE: Duration = Duration::from_secs(2);
const SAMPLE_NS: u64 = 1_000_000_000 / SECOND as u64;
#[cfg(feature = "announce")]
const KNOWN_AFTER: usize = 2 * SECOND;
#[cfg(feature = "announce")]
const WRITTEN: Duration = Duration::from_secs(2);
#[cfg(feature = "announce")]
const CATCH_UP: u64 = 4;

pub trait Word: Send {
    fn hit(&mut self, samples: &[i16], cutoff: u8) -> bool;
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    fn reaches(&mut self, samples: &[i16], cutoff: u8) -> bool;
    fn reset(&mut self);
}

impl Word for Detector {
    fn hit(&mut self, samples: &[i16], cutoff: u8) -> bool {
        self.set_cutoff(cutoff);
        self.push(samples).is_some()
    }

    fn reaches(&mut self, samples: &[i16], cutoff: u8) -> bool {
        Detector::reaches(self, samples, cutoff)
    }

    fn reset(&mut self) {
        Detector::reset(self);
    }
}

pub trait Reading: Send {
    fn fresh(&self) -> bool;
    fn delay_samples(&self) -> usize;
    fn drop_leading(&self, heard: &mut Heard, samples: usize, end_ns: u64) -> usize;
}

impl Reading for Tap {
    fn fresh(&self) -> bool {
        Tap::fresh(self)
    }

    fn delay_samples(&self) -> usize {
        Tap::skipped_samples(self)
    }

    fn drop_leading(&self, heard: &mut Heard, samples: usize, end_ns: u64) -> usize {
        heard.drop_leading(self, samples, end_ns)
    }
}

#[cfg(feature = "announce")]
pub struct Output {
    pub word: Box<dyn Word>,
    pub reader: crate::pcm::reference::Reader,
    fed: usize,
}

#[cfg(feature = "announce")]
impl Output {
    pub fn new(word: Box<dyn Word>, reader: crate::pcm::reference::Reader) -> Self {
        Self {
            word,
            reader,
            fed: 0,
        }
    }
}

pub struct Parts {
    pub word: Box<dyn Word>,
    #[cfg(feature = "announce")]
    pub output: Option<Output>,
}

#[cfg(feature = "announce")]
pub fn prepare(path: &Path) -> Result<(Parts, crate::OutputTap), String> {
    use crate::pcm::reference::{Tapped, reference};
    let model = crate::tap_voice::read(path, wake_word::MAX_MODEL)?;
    let (writer, reader) = reference();
    let parts = Parts {
        word: Box::new(Detector::load_stop(&model)?),
        output: Some(Output::new(Box::new(Detector::load_stop(&model)?), reader)),
    };
    let tap: crate::OutputTap = Some(Box::new(move |sink| Box::new(Tapped::new(sink, writer))));
    Ok((parts, tap))
}

#[cfg(not(feature = "announce"))]
pub fn prepare(path: &Path) -> Result<(Parts, ()), String> {
    let model = crate::tap_voice::read(path, wake_word::MAX_MODEL)?;
    let word = Box::new(Detector::load_stop(&model)?);
    Ok((Parts { word }, ()))
}

struct Hit {
    token: StopToken,
    spoken: Instant,
}

pub struct Listener {
    voice: Arc<Voice>,
    parts: Parts,
    heard: Option<(StopToken, Heard)>,
    pending: Option<Hit>,
    deaf: usize,
    veto: usize,
    counters: Arc<Counters>,
}

impl Listener {
    pub fn new(voice: Arc<Voice>, parts: Parts) -> Self {
        let counters = Arc::new(Counters::default());
        voice.set_stop_counters(Arc::clone(&counters));
        Self {
            voice,
            parts,
            heard: None,
            pending: None,
            deaf: 0,
            veto: 0,
            counters,
        }
    }

    pub fn clear(&mut self) {
        if self.pending.take().is_some() {
            count(&self.counters.dropped);
        }
        self.forget();
    }

    fn forget(&mut self) {
        if self.heard.take().is_some() {
            self.parts.word.reset();
        }
    }

    pub fn hear(
        &mut self,
        reading: &dyn Reading,
        samples: &[f32],
        end_ns: u64,
        mut now: impl FnMut() -> u64,
    ) {
        self.clear_hit();
        self.veto = self.veto.saturating_sub(samples.len());
        let scored = self.hear_output(samples.len());
        let Some(token) = self.voice.with_stop_target(|token| token) else {
            self.forget();
            return;
        };
        if self.heard.as_ref().is_some_and(|(held, _)| *held != token) {
            self.forget();
        }
        let (_, heard) = self
            .heard
            .get_or_insert_with(|| (token, Heard::begin(0, &mut now)));
        let skipped = reading.drop_leading(heard, samples.len(), end_ns);
        let cutoff = match token.target {
            Target::Ringing => RINGING_CUTOFF,
            Target::Speech(_) | Target::Media(_) => PLAYING_CUTOFF,
        };
        let mut chunk = [0i16; CHUNK];
        let mut taken = skipped;
        for part in samples[skipped..].chunks(CHUNK) {
            taken += part.len();
            for (out, sample) in chunk.iter_mut().zip(part) {
                *out = pcm(*sample);
            }
            let word = &mut self.parts.word;
            let hit = self.voice.with_stop_target(|current| {
                (current == Some(token) && reading.fresh() && self.voice.unannounced())
                    .then(|| word.hit(&chunk[..part.len()], cutoff))
            });
            let deaf = self.deaf > 0;
            self.deaf = self.deaf.saturating_sub(part.len());
            match hit {
                None => {
                    self.forget();
                    break;
                }
                Some(true) if !deaf => {
                    let behind = samples.len() - taken + reading.delay_samples();
                    let captured = end_ns.checked_sub(behind as u64 * SAMPLE_NS);
                    self.judge(token, scored, captured, now());
                    break;
                }
                Some(_) => {}
            }
        }
        chunk.fill(0);
        black_box(&chunk);
    }

    fn clear_hit(&mut self) {
        if self.pending.take().is_some() {
            count(&self.counters.dropped);
        }
    }

    fn judge(&mut self, token: StopToken, scored: bool, captured: Option<u64>, clock: u64) {
        self.deaf = DEAF;
        if let Some((refused, why)) = self.refusal(token.target, scored) {
            count(refused);
            eprintln!(
                "stop word: heard for {}, refused, {why}",
                token.target.name()
            );
            return;
        }
        let age = captured
            .filter(|_| clock != 0 && clock != u64::MAX)
            .map(|captured| Duration::from_nanos(clock.saturating_sub(captured)));
        if age.is_some_and(|age| age > STALE) {
            count(&self.counters.outdated);
            eprintln!(
                "stop word: heard for {}, the word is too old",
                token.target.name()
            );
            return;
        }
        let Some(spoken) = age.and_then(|age| Instant::now().checked_sub(age + SPOKEN_BEFORE))
        else {
            count(&self.counters.dropped);
            eprintln!(
                "stop word: heard for {}, its time is unknown",
                token.target.name()
            );
            return;
        };
        self.pending = Some(Hit { token, spoken });
    }

    #[cfg(feature = "announce")]
    fn refusal(&self, target: Target, scored: bool) -> Option<(&AtomicU64, &'static str)> {
        let output = self.parts.output.as_ref()?;
        if target == Target::Ringing && !output.reader.played_within(WRITTEN) {
            return None;
        }
        if self.veto > 0 {
            Some((&self.counters.echo, "the output said it"))
        } else if output.reader.gapped() || output.fed < KNOWN_AFTER {
            Some((&self.counters.unknown, "the output is not yet known"))
        } else if !scored {
            Some((&self.counters.behind, "the output is not yet scored"))
        } else {
            None
        }
    }

    #[cfg(not(feature = "announce"))]
    fn refusal(&self, _: Target, _: bool) -> Option<(&AtomicU64, &'static str)> {
        None
    }

    #[cfg(feature = "announce")]
    fn hear_output(&mut self, samples: usize) -> bool {
        let Some(output) = &mut self.parts.output else {
            return true;
        };
        if output.reader.take_gap() {
            output.word.reset();
            output.fed = 0;
        }
        let budget = Duration::from_micros(samples as u64 * CATCH_UP * 1_000_000 / SECOND as u64);
        let (word, fed, veto) = (&mut output.word, &mut output.fed, &mut self.veto);
        output.reader.take(budget, |piece| {
            if word.reaches(piece, VETO_CUTOFF) {
                *veto = VETO;
            }
            *fed = fed.saturating_add(piece.len());
        })
    }

    #[cfg(not(feature = "announce"))]
    fn hear_output(&mut self, _: usize) -> bool {
        true
    }

    pub fn after(&mut self, state: State, reading: &dyn Reading) {
        if state == State::Open {
            self.act(reading);
        } else {
            self.clear();
        }
    }

    fn act(&mut self, reading: &dyn Reading) {
        let Some(hit) = self.pending.take() else {
            return;
        };
        let acted = self
            .voice
            .stop_word(hit.token, hit.spoken, &|| reading.fresh());
        let (counter, result) = if acted {
            (&self.counters.acted, "stopped")
        } else {
            (&self.counters.outdated, "nothing to stop any more")
        };
        count(counter);
        eprintln!("stop word: heard for {}, {result}", hit.token.target.name());
        self.forget();
    }
}

fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

#[cfg(all(test, feature = "announce", feature = "simulated-voice-input"))]
mod tests {
    use super::*;
    use crate::{
        pcm::{
            Format, Label, Sink,
            reference::{Tapped, Writer, reference},
        },
        speech::Sounding,
        voice::{Mute, stop_rig::Rig},
    };
    use std::sync::{Mutex, atomic::AtomicBool};

    const MARK: i16 = 12_345;
    const FAINT: i16 = 6_789;
    const FAINT_SCORE: u8 = 200;
    const WARM: usize = 2 * SECOND / CHUNK;

    #[derive(Default)]
    struct Heard10 {
        say: bool,
        steps: usize,
        scored: usize,
        resets: usize,
        cutoff: u8,
    }

    #[derive(Clone, Default)]
    struct Model(Arc<Mutex<Heard10>>);

    impl Word for Model {
        fn hit(&mut self, _: &[i16], cutoff: u8) -> bool {
            let mut state = self.0.lock().unwrap();
            state.steps += 1;
            state.cutoff = cutoff;
            std::mem::take(&mut state.say)
        }

        fn reaches(&mut self, samples: &[i16], cutoff: u8) -> bool {
            self.0.lock().unwrap().scored += 1;
            samples.contains(&MARK) || samples.contains(&FAINT) && cutoff <= FAINT_SCORE
        }

        fn reset(&mut self) {
            self.0.lock().unwrap().resets += 1;
        }
    }

    const END: u64 = 1 << 40;

    struct Input {
        fresh: Arc<AtomicBool>,
        muted_when_asked: Option<Arc<Voice>>,
        delay: usize,
    }

    impl Reading for Input {
        fn fresh(&self) -> bool {
            if let Some(voice) = &self.muted_when_asked {
                voice.announce_mute();
            }
            self.fresh.load(Ordering::SeqCst)
        }

        fn delay_samples(&self) -> usize {
            self.delay
        }

        fn drop_leading(&self, _: &mut Heard, _: usize, _: u64) -> usize {
            0
        }
    }

    struct Null;

    impl Sink for Null {
        fn begin(&mut self, _: Format) {}
        fn write(&mut self, _: &[u8], _: &AtomicBool) -> bool {
            true
        }
        fn drain(&mut self, _: &AtomicBool) -> bool {
            true
        }
    }

    struct Bench {
        rig: Rig,
        listener: Listener,
        model: Model,
        fresh: Arc<AtomicBool>,
        output: Tapped<Null>,
        delay: usize,
        late: Duration,
    }

    impl Bench {
        fn new() -> Self {
            let model = Model::default();
            Self::with(model.clone(), Box::new(model.clone()), Box::new(model))
        }

        fn with(model: Model, word: Box<dyn Word>, heard: Box<dyn Word>) -> Self {
            let rig = Rig::new();
            let (writer, reader): (Writer, _) = reference();
            let parts = Parts {
                word,
                output: Some(Output::new(heard, reader)),
            };
            let listener = Listener::new(Arc::clone(&rig.voice), parts);
            let mut output = Tapped::new(Null, writer);
            output.begin(Format {
                rate: 16_000,
                channels: 1,
            });
            Self {
                rig,
                listener,
                model,
                fresh: Arc::new(AtomicBool::new(true)),
                output,
                delay: 0,
                late: Duration::ZERO,
            }
        }

        fn output_reader(&self) -> &crate::pcm::reference::Reader {
            &self.listener.parts.output.as_ref().unwrap().reader
        }

        fn input(&self) -> Input {
            Input {
                fresh: Arc::clone(&self.fresh),
                muted_when_asked: None,
                delay: self.delay,
            }
        }

        fn deliver(&mut self, samples: usize) {
            let input = self.input();
            let clock = END + self.late.as_nanos() as u64;
            self.listener
                .hear(&input, &vec![0.0; samples], END, || clock);
            self.listener.after(State::Open, &input);
        }

        fn write(&mut self, value: i16, chunks: usize) {
            let pcm: Vec<u8> = std::iter::repeat_n(value.to_le_bytes(), CHUNK)
                .flatten()
                .collect();
            for _ in 0..chunks {
                self.output.write(&pcm, &AtomicBool::new(false));
            }
        }

        fn ring(&self, id: &str) {
            self.rig.ring(id);
            std::thread::sleep(SPOKEN_BEFORE + Duration::from_millis(10));
        }

        fn hear(&mut self, chunks: usize) {
            for _ in 0..chunks {
                self.deliver(CHUNK);
            }
        }

        fn play(&mut self, value: i16, chunks: usize) {
            for _ in 0..chunks {
                self.write(value, 1);
                self.hear(1);
            }
        }

        fn say(&mut self) {
            self.model.0.lock().unwrap().say = true;
            self.hear(1);
        }

        fn steps(&self) -> usize {
            self.model.0.lock().unwrap().steps
        }

        fn scored(&self) -> usize {
            self.model.0.lock().unwrap().scored
        }

        fn counts(&self) -> [u64; 6] {
            let c = &self.listener.counters;
            [
                &c.acted,
                &c.outdated,
                &c.dropped,
                &c.echo,
                &c.unknown,
                &c.behind,
            ]
            .map(|count| count.load(Ordering::Relaxed))
        }
    }

    #[test]
    fn without_a_target_the_model_is_never_run() {
        let mut bench = Bench::new();
        bench.say();
        bench.hear(1_000);
        assert_eq!(bench.steps(), 0);
        assert_eq!(bench.scored(), 0);
        bench.play(0, 3);
        let scored = bench.scored();
        assert!(scored > 0);
        bench.hear(1_000);
        assert_eq!(bench.scored(), scored);
        assert_eq!(bench.steps(), 0);
        bench.ring("a");
        bench.rig.voice.set_mute(Mute::On);
        bench.hear(50);
        assert_eq!(bench.steps(), 0);
    }

    #[test]
    fn a_word_ends_the_ring_only_while_the_input_stays_open_and_fresh() {
        let mut bench = Bench::new();
        bench.ring("a");
        bench.model.0.lock().unwrap().say = true;
        let input = bench.input();
        bench.listener.hear(&input, &[0.0; CHUNK], END, || END);
        bench.listener.after(State::Rearming, &input);
        assert!(bench.rig.rings());
        assert_eq!(bench.counts(), [0, 0, 1, 0, 0, 0]);
        bench.fresh.store(false, Ordering::SeqCst);
        let steps = bench.steps();
        bench.hear(DEAF / CHUNK);
        assert_eq!(bench.steps(), steps);
        bench.fresh.store(true, Ordering::SeqCst);
        bench.hear(DEAF / CHUNK);
        bench.say();
        assert!(!bench.rig.rings());
        assert_eq!(bench.counts(), [1, 0, 1, 0, 0, 0]);
        assert_eq!(bench.model.0.lock().unwrap().cutoff, RINGING_CUTOFF);
    }

    #[test]
    fn a_mute_announced_while_the_freshness_is_asked_keeps_the_model_still() {
        let mut bench = Bench::new();
        bench.ring("a");
        bench.hear(1);
        let steps = bench.steps();
        assert!(steps > 0);
        let mut input = bench.input();
        input.muted_when_asked = Some(Arc::clone(&bench.rig.voice));
        bench.listener.hear(&input, &[0.0; CHUNK], END, || END);
        assert_eq!(bench.steps(), steps);
        assert!(bench.rig.rings());
    }

    #[test]
    fn after_a_hit_the_listener_is_deaf_for_a_second() {
        let mut bench = Bench::new();
        bench.ring("a");
        bench.say();
        bench.ring("b");
        bench.say();
        assert!(bench.rig.rings());
        bench.hear(DEAF / CHUNK);
        bench.say();
        assert!(!bench.rig.rings());
        assert_eq!(bench.counts()[0], 2);
    }

    #[test]
    fn a_new_target_resets_the_model() {
        let mut bench = Bench::new();
        bench.rig.speaker.sound(Some(Sounding::Media(1)));
        bench.hear(3);
        let before = bench.model.0.lock().unwrap().resets;
        bench.rig.speaker.sound(Some(Sounding::Media(2)));
        bench.hear(1);
        assert_eq!(bench.model.0.lock().unwrap().resets, before + 1);
        assert_eq!(bench.model.0.lock().unwrap().cutoff, PLAYING_CUTOFF);
    }

    #[test]
    fn playing_is_stopped_only_once_the_output_is_known() {
        for (chunks, stopped) in [(1, false), (WARM - 2, false), (WARM, true)] {
            let mut bench = Bench::new();
            bench.rig.speaker.sound(Some(Sounding::Media(1)));
            bench.play(0, chunks);
            bench.write(0, 1);
            bench.say();
            assert_eq!(!bench.rig.speaker.calls().is_empty(), stopped, "{chunks}");
            assert_eq!(bench.counts()[4], u64::from(!stopped), "{chunks}");
        }
    }

    #[test]
    fn a_word_in_the_output_refuses_the_microphone_for_two_seconds() {
        let mut bench = Bench::new();
        bench.rig.speaker.sound(Some(Sounding::Speech(1)));
        bench.play(0, WARM);
        bench.play(MARK, 1);
        bench.play(0, VETO / CHUNK - 2);
        bench.say();
        assert!(bench.rig.speaker.calls().is_empty());
        assert_eq!(bench.counts()[3], 1);
        bench.play(0, DEAF / CHUNK);
        bench.say();
        assert_eq!(bench.rig.speaker.calls(), ["speech 1"]);
    }

    #[test]
    fn a_fainter_word_in_the_output_than_a_hit_needs_still_refuses_it() {
        const { assert!(VETO_CUTOFF <= FAINT_SCORE) };
        const { assert!(FAINT_SCORE < RINGING_CUTOFF && FAINT_SCORE < PLAYING_CUTOFF) };
        let mut bench = Bench::new();
        bench.rig.speaker.sound(Some(Sounding::Speech(1)));
        bench.play(0, WARM);
        bench.play(FAINT, 1);
        bench.say();
        assert!(bench.rig.speaker.calls().is_empty());
        assert_eq!(bench.counts()[3], 1);
    }

    #[test]
    fn unscored_output_and_a_gap_refuse_the_word() {
        let mut bench = Bench::new();
        bench.rig.speaker.sound(Some(Sounding::Media(1)));
        bench.play(0, WARM);
        bench.write(0, 100);
        bench.say();
        assert!(bench.rig.speaker.calls().is_empty());
        assert_eq!(bench.counts()[5], 1);
        bench.hear(DEAF / CHUNK);
        bench.write(0, 4_000);
        bench.say();
        assert!(bench.rig.speaker.calls().is_empty());
        assert_eq!(bench.counts()[4], 1);
        bench.hear(1_000);
        bench.play(0, WARM);
        bench.say();
        assert_eq!(bench.rig.speaker.calls(), ["media 1"]);
    }

    #[test]
    fn a_played_word_is_refused_at_every_offset_around_the_end_of_the_warm_up() {
        for offset in WARM - 100..=WARM + 100 {
            for lag in [0, 1, 20, VETO / CHUNK - 2] {
                for target in ["ring", "speech", "media"] {
                    let mut bench = Bench::new();
                    match target {
                        "ring" => bench.rig.ring("a"),
                        "speech" => bench.rig.speaker.sound(Some(Sounding::Speech(1))),
                        _ => bench.rig.speaker.sound(Some(Sounding::Media(1))),
                    }
                    bench.play(0, offset);
                    bench.play(MARK, 1);
                    bench.play(0, lag);
                    bench.say();
                    let case = format!("{target}, {offset} + {lag}");
                    assert!(bench.rig.speaker.calls().is_empty(), "{case}");
                    assert_eq!(bench.rig.rings(), target == "ring", "{case}");
                    let [acted, outdated, dropped, echo, unknown, behind] = bench.counts();
                    assert_eq!([acted, outdated, dropped], [0; 3], "{case}");
                    assert_eq!(echo + unknown + behind, 1, "{case}");
                }
            }
        }
    }

    #[test]
    fn the_word_forgets_what_it_heard_when_nothing_sounds_and_on_a_clear() {
        let mut bench = Bench::new();
        let resets = |bench: &Bench| bench.model.0.lock().unwrap().resets;
        bench.rig.speaker.sound(Some(Sounding::Media(1)));
        bench.hear(3);
        assert_eq!(resets(&bench), 0);
        bench.listener.clear();
        assert_eq!(resets(&bench), 1);
        bench.hear(3);
        bench.rig.speaker.sound(None);
        bench.hear(3);
        assert_eq!(resets(&bench), 2);
    }

    fn recording(name: &str) -> Vec<i16> {
        let path = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set"));
        let bytes = std::fs::read(path).unwrap();
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample))
            .collect()
    }

    #[test]
    #[ignore = "needs OPENDOT_STOP_WORD_MODEL, OPENDOT_STOP_WORD_MIX and OPENDOT_STOP_WORD_REFERENCE"]
    fn the_real_model_hears_the_word_over_the_melody_and_not_in_the_output() {
        let path = std::env::var_os("OPENDOT_STOP_WORD_MODEL").unwrap();
        let model = std::fs::read(path).unwrap();
        let mix = recording("OPENDOT_STOP_WORD_MIX");
        let melody = recording("OPENDOT_STOP_WORD_REFERENCE");
        assert!(melody.len() >= mix.len());
        for (target, label, played, stopped) in [
            ("ring", Label::Chime, &melody, true),
            ("media", Label::Media, &melody, true),
            ("media", Label::Media, &mix, false),
        ] {
            let word = || Box::new(Detector::load_stop(&model).unwrap());
            let mut bench = Bench::with(Model::default(), word(), word());
            bench.output.label(label);
            if target == "ring" {
                bench.ring("a");
            } else {
                bench.rig.speaker.sound(Some(Sounding::Media(1)));
            }
            let input = bench.input();
            for (heard, out) in mix.chunks(CHUNK).zip(played.chunks(CHUNK)) {
                let pcm: Vec<u8> = out.iter().flat_map(|s| s.to_le_bytes()).collect();
                bench.output.write(&pcm, &AtomicBool::new(false));
                let samples: Vec<f32> = heard.iter().map(|&s| f32::from(s) / 32_768.0).collect();
                bench.listener.hear(&input, &samples, END, || END);
                bench.listener.after(State::Open, &input);
            }
            let case = format!("{target}, {stopped}, {:?}", bench.counts());
            if target == "ring" {
                assert_eq!(!bench.rig.rings(), stopped, "{case}");
            } else {
                assert_eq!(!bench.rig.speaker.calls().is_empty(), stopped, "{case}");
            }
            assert_eq!(bench.counts()[3] > 0, !stopped, "{case}");
        }
    }

    #[test]
    fn the_ring_is_refused_by_played_speech_but_not_by_the_melody() {
        let mut bench = Bench::new();
        bench.ring("a");
        bench.output.label(Label::Chime);
        bench.play(MARK, 10);
        bench.say();
        assert!(!bench.rig.rings());
        let mut bench = Bench::new();
        bench.ring("a");
        bench.play(0, WARM);
        bench.play(MARK, 10);
        bench.say();
        assert!(bench.rig.rings());
        assert_eq!(bench.counts()[3], 1);
    }

    fn waits_for(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_mute_or_a_stale_input_while_the_step_waits_runs_no_inference() {
        for muted in [true, false] {
            let mut bench = Bench::new();
            let speaker = Arc::clone(&bench.rig.speaker);
            let voice = Arc::clone(&bench.rig.voice);
            let fresh = Arc::clone(&bench.fresh);
            speaker.sound(Some(Sounding::Media(1)));
            std::thread::scope(|scope| {
                let held = speaker.look.lock().unwrap();
                scope.spawn(|| bench.hear(1));
                waits_for(|| speaker.looks.load(Ordering::SeqCst) > 0);
                if muted {
                    scope.spawn(|| voice.set_mute(Mute::On));
                    waits_for(|| !voice.unannounced());
                } else {
                    fresh.store(false, Ordering::SeqCst);
                }
                drop(held);
            });
            assert_eq!(bench.steps(), 0, "{muted}");
        }
    }

    #[test]
    fn an_input_that_goes_stale_after_the_hit_stops_nothing() {
        let mut bench = Bench::new();
        bench.ring("a");
        bench.model.0.lock().unwrap().say = true;
        let input = bench.input();
        bench.listener.hear(&input, &[0.0; CHUNK], END, || END);
        bench.fresh.store(false, Ordering::SeqCst);
        bench.listener.after(State::Open, &input);
        assert!(bench.rig.rings());
        assert_eq!(bench.counts(), [0, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn what_began_to_ring_after_the_word_was_captured_goes_on() {
        let second = Duration::from_secs(1);
        for (late, delay, samples) in [
            (Duration::ZERO, 0, CHUNK),
            (second, 0, CHUNK),
            (Duration::ZERO, SECOND, CHUNK),
            (Duration::ZERO, 0, SECOND + CHUNK),
        ] {
            let mut bench = Bench::new();
            bench.ring("a");
            std::thread::sleep(Duration::from_millis(1_100));
            bench.ring("b");
            std::thread::sleep(Duration::from_millis(100));
            bench.late = late;
            bench.delay = delay;
            bench.model.0.lock().unwrap().say = true;
            bench.deliver(samples);
            let older = late.is_zero() && delay == 0 && samples == CHUNK;
            assert_eq!(bench.counts()[0], 1);
            assert_eq!(bench.rig.rings(), !older, "{late:?} {delay} {samples}");
        }
    }

    #[test]
    fn a_word_that_is_old_or_without_a_time_stops_nothing() {
        let mut bench = Bench::new();
        bench.ring("a");
        std::thread::sleep(STALE + SPOKEN_BEFORE + Duration::from_millis(100));
        bench.late = STALE + Duration::from_millis(1);
        bench.say();
        assert!(bench.rig.rings());
        assert_eq!(bench.counts(), [0, 1, 0, 0, 0, 0]);
        bench.hear(DEAF / CHUNK);
        let input = bench.input();
        for (end, clock) in [(END, u64::MAX), (END, 0), (0, END)] {
            bench.model.0.lock().unwrap().say = true;
            let samples = vec![0.0; 2 * CHUNK];
            bench.listener.hear(&input, &samples, end, || clock);
            bench.listener.after(State::Open, &input);
            assert!(bench.rig.rings());
            bench.late = Duration::ZERO;
            bench.hear(DEAF / CHUNK);
        }
        assert_eq!(bench.counts(), [0, 1, 3, 0, 0, 0]);
        bench.say();
        assert!(!bench.rig.rings());
    }

    #[test]
    fn after_a_gap_only_two_seconds_that_followed_it_make_the_output_known() {
        for (chunks, known) in [(WARM - 1, false), (WARM, true)] {
            let mut bench = Bench::new();
            bench.ring("a");
            bench.output.begin(Format {
                rate: 96_000,
                channels: 2,
            });
            let block = vec![0; 96_000 / 100 * 4];
            for _ in 0..300 {
                bench.output.write(&block, &AtomicBool::new(false));
            }
            assert!(bench.output_reader().gapped());
            bench.hear(1);
            assert!(!bench.output_reader().pending());
            bench.output.begin(Format {
                rate: 16_000,
                channels: 1,
            });
            bench.play(0, chunks);
            bench.say();
            assert_eq!(!bench.rig.rings(), known, "{chunks}");
            assert_eq!(bench.counts()[4], u64::from(!known), "{chunks}");
        }
    }
}
