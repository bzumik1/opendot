use super::*;
use crate::{
    announce::{
        alarm_tests::{Ear, Earpiece, due_pass, ring, side_by_side},
        tests::patient_player,
    },
    http_source::{
        Limits,
        tests::{Script, serve_within},
    },
    output::{Order, Playback},
    pcm::{Format, Sink},
    timers::{self, Chimer, Light, Parts, RING_LIMIT, Timers},
    wav::tests::header,
};
use std::sync::Condvar;

const WAIT: Duration = Duration::from_secs(10);
const PHRASE: &str = "okay nabu";

#[derive(Default)]
struct Heard {
    writes: usize,
    drains: usize,
    hold_write: Option<usize>,
    hold_drain: Option<usize>,
    discards: usize,
    hold_discard: bool,
}

#[derive(Default)]
struct Speakers {
    heard: Mutex<Heard>,
    changed: Condvar,
}

impl Speakers {
    fn change(&self, act: impl FnOnce(&mut Heard)) {
        act(&mut self.heard.lock().unwrap());
        self.changed.notify_all();
    }

    fn wait(&self, ready: impl Fn(&Heard) -> bool) {
        let (heard, timeout) = self
            .changed
            .wait_timeout_while(self.heard.lock().unwrap(), WAIT, |heard| !ready(heard))
            .unwrap();
        drop(heard);
        assert!(!timeout.timed_out(), "the output did not get there");
    }

    fn writes(&self) -> usize {
        self.heard.lock().unwrap().writes
    }
}

struct Stepped(Arc<Speakers>);

impl Sink for Stepped {
    fn begin(&mut self, _: Format) {}

    fn write(&mut self, _: &[u8], cancel: &AtomicBool) -> bool {
        self.0.change(|heard| heard.writes += 1);
        let writes = self.0.writes();
        self.0
            .wait(|heard| heard.hold_write != Some(writes) || cancel.load(Ordering::SeqCst));
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.0.change(|heard| heard.drains += 1);
        let drains = self.0.heard.lock().unwrap().drains;
        self.0
            .wait(|heard| heard.hold_drain != Some(drains) || cancel.load(Ordering::SeqCst));
        !cancel.load(Ordering::SeqCst)
    }

    fn discard(&mut self) {
        self.0.change(|heard| heard.discards += 1);
        self.0.wait(|heard| !heard.hold_discard);
    }
}

struct Source {
    script: Script,
    sound: mpsc::Sender<()>,
    asked: mpsc::Receiver<()>,
}

fn silent() -> Source {
    let (sound, held) = mpsc::channel::<()>();
    let (ask, asked) = mpsc::channel();
    let script = serve_within(WAIT, move |mut stream| {
        let _ = ask.send(());
        if held.recv_timeout(WAIT).is_ok() {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = stream.write_all(&header(48_000, 1, None));
            let _ = stream.write_all(&constant(10_000, 480));
        }
    });
    Source {
        script,
        sound,
        asked,
    }
}

impl Source {
    fn url(&self) -> String {
        url(self.script.addr)
    }

    fn asked(&self) {
        self.asked.recv_timeout(WAIT).expect("not asked");
    }

    fn sound(&self) {
        let _ = self.sound.send(());
    }
}

struct Rig {
    voice: Arc<Voice>,
    player: Arc<Player>,
    speakers: Arc<Speakers>,
    client: NoiseClient,
}

fn rig(sources: &[&Source]) -> Rig {
    let speakers = Arc::new(Speakers::default());
    rig_with(sources, Box::new(Stepped(Arc::clone(&speakers))), speakers)
}

fn rig_with(sources: &[&Source], sink: Box<dyn Sink + Send>, speakers: Arc<Speakers>) -> Rig {
    let origins: Vec<_> = sources.iter().map(|source| source.script.addr).collect();
    let player = Arc::new(patient_player(&origins, sink, Limits::speech()));
    let (voice, _, client) = counting(timing(), true, Arc::clone(&player) as Arc<dyn Speaker>);
    Rig {
        voice,
        player,
        speakers,
        client,
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.speakers.change(|heard| {
            heard.hold_write = None;
            heard.hold_drain = None;
            heard.hold_discard = false;
        });
    }
}

