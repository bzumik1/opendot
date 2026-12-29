use super::*;
use crate::{
    announce::tests::patient_player,
    http_source::{
        Limits,
        tests::{Script, serve},
    },
    output::{Order, Playback},
    pcm::{Format, Sink},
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
}

struct Source {
    script: Script,
    sound: mpsc::Sender<()>,
    asked: mpsc::Receiver<()>,
}

fn silent() -> Source {
    let (sound, held) = mpsc::channel::<()>();
    let (ask, asked) = mpsc::channel();
    let script = serve(move |mut stream| {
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
    let origins: Vec<_> = sources.iter().map(|source| source.script.addr).collect();
    let player = Arc::new(patient_player(
        &origins,
        Box::new(Stepped(Arc::clone(&speakers))),
        Limits::speech(),
    ));
    let (voice, _, client) = counting(timing(), true, Arc::clone(&player) as Arc<dyn Speaker>);
    Rig {
        voice,
        player,
        speakers,
        client,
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