fn until<T>(what: &str, found: impl Fn() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(started.elapsed() < Duration::from_secs(3), "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

impl Rig {
    fn listens(&self) -> u64 {
        until("not listening", || self.voice.listening())
    }

    fn epoch(&self) -> u64 {
        let epoch = self.voice.lock().epoch;
        epoch.wrapping_add(self.player.generation())
    }

    fn deaf(&self) {
        assert_eq!(self.voice.listening(), None);
        assert_eq!(
            self.voice.wake(self.epoch(), PHRASE),
            Err(Refused::Outdated)
        );
    }

    fn run_requested(&mut self) {
        assert_eq!(self.client.expect(RUN_REQUEST), run_request(Some(PHRASE)));
    }
}

fn wakes(rig: &mut Rig, source: &Source, sounded: bool) {
    source.asked();
    let heard = rig.listens();
    let written = rig.speakers.writes();
    assert_eq!(written > 0, sounded);
    assert_eq!(rig.voice.wake(heard, PHRASE), Ok(()));
    source.sound();
    wait_quiet(&rig.player);
    assert_eq!(
        rig.speakers.writes(),
        written,
        "the cancelled speech sounded"
    );
}

#[test]
fn the_wake_word_cancels_tts_speak_that_has_no_sound_yet() {
    let source = silent();
    let mut rig = rig(&[&source]);
    Playback::announce(&*rig.player, &source.url(), Order::now()).unwrap();
    wakes(&mut rig, &source, true);
    rig.run_requested();
}

#[test]
fn the_wake_word_cancels_a_silent_announcement_and_reports_it() {
    let source = silent();
    let mut rig = rig(&[&source]);
    announce(&mut rig.client, &source.url(), "", false);
    wakes(&mut rig, &source, false);
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    rig.run_requested();
}

#[test]
fn the_wake_word_cancels_a_silent_answer_and_reports_it() {
    let source = silent();
    let mut rig = rig(&[&source]);
    asked(&rig.voice, &mut rig.client);
    tts_end(&mut rig.client, "url", source.url().as_bytes());
    event(&mut rig.client, EVENT_RUN_END);
    wait_phase(&rig.voice, "idle");
    wakes(&mut rig, &source, false);
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    rig.run_requested();
}

#[test]
fn the_first_block_ends_listening_and_drops_what_was_heard() {
    let source = silent();
    let rig = rig(&[&source]);
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    let playing = ticket();
    rig.player
        .speak(&[&source.url()], Order::now(), playing.completion())
        .unwrap();
    source.asked();
    let heard = rig.listens();
    source.sound();
    rig.speakers.wait(|heard| heard.writes == 1);
    assert_eq!(rig.voice.listening(), None);
    assert_eq!(rig.voice.wake(heard, PHRASE), Err(Refused::Outdated));
    assert_ne!(rig.epoch(), heard);
    rig.deaf();
    assert_eq!(rig.voice.status().run, 0);
    assert_eq!(playing.played(), None);
    rig.speakers.change(|heard| heard.hold_write = None);
    wait_quiet(&rig.player);
    assert_eq!(playing.played(), Some(true));
    assert_ne!(rig.listens(), heard);
    assert_eq!(rig.voice.wake(heard, PHRASE), Err(Refused::Outdated));
}

#[test]
fn a_wake_word_just_before_the_first_block_keeps_the_speech_silent() {
    let source = silent();
    let mut rig = rig(&[&source]);
    let playing = ticket();
    rig.player
        .speak(&[&source.url()], Order::now(), playing.completion())
        .unwrap();
    wakes(&mut rig, &source, false);
    assert_eq!(playing.played(), Some(false));
    rig.run_requested();
}

#[test]
fn listening_starts_only_when_the_cue_has_drained() {
    let source = silent();
    let mut rig = rig(&[&source]);
    rig.speakers.change(|heard| heard.hold_drain = Some(1));
    Playback::announce(&*rig.player, &source.url(), Order::now()).unwrap();
    rig.speakers.wait(|heard| heard.drains == 1);
    rig.deaf();
    assert_eq!(rig.voice.status().run, 0);
    rig.speakers.change(|heard| heard.hold_drain = None);
    wakes(&mut rig, &source, true);
    rig.run_requested();
}

#[test]
fn a_sound_before_the_speech_closes_listening_until_it_has_drained() {
    let chime = silent();
    let speech = silent();
    let mut rig = rig(&[&chime, &speech]);
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    announce(&mut rig.client, &speech.url(), &chime.url(), false);
    chime.asked();
    let before = rig.listens();
    chime.sound();
    rig.speakers.wait(|heard| heard.writes == 1);
    rig.deaf();
    assert_eq!(rig.voice.wake(before, PHRASE), Err(Refused::Outdated));
    rig.speakers.change(|heard| {
        heard.hold_write = None;
        heard.hold_drain = Some(1);
    });
    rig.speakers.wait(|heard| heard.drains == 1);
    rig.deaf();
    rig.speakers.change(|heard| heard.hold_drain = None);
    assert_ne!(rig.listens(), before);
    wakes(&mut rig, &speech, true);
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    rig.run_requested();
}

#[test]
fn the_mute_keeps_listening_off_during_the_wait() {
    let source = silent();
    let rig = rig(&[&source]);
    let playing = ticket();
    rig.player
        .speak(&[&source.url()], Order::now(), playing.completion())
        .unwrap();
    source.asked();
    let heard = rig.listens();
    for mute in [Mute::On, Mute::Unknown] {
        rig.voice.set_mute(mute);
        assert_eq!(rig.voice.listening(), None);
        assert!(rig.voice.wake(heard, PHRASE).is_err());
        assert!(rig.voice.wake(rig.epoch(), PHRASE).is_err());
        rig.voice.set_mute(Mute::Off);
        rig.listens();
    }
    assert_eq!(playing.played(), None);
    assert_eq!(rig.voice.status().run, 0);
    source.sound();
    rig.speakers.wait(|heard| heard.writes > 0);
    wait_quiet(&rig.player);
    assert_eq!(playing.played(), Some(true));
}

#[test]
fn new_speech_makes_an_older_wake_word_outdated() {
    let first = silent();
    let second = silent();
    let rig = rig(&[&first, &second]);
    rig.player
        .speak(&[&first.url()], Order::now(), ticket().completion())
        .unwrap();
    first.asked();
    let heard = rig.listens();
    let playing = ticket();
    rig.player
        .speak(&[&second.url()], Order::now(), playing.completion())
        .unwrap();
    assert_eq!(rig.voice.wake(heard, PHRASE), Err(Refused::Outdated));
    assert!(!rig.player.claim(heard));
    assert_eq!(playing.played(), None);
    first.sound();
    second.sound();
    wait_quiet(&rig.player);
    assert_eq!(playing.played(), Some(true));
}

#[cfg(any(
    feature = "simulated-peripherals",
    feature = "simulated-voice-input",
    all(feature = "ul9-button", opendot_ul9)
))]
#[test]
fn the_button_ends_a_silent_answer() {
    let source = silent();
    let mut rig = rig(&[&source]);
    asked(&rig.voice, &mut rig.client);
    tts_end(&mut rig.client, "url", source.url().as_bytes());
    event(&mut rig.client, EVENT_RUN_END);
    wait_phase(&rig.voice, "idle");
    source.asked();
    rig.listens();
    let press = rig.voice.action_press();
    assert_eq!(rig.voice.action_release(&press), Ok(()));
    source.sound();
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    assert_eq!(rig.client.expect(RUN_REQUEST), run_request(None));
    assert_eq!(rig.speakers.writes(), 0);
}

#[test]
fn the_run_starts_while_the_server_stays_silent() {
    let source = silent();
    let mut rig = rig(&[&source]);
    rig.player
        .speak(&[&source.url()], Order::now(), ticket().completion())
        .unwrap();
    source.asked();
    let heard = rig.listens();
    let at = Instant::now();
    assert_eq!(rig.voice.wake(heard, PHRASE), Ok(()));
    rig.run_requested();
    assert!(at.elapsed() < Duration::from_secs(2));
}

fn a_ringing_timer_is_dismissed_first_and_the_speech_stays() {
    let source = silent();
    let rig = rig(&[&source]);
    let (timers, chimer) = timed(&rig.voice);
    let ring = crate::timers::tests::message(3, "a", "", 0, 0, false);
    timers.receive(crate::timers::decode(&ring).unwrap().unwrap());
    until("the timer did not sound", || {
        (!chimer.calls.lock().unwrap().is_empty()).then_some(())
    });
    rig.player
        .speak(&[&source.url()], Order::now(), ticket().completion())
        .unwrap();
    source.asked();
    let heard = rig.listens();
    assert_eq!(rig.voice.wake(heard, PHRASE), Err(Refused::Dismissed));
    assert!(rig.player.playing());
}

#[test]
fn a_cue_that_replaces_waiting_speech_closes_listening() {
    let first = silent();
    let second = silent();
    let rig = rig(&[&first, &second]);
    rig.player
        .speak(&[&first.url()], Order::now(), ticket().completion())
        .unwrap();
    first.asked();
    rig.listens();
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    Playback::announce(&*rig.player, &second.url(), Order::now()).unwrap();
    rig.speakers.wait(|heard| heard.writes == 1);
    rig.deaf();
    rig.speakers.change(|heard| heard.hold_write = None);
    second.sound();
    wait_quiet(&rig.player);
    assert!(rig.player.healthy());
}

#[test]
fn a_claim_needs_the_wait_and_its_generation() {
    let chime = silent();
    let speech = silent();
    let rig = rig(&[&chime, &speech]);
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    let urls = [&*chime.url(), &*speech.url()];
    rig.player
        .speak(&urls, Order::now(), ticket().completion())
        .unwrap();
    chime.asked();
    rig.listens();
    let before = rig.player.generation();
    chime.sound();
    rig.speakers.wait(|heard| heard.writes == 1);
    assert!(!rig.player.claim(rig.player.generation()));
    rig.speakers.change(|heard| heard.hold_write = None);
    rig.listens();
    assert!(!rig.player.claim(before));
    assert!(rig.player.claim(rig.player.generation()));
}

#[test]
fn a_stopped_worker_still_at_the_output_closes_listening() {
    let source = silent();
    let rig = rig(&[&source]);
    rig.speakers.change(|heard| {
        heard.hold_write = Some(1);
        heard.hold_discard = true;
    });
    rig.player
        .speak(&[&source.url()], Order::now(), ticket().completion())
        .unwrap();
    source.asked();
    source.sound();
    rig.speakers.wait(|heard| heard.writes == 1);
    rig.player.interrupt();
    rig.speakers.change(|heard| heard.hold_write = None);
    rig.speakers.wait(|heard| heard.discards == 1);
    rig.deaf();
    rig.speakers.change(|heard| heard.hold_discard = false);
    wait_quiet(&rig.player);
    rig.listens();
}

#[test]
fn plain_media_that_sounds_closes_listening() {
    let music = silent();
    let rig = rig(&[&music]);
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    Playback::play(&*rig.player, &music.url(), Order::now()).unwrap();
    music.asked();
    music.sound();
    rig.speakers.wait(|heard| heard.writes == 1);
    rig.deaf();
    Playback::stop(&*rig.player);
    rig.speakers.change(|heard| heard.hold_write = None);
    wait_quiet(&rig.player);
    rig.listens();
}

struct Ringing {
    rig: Rig,
    ear: Arc<Ear>,
    timers: Arc<Timers>,
    speech: Arc<Ticket>,
}

impl Drop for Ringing {
    fn drop(&mut self) {
        self.timers.close();
        self.rig.player.close();
    }
}

fn idle(source: &Source) -> Ringing {
    observed_gap(source, || {})
}

fn observed_gap(source: &Source, after: impl Fn() + Send + Sync + 'static) -> Ringing {
    let ear = Arc::new(Ear::default());
    let rig = rig_with(
        &[source],
        Box::new(Earpiece::new(Arc::clone(&ear))),
        Arc::new(Speakers::default()),
    );
    let assist = Arc::clone(&rig.voice);
    let commands = Arc::clone(&rig.voice);
    let timers = Timers::start(Parts {
        chimer: Some(Arc::clone(&rig.player) as Arc<dyn Chimer>),
        busy: Box::new(move || assist.occupied()),
        command: Box::new(move |player, revision| {
            let result = commands.commanding(player, revision);
            after();
            result
        }),
        store: None,
        limit: RING_LIMIT,
    })
    .unwrap();
    assert!(rig.voice.set_timers(Arc::clone(&timers)));
    Ringing {
        rig,
        ear,
        timers,
        speech: ticket(),
    }
}

fn ringing(source: &Source, cut: bool) -> Ringing {
    let ringing = idle(source);
    if cut {
        ring(&ringing.timers);
        let first = ringing.ear.melody(0);
        due_pass(&ringing.timers, Some(first));
    }
    ringing.speak(source);
    if !cut {
        ring(&ringing.timers);
        due_pass(&ringing.timers, None);
    }
    ringing
}

impl Ringing {
    fn speak(&self, source: &Source) {
        self.rig
            .player
            .speak(&[&source.url()], Order::now(), self.speech.completion())
            .unwrap();
        source.asked();
    }

    fn stays_off(&self) {
        assert_eq!(self.timers.pass_due(), None);
        assert_eq!(self.timers.light(Instant::now()), Light::None);
        let heard = self.ear.melodies();
        thread::sleep(Duration::from_secs(6));
        assert_eq!(self.ear.melodies(), heard, "a further pass");
        assert_eq!(self.speech.played(), None, "the speech did not go on");
    }
}

fn the_wired_alarm_waits_for_a_command_and_not_for_what_is_left_of_one() {
    let deadline = Instant::now() + Duration::from_secs(60);
    for (phase, responding, waits) in [
        (
            Phase::Draining {
                deadline,
                heard: false,
            },
            false,
            false,
        ),
        (Phase::Retiring { deadline }, false, false),
        (Phase::Idle, true, false),
        (Phase::AwaitingEnd { deadline }, false, true),
    ] {
        let source = silent();
        let ear = Arc::new(Ear::default());
        let rig = rig_with(
            &[&source],
            Box::new(Earpiece::new(Arc::clone(&ear))),
            Arc::new(Speakers::default()),
        );
        let timers =
            crate::keep_timers("memory", &rig.voice, Some(Arc::clone(&rig.player))).unwrap();
        let name = phase.name();
        let mut inner = rig.voice.lock();
        inner.phase = phase;
        inner.responding = responding;
        drop(inner);
        ring(&timers);
        if waits {
            thread::sleep(Duration::from_secs(1));
            assert_eq!(ear.melodies(), 0, "{name}");
            let mut inner = rig.voice.lock();
            inner.phase = Phase::Idle;
            drop(inner);
        }
        let left = Instant::now();
        ear.melody(0);
        assert!(left.elapsed() < Duration::from_secs(1), "{name}");
        timers.close();
        rig.player.close();
    }
}

fn an_alarm_waits_for_a_command_and_then_at_most_2_s_for_its_answer() {
    for delay in [Some(300), Some(3000), None] {
        let source = silent();
        let mut ringing = idle(&source);
        asked(&ringing.rig.voice, &mut ringing.rig.client);
        ring(&ringing.timers);
        due_pass(&ringing.timers, None);
        thread::sleep(Duration::from_secs(3));
        assert_eq!(ringing.ear.melodies(), 0, "{delay:?}");
        let answered = Instant::now();
        tts_end(&mut ringing.rig.client, "url", source.url().as_bytes());
        event(&mut ringing.rig.client, EVENT_RUN_END);
        source.asked();
        if let Some(delay) = delay {
            thread::sleep(Duration::from_millis(delay));
            source.sound();
        }
        let report = ringing.rig.client.expect(RESPONSE_FINISHED);
        if delay == Some(300) {
            assert_eq!(report, [8, 1]);
            continue;
        }
        assert!(report.is_empty(), "{delay:?}");
        let waited = ringing.ear.melody(0) - answered;
        eprintln!(
            "ALARM real voice, answer {delay:?}: {} ms",
            waited.as_millis()
        );
        assert!(
            waited >= Duration::from_millis(1700) && waited <= Duration::from_millis(2500),
            "{delay:?}: {waited:?}"
        );
    }
}

fn a_command_dismisses_the_alarm_while_it_waits_for_the_answer() {
    let source = silent();
    let mut ringing = idle(&source);
    asked(&ringing.rig.voice, &mut ringing.rig.client);
    ring(&ringing.timers);
    tts_end(&mut ringing.rig.client, "url", source.url().as_bytes());
    event(&mut ringing.rig.client, EVENT_RUN_END);
    source.asked();
    due_pass(&ringing.timers, None);
    assert!(ringing.timers.dismiss(Dismissal::Console));
    thread::sleep(Duration::from_secs(3));
    assert_eq!(ringing.ear.melodies(), 0);
    source.sound();
    assert_eq!(ringing.rig.client.expect(RESPONSE_FINISHED), [8, 1]);
}

fn a_first_wake_word_dismisses_the_alarm_and_a_second_one_cancels_the_speech() {
    let source = silent();
    let mut ringing = ringing(&source, true);
    let heard = ringing.rig.listens();
    assert_eq!(
        ringing.rig.voice.wake(heard, PHRASE),
        Err(Refused::Dismissed)
    );
    ringing.stays_off();
    let heard = ringing.rig.listens();
    assert_eq!(ringing.rig.voice.wake(heard, PHRASE), Ok(()));
    ringing.rig.run_requested();
    assert_eq!(ringing.speech.played(), Some(false));
}

fn the_dismiss_button_of_home_assistant_stops_the_alarm_and_not_the_speech() {
    for (cut, muted) in [(false, false), (true, false), (false, true), (true, true)] {
        let source = silent();
        let ringing = ringing(&source, cut);
        if muted {
            ringing.rig.voice.set_mute(Mute::On);
        }
        let key = crate::api::fnv1_hash(timers::BUTTON_OBJECT_ID);
        let press = Message::default().fixed32(1, key).uint(2, 0).into_bytes();
        ringing.rig.voice.press(key, &press).unwrap();
        ringing.rig.voice.set_mute(Mute::Off);
        ringing.stays_off();
    }
}

fn protect_a_melody(rig: &Rig) {
    rig.speakers.change(|heard| heard.hold_write = Some(1));
    Chimer::chime(&*rig.player, timers::Sound::Finished(0), true, false).unwrap();
    rig.speakers.wait(|heard| heard.writes == 1);
}

fn release_the_melody(rig: &Rig) {
    rig.speakers.change(|heard| heard.hold_write = None);
    wait_quiet(&rig.player);
}

fn a_refused_announcement_is_reported_once_as_not_played() {
    let source = silent();
    let mut rig = rig(&[&source]);
    protect_a_melody(&rig);
    let generation = rig.player.generation();
    announce(&mut rig.client, &source.url(), "", false);
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    assert!(Playback::announce(&*rig.player, &source.url(), Order::now()).is_err());
    assert_eq!(rig.player.generation(), generation);
    release_the_melody(&rig);
    assert!(
        rig.client.is_quiet(Duration::from_millis(500)),
        "a second report"
    );
}

fn a_refused_answer_is_reported_once_as_not_played() {
    let source = silent();
    let mut rig = rig(&[&source]);
    asked(&rig.voice, &mut rig.client);
    protect_a_melody(&rig);
    let generation = rig.player.generation();
    tts_end(&mut rig.client, "url", source.url().as_bytes());
    event(&mut rig.client, EVENT_RUN_END);
    assert!(rig.client.expect(RESPONSE_FINISHED).is_empty());
    assert_eq!(rig.player.generation(), generation);
    release_the_melody(&rig);
    assert!(
        rig.client.is_quiet(Duration::from_millis(500)),
        "a second report"
    );
}

#[test]
fn alarm_cases_with_the_voice_that_wait_in_real_time() {
    #[allow(unused_mut)]
    let mut cases: Vec<(&str, fn())> = vec![
        (
            "a_refused_announcement_is_reported_once_as_not_played",
            a_refused_announcement_is_reported_once_as_not_played,
        ),
        (
            "a_refused_answer_is_reported_once_as_not_played",
            a_refused_answer_is_reported_once_as_not_played,
        ),
        (
            "a_first_wake_word_dismisses_the_alarm_and_a_second_one_cancels_the_speech",
            a_first_wake_word_dismisses_the_alarm_and_a_second_one_cancels_the_speech,
        ),
        (
            "the_dismiss_button_of_home_assistant_stops_the_alarm_and_not_the_speech",
            the_dismiss_button_of_home_assistant_stops_the_alarm_and_not_the_speech,
        ),
        (
            "an_alarm_waits_for_a_command_and_then_at_most_2_s_for_its_answer",
            an_alarm_waits_for_a_command_and_then_at_most_2_s_for_its_answer,
        ),
        (
            "a_command_dismisses_the_alarm_while_it_waits_for_the_answer",
            a_command_dismisses_the_alarm_while_it_waits_for_the_answer,
        ),
        (
            "the_wired_alarm_waits_for_a_command_and_not_for_what_is_left_of_one",
            the_wired_alarm_waits_for_a_command_and_not_for_what_is_left_of_one,
        ),
        (
            "a_ringing_timer_is_dismissed_first_and_the_speech_stays",
            a_ringing_timer_is_dismissed_first_and_the_speech_stays,
        ),
    ];
    #[cfg(any(
        feature = "simulated-peripherals",
        feature = "simulated-voice-input",
        all(feature = "ul9-button", opendot_ul9)
    ))]
    cases.extend([
        (
            "the_button_stops_the_alarm_and_not_the_speech",
            action::the_button_stops_the_alarm_and_not_the_speech as fn(),
        ),
        (
            "a_muted_press_is_refused_and_the_alarm_is_silent_until_the_mute_ends",
            action::a_muted_press_is_refused_and_the_alarm_is_silent_until_the_mute_ends as fn(),
        ),
    ]);
    side_by_side(&cases);
}

#[cfg(any(
    feature = "simulated-peripherals",
    feature = "simulated-voice-input",
    all(feature = "ul9-button", opendot_ul9)
))]
mod action {
    use super::*;

    pub(super) fn the_button_stops_the_alarm_and_not_the_speech() {
        for cut in [false, true] {
            let source = silent();
            let ringing = ringing(&source, cut);
            let press = ringing.rig.voice.action_press();
            assert_eq!(
                ringing.rig.voice.action_release(&press),
                Err(Refused::Dismissed),
                "{cut}"
            );
            ringing.stays_off();
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Muted {
        Before,
        Waiting,
        Cut,
        Sounding,
    }

    pub(super) fn a_muted_press_is_refused_and_the_alarm_is_silent_until_the_mute_ends() {
        for case in [Muted::Before, Muted::Waiting, Muted::Cut, Muted::Sounding] {
            let source = silent();
            let ringing = match case {
                Muted::Before => {
                    let ringing = idle(&source);
                    ringing.rig.voice.set_mute(Mute::On);
                    ringing.speak(&source);
                    ring(&ringing.timers);
                    ringing
                }
                Muted::Waiting | Muted::Cut => {
                    let ringing = ringing(&source, matches!(case, Muted::Cut));
                    ringing.rig.voice.set_mute(Mute::On);
                    ringing
                }
                Muted::Sounding => {
                    let ringing = idle(&source);
                    ring(&ringing.timers);
                    ringing.ear.melody(0);
                    ringing.rig.voice.set_mute(Mute::On);
                    ringing.speak(&source);
                    ringing
                }
            };
            assert_eq!(ringing.timers.pass_due(), None, "{case:?}");
            assert_eq!(ringing.timers.light(Instant::now()), Light::None);
            let press = ringing.rig.voice.action_press();
            assert_eq!(
                ringing.rig.voice.action_release(&press),
                Err(Refused::Muted),
                "{case:?}"
            );
            assert_eq!(ringing.speech.played(), None);
            let heard = ringing.ear.melodies();
            thread::sleep(Duration::from_secs(3));
            assert_eq!(ringing.ear.melodies(), heard, "{case:?}");
            ringing.rig.voice.set_mute(Mute::Off);
            let due = due_pass(&ringing.timers, None);
            assert!(ringing.ear.melody(heard) - due <= Duration::from_millis(2500));
            assert!(matches!(
                ringing.timers.light(Instant::now()),
                Light::Ringing(_)
            ));
        }
    }
}

fn between_checks(age: u64, delay: Option<u64>) {
    let source = silent();
    let (observed, ready) = mpsc::channel();
    let (resume, next) = mpsc::channel();
    let once = Mutex::new(Some(next));
    let mut ringing = observed_gap(&source, move || {
        if let Some(next) = once.lock().unwrap().take() {
            let _ = observed.send(Instant::now());
            let _ = next.recv_timeout(WAIT);
        }
    });
    asked(&ringing.rig.voice, &mut ringing.rig.client);
    timers::tests::finish_ago(&ringing.timers, Duration::from_millis(age));
    let seen = ready.recv_timeout(WAIT).unwrap();
    tts_end(&mut ringing.rig.client, "url", source.url().as_bytes());
    event(&mut ringing.rig.client, EVENT_RUN_END);
    source.asked();
    if delay == Some(0) {
        source.sound();
        let report = ringing.rig.client.expect(RESPONSE_FINISHED);
        resume.send(()).unwrap();
        assert_eq!(report, [8, 1]);
        return;
    }
    resume.send(()).unwrap();
    if let Some(delay) = delay {
        thread::sleep(Duration::from_millis(delay));
        source.sound();
    }
    let report = ringing.rig.client.expect(RESPONSE_FINISHED);
    if delay.is_some() {
        assert_eq!(report, [8, 1]);
    } else {
        assert!(report.is_empty());
        let wait = ringing.ear.melody(0) - seen;
        eprintln!("observed command to melody: {wait:?}");
        assert!((Duration::from_millis(1950)..=Duration::from_millis(2500)).contains(&wait));
    }
}

#[test]
fn command_gap_before_the_original_deadline() {
    between_checks(1500, Some(900));
}

#[test]
fn command_gap_after_the_original_deadline() {
    between_checks(2500, Some(200));
}

#[test]
fn command_gap_output_starts_before_chime() {
    between_checks(3000, Some(0));
}

#[test]
fn command_gap_the_wait_ends_two_seconds_after_observation() {
    between_checks(2500, None);
}
