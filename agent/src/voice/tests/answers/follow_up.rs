use super::*;
use crate::voice::follow_up::LIMIT;
use std::sync::atomic::{AtomicBool, Ordering};

const PHRASE: &str = "Okay Nabu";
const STOP_REQUEST: &[u8] = &[];

pub(super) struct Keeper {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Keeper {
    pub(super) fn new(voice: &Arc<Voice>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (voice, stopped) = (Arc::clone(voice), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                voice.confirm(voice.status().run, Instant::now());
                thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}

struct Bench {
    voice: Arc<Voice>,
    fake: Arc<Fake>,
    addr: SocketAddr,
    client: NoiseClient,
    keeper: Option<Keeper>,
}

fn unoffered(timing: Timing) -> Bench {
    let (voice, addr, client) = ready(timing);
    let fake = Arc::new(Fake::default());
    assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
    voice.set_ring(true);
    let keeper = Some(Keeper::new(&voice));
    Bench {
        voice,
        fake,
        addr,
        client,
        keeper,
    }
}

fn bench_with(timing: Timing) -> Bench {
    let bench = unoffered(timing);
    assert!(bench.voice.offer_follow_up());
    bench
}

fn bench() -> Bench {
    bench_with(timing())
}

impl Bench {
    fn next(&mut self) -> (u32, Vec<u8>) {
        loop {
            let (kind, payload) = self.client.receive().expect("connection closed");
            if kind != AUDIO {
                return (kind, payload);
            }
        }
    }

    fn expect(&mut self, kind: u32) -> Vec<u8> {
        let (got, payload) = self.next();
        assert_eq!(got, kind, "{}", self.voice.status());
        payload
    }

    fn start(&mut self) {
        self.voice.start(1).unwrap();
        assert_eq!(self.expect(RUN_REQUEST), run_request(None));
        self.client.send(RUN_RESPONSE as u16, &[]);
        self.client.expect(AUDIO);
        self.client.expect(AUDIO);
    }

    fn intent(&mut self, flag: &[u8]) {
        said(
            &mut self.client,
            EVENT_INTENT_END,
            "continue_conversation",
            flag,
        );
    }

    fn sound(&mut self) {
        event(&mut self.client, EVENT_TTS_START);
        tts_end(&mut self.client, "url", URL.as_bytes());
    }

    fn end_of_run(&mut self) {
        event(&mut self.client, EVENT_RUN_END);
        wait_phase(&self.voice, "idle");
    }

    fn replied(&mut self, flag: &[u8]) {
        self.intent(flag);
        self.sound();
        self.end_of_run();
    }

    fn question(&mut self) {
        self.start();
        self.replied(b"1");
    }

    fn finish(&mut self) {
        self.fake.finish(true);
        assert_eq!(self.expect(RESPONSE_FINISHED), [8, 1]);
    }

    fn opened(&mut self) {
        assert_eq!(self.expect(RUN_REQUEST), run_request(None));
        self.client.send(RUN_RESPONSE as u16, &[]);
        assert!(audio(&self.client.expect(AUDIO)).is_some());
    }

    fn spoken(&mut self) {
        event(&mut self.client, EVENT_STT_VAD_START);
        event(&mut self.client, EVENT_STT_VAD_END);
    }

    fn stopped(&mut self) {
        assert_eq!(self.expect(RUN_REQUEST), STOP_REQUEST);
        self.end_of_run();
    }

    fn nothing_follows(&mut self) {
        thread::sleep(Duration::from_millis(100));
        self.client.send(PING, &[]);
        loop {
            let (kind, payload) = self.next();
            if kind == PONG {
                break;
            }
            assert!(
                kind != RUN_REQUEST || payload.is_empty(),
                "a run was opened: {}",
                self.voice.status()
            );
        }
        assert!(self.voice.lock().follow.armed.is_none());
    }

    fn chain(&self) -> u32 {
        self.voice.lock().follow.chain
    }

    fn announce(&mut self, conversation: bool) {
        announce(&mut self.client, URL, "", conversation);
        sync(&mut self.client);
    }
}

#[test]
fn a_question_is_followed_by_a_run_without_a_wake_word() {
    let mut bench = bench();
    let heard = bench.voice.listening().unwrap();
    bench.voice.wake(heard, PHRASE).unwrap();
    assert_eq!(bench.expect(RUN_REQUEST), run_request(Some(PHRASE)));
    bench.client.send(RUN_RESPONSE as u16, &[]);
    assert!(audio(&bench.client.expect(AUDIO)).is_some());
    bench.spoken();
    bench.replied(b"1");
    bench.finish();
    assert!(bench.voice.engaged());
    bench.opened();
    assert_eq!(bench.chain(), 1);
    assert_eq!(bench.voice.status().run, 2);
}

#[test]
fn the_run_may_end_after_the_sound() {
    let mut bench = bench();
    bench.start();
    bench.intent(b"1");
    bench.sound();
    sync(&mut bench.client);
    bench.fake.finish(true);
    expect_silence(&mut bench.client);
    assert_eq!(bench.voice.status().run, 1);
    event(&mut bench.client, EVENT_RUN_END);
    assert_eq!(bench.expect(RESPONSE_FINISHED), [8, 1]);
    bench.opened();
}

#[test]
fn an_answer_spoken_early_is_followed_too() {
    let mut bench = bench();
    streaming_answer(&bench.voice, &bench.fake, &mut bench.client);
    bench.intent(b"1");
    full_answer(&mut bench.client, URL);
    wait_phase(&bench.voice, "idle");
    bench.finish();
    bench.opened();
}

#[test]
fn without_the_option_nothing_changes() {
    let mut bench = unoffered(timing());
    let without = bench.voice.features();
    assert_eq!(without & FEATURE_START_CONVERSATION, 0);
    bench.question();
    bench.finish();
    bench.nothing_follows();
    announce(&mut bench.client, URL, "", true);
    assert!(bench.expect(RESPONSE_FINISHED).is_empty());
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
    assert!(bench.voice.offer_follow_up());
    assert_eq!(bench.voice.features(), without | FEATURE_START_CONVERSATION);
}

#[test]
fn without_a_ring_nothing_is_offered() {
    let (voice, _, mut client) = ready(timing());
    let fake = Arc::new(Fake::default());
    assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
    assert!(!voice.offer_follow_up());
    assert_eq!(voice.features() & FEATURE_START_CONVERSATION, 0);
    listening(&voice, &mut client);
    said(&mut client, EVENT_INTENT_END, "continue_conversation", b"1");
    full_answer(&mut client, URL);
    wait_phase(&voice, "idle");
    fake.finish(true);
    assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
    expect_silence(&mut client);
    assert_eq!(voice.status().run, 1);
}

#[test]
fn only_a_flag_of_one_at_the_end_of_an_intent_arms() {
    let mut bench = bench();
    for flag in [&b"0"[..], b"", b"true", b"11"] {
        bench.start();
        bench.replied(flag);
        bench.finish();
        bench.nothing_follows();
    }
    for (kind, name) in [
        (EVENT_INTENT_END, "conversation_id"),
        (EVENT_STT_END, "continue_conversation"),
        (EVENT_INTENT_PROGRESS, "continue_conversation"),
    ] {
        bench.start();
        said(&mut bench.client, kind, name, b"1");
        bench.sound();
        bench.end_of_run();
        bench.finish();
        bench.nothing_follows();
    }
    bench.intent(b"1");
    sync(&mut bench.client);
    bench.start();
    bench.sound();
    bench.end_of_run();
    bench.finish();
    bench.nothing_follows();
}

#[test]
fn an_answer_that_was_not_heard_opens_nothing() {
    let mut bench = bench();
    for end in [End::Unheard, End::Broken] {
        bench.question();
        bench.fake.end(end);
        assert!(bench.expect(RESPONSE_FINISHED).is_empty());
        bench.nothing_follows();
    }
    *bench.fake.refuse.lock().unwrap() = true;
    bench.question();
    assert!(bench.expect(RESPONSE_FINISHED).is_empty());
    bench.nothing_follows();
}

#[test]
fn an_answer_without_a_sound_opens_nothing_and_keeps_nothing() {
    let mut bench = bench();
    bench.start();
    bench.intent(b"1");
    bench.end_of_run();
    bench.nothing_follows();
    bench.start();
    bench.sound();
    bench.end_of_run();
    bench.finish();
    bench.nothing_follows();
}

#[test]
fn mute_takes_the_follow_up_for_good() {
    let mut bench = bench();
    for unmuted_at_once in [false, true] {
        bench.question();
        bench.voice.set_mute(Mute::On);
        if unmuted_at_once {
            bench.voice.set_mute(Mute::Off);
        }
        bench.finish();
        bench.nothing_follows();
        bench.voice.set_mute(Mute::Off);
        bench.nothing_follows();
    }
}

#[test]
fn mute_during_an_answer_spoken_early_takes_the_follow_up_for_good() {
    for muted_before_the_question in [false, true] {
        let mut bench = bench();
        streaming_answer(&bench.voice, &bench.fake, &mut bench.client);
        if !muted_before_the_question {
            bench.intent(b"1");
            sync(&mut bench.client);
            assert!(bench.voice.lock().follow.armed.is_some());
        }
        bench.voice.set_mute(Mute::On);
        bench.voice.set_mute(Mute::Off);
        if muted_before_the_question {
            bench.intent(b"1");
        }
        full_answer(&mut bench.client, URL);
        wait_phase(&bench.voice, "idle");
        bench.finish();
        bench.nothing_follows();
        bench.question();
        bench.finish();
        bench.opened();
    }
}

#[test]
fn stop_and_the_button_take_it_before_the_run_ends() {
    let mut bench = bench();
    for button in [false, true] {
        bench.start();
        bench.intent(b"1");
        bench.sound();
        wait_phase(&bench.voice, "awaiting the end");
        sync(&mut bench.client);
        if button {
            let press = bench.voice.action_press();
            bench.voice.action_release(&press).unwrap();
        } else {
            bench.voice.stop();
        }
        assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
        bench.fake.finish(true);
        event(&mut bench.client, EVENT_RUN_END);
        wait_phase(&bench.voice, "idle");
        bench.nothing_follows();
    }
}

#[test]
fn a_button_held_over_the_end_of_the_sound_ends_the_follow_up() {
    let mut bench = bench();
    bench.question();
    let press = bench.voice.action_press();
    bench.finish();
    bench.opened();
    let release = bench.voice.action_release(&press);
    assert_eq!(release, Err(Refused::EndedFollowUp));
    bench.stopped();
    bench.nothing_follows();
}

#[test]
fn a_button_held_over_the_end_of_the_run_takes_it() {
    let mut bench = bench();
    bench.start();
    bench.intent(b"1");
    bench.sound();
    wait_phase(&bench.voice, "awaiting the end");
    sync(&mut bench.client);
    let press = bench.voice.action_press();
    bench.end_of_run();
    let release = bench.voice.action_release(&press);
    assert_eq!(release, Err(Refused::Outdated));
    bench.finish();
    bench.nothing_follows();
}

#[test]
fn stop_takes_it_while_the_answer_plays() {
    let mut bench = bench();
    bench.question();
    bench.voice.stop();
    bench.finish();
    bench.nothing_follows();
}

#[test]
fn a_button_run_while_the_answer_plays_replaces_the_follow_up() {
    let mut bench = bench();
    bench.question();
    assert_eq!(bench.voice.listening(), None);
    let press = bench.voice.action_press();
    bench.voice.action_release(&press).unwrap();
    bench.fake.finish(true);
    let mut got = [bench.next(), bench.next()];
    got.sort_by_key(|(kind, _)| *kind != RUN_REQUEST);
    assert_eq!(got[0], (RUN_REQUEST, run_request(None)));
    assert_eq!(got[1].0, RESPONSE_FINISHED);
    assert_eq!(bench.chain(), 0);
    bench.client.send(RUN_RESPONSE as u16, &[]);
    bench.end_of_run();
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 2);
}

#[test]
fn an_announcement_in_between_takes_it() {
    let mut bench = bench();
    bench.question();
    bench.announce(false);
    bench.fake.finish(true);
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn an_error_takes_it() {
    let mut bench = bench();
    bench.start();
    bench.intent(b"1");
    bench.sound();
    event(&mut bench.client, EVENT_ERROR);
    event(&mut bench.client, EVENT_RUN_END);
    wait_phase(&bench.voice, "idle");
    bench.fake.finish(true);
    bench.nothing_follows();
    bench.question();
    event(&mut bench.client, EVENT_ERROR);
    sync(&mut bench.client);
    bench.finish();
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 2);
}

#[test]
fn a_lost_or_replaced_client_takes_it() {
    let mut bench = bench();
    bench.question();
    bench.client = connect(bench.addr);
    crate::timers::tests::wait("the release", || !bench.voice.status().subscribed);
    subscribe(&mut bench.client, 4);
    bench.fake.finish(true);
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn a_new_subscription_during_the_question_keeps_it() {
    let mut bench = bench();
    bench.start();
    bench.client.send(SUBSCRIBE_REQUEST as u16, &[]);
    subscribe(&mut bench.client, 4);
    bench.replied(b"1");
    bench.finish();
    bench.opened();
    assert_eq!(bench.voice.status().run, 2);
}

#[test]
fn an_unsubscription_for_good_takes_it() {
    let mut bench = bench_with(Timing {
        hold: Duration::from_millis(50),
        ..timing()
    });
    bench.start();
    bench.intent(b"1");
    bench.client.send(SUBSCRIBE_REQUEST as u16, &[]);
    assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
    subscribe(&mut bench.client, 4);
    event(&mut bench.client, EVENT_RUN_END);
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn a_silent_follow_up_ends_over_a_new_subscription_too() {
    let mut bench = bench_with(Timing {
        speech: Duration::from_millis(400),
        ..timing()
    });
    bench.start();
    bench.spoken();
    bench.replied(b"1");
    bench.finish();
    let asked = Instant::now();
    bench.opened();
    bench.client.send(SUBSCRIBE_REQUEST as u16, &[]);
    subscribe(&mut bench.client, 4);
    assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_millis(400), "{waited:?}");
    assert!(waited < Duration::from_secs(3), "{waited:?}");
    bench.end_of_run();
    bench.nothing_follows();
}

#[test]
fn a_waiting_client_holds_it_back_for_good() {
    let mut bench = bench();
    bench.question();
    bench.client.answers_pings = false;
    let mut other = connect(bench.addr);
    subscribe(&mut other, 4);
    bench.expect(PING_REQUEST);
    bench.fake.finish(true);
    assert_eq!(bench.expect(RESPONSE_FINISHED), [8, 1]);
    assert!(bench.voice.lock().waiting.is_some());
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn a_lost_ring_takes_it_even_when_it_comes_back() {
    let mut bench = bench();
    bench.question();
    bench.voice.set_ring(false);
    bench.voice.set_ring(true);
    bench.finish();
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn a_ring_lost_during_an_answer_spoken_early_takes_it_for_good() {
    let mut bench = bench();
    streaming_answer(&bench.voice, &bench.fake, &mut bench.client);
    bench.voice.set_ring(false);
    bench.voice.set_ring(true);
    bench.intent(b"1");
    full_answer(&mut bench.client, URL);
    wait_phase(&bench.voice, "idle");
    bench.finish();
    bench.nothing_follows();
}

#[test]
fn a_question_nobody_could_hear_opens_nothing() {
    let mut bench = bench();
    bench.fake.silent.store(true, Ordering::SeqCst);
    bench.question();
    bench.finish();
    bench.nothing_follows();
    bench.announce(true);
    bench.finish();
    bench.nothing_follows();
    bench.fake.silent.store(false, Ordering::SeqCst);
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn another_sound_or_a_ringing_timer_holds_it_back_for_good() {
    let mut bench = bench();
    bench.question();
    bench.fake.playing.store(true, Ordering::SeqCst);
    bench.finish();
    bench.nothing_follows();
    bench.fake.playing.store(false, Ordering::SeqCst);
    bench.nothing_follows();
    let (timers, _) = timed(&bench.voice);
    timer_event(&mut bench.client, 0, "a", 1);
    crate::timers::tests::wait("the ring", || timers.describe().contains("1 ringing"));
    bench.question();
    bench.finish();
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 2);
}

#[test]
fn closing_opens_nothing() {
    let mut bench = bench();
    bench.question();
    bench.voice.close();
    bench.fake.finish(true);
    while let Some((kind, _)) = bench.client.receive() {
        assert_ne!(kind, RUN_REQUEST);
    }
    assert_eq!(bench.voice.status().run, 1);
}

#[test]
fn closing_takes_it_before_and_after_the_question() {
    for asked_first in [true, false] {
        let mut bench = bench();
        bench.start();
        if asked_first {
            bench.intent(b"1");
            sync(&mut bench.client);
            assert!(bench.voice.lock().follow.armed.is_some());
        }
        bench.voice.close();
        assert!(bench.voice.lock().follow.armed.is_none());
        let id = bench.voice.lock().owner.as_ref().unwrap().id;
        bench.voice.intent_ended(id, true);
        assert!(bench.voice.lock().follow.armed.is_none());
    }
}

#[test]
fn a_follow_up_nobody_answers_ends_by_itself() {
    let mut bench = bench_with(Timing {
        speech: Duration::from_millis(400),
        ..timing()
    });
    bench.start();
    bench.spoken();
    bench.replied(b"1");
    bench.finish();
    let asked = Instant::now();
    bench.opened();
    assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_millis(400), "{waited:?}");
    assert!(waited < Duration::from_secs(3), "{waited:?}");
    bench.end_of_run();
    let status = bench.voice.status();
    assert!(!status.notice, "{status}");
    assert!(bench.voice.listening().is_some());
    bench.nothing_follows();
}

#[test]
fn a_follow_up_waits_longer_when_home_assistant_reports_no_speech() {
    let mut bench = bench_with(Timing {
        speech: Duration::from_millis(100),
        unreported: Duration::from_millis(600),
        ..timing()
    });
    bench.question();
    bench.finish();
    let asked = Instant::now();
    bench.opened();
    assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_millis(600), "{waited:?}");
    bench.end_of_run();
    bench.nothing_follows();
}

#[test]
fn speech_keeps_a_follow_up_open_and_other_runs_have_no_such_limit() {
    let mut bench = bench_with(Timing {
        speech: Duration::from_millis(300),
        unreported: Duration::from_millis(300),
        ..timing()
    });
    bench.question();
    bench.finish();
    bench.opened();
    event(&mut bench.client, EVENT_STT_VAD_START);
    let until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < until {
        assert!(audio(&bench.client.expect(AUDIO)).is_some());
    }
    bench.voice.stop();
    bench.stopped();
    bench.voice.start(MAX_FRAMES).unwrap();
    assert_eq!(bench.expect(RUN_REQUEST), run_request(None));
    bench.client.send(RUN_RESPONSE as u16, &[]);
    let until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < until {
        assert!(audio(&bench.client.expect(AUDIO)).is_some());
    }
}

#[test]
fn mute_stop_and_the_button_end_a_listening_follow_up() {
    let mut bench = bench();
    for how in ["mute", "stop", "button"] {
        bench.question();
        bench.finish();
        bench.opened();
        match how {
            "mute" => bench.voice.set_mute(Mute::On),
            "stop" => bench.voice.stop(),
            _ => {
                let press = bench.voice.action_press();
                bench.voice.action_release(&press).unwrap();
            }
        }
        bench.stopped();
        bench.voice.set_mute(Mute::Off);
        bench.nothing_follows();
        assert_eq!(bench.voice.lock().follow.listening, None);
    }
}

#[test]
fn no_audio_of_a_follow_up_leaves_before_the_ring_is_confirmed() {
    let mut bench = bench();
    bench.question();
    bench.keeper = None;
    bench.finish();
    assert_eq!(bench.expect(RUN_REQUEST), run_request(None));
    bench.client.send(RUN_RESPONSE as u16, &[]);
    wait_phase(&bench.voice, "streaming");
    thread::sleep(Duration::from_millis(100));
    sync(&mut bench.client);
    assert_eq!(bench.voice.status().sent, 0);
    let run = bench.voice.status().run;
    assert_eq!(
        bench.voice.confirm(run, Instant::now()),
        Confirmation::Fresh
    );
    assert!(audio(&bench.client.expect(AUDIO)).is_some());
}

#[test]
fn five_in_a_row_and_no_sixth() {
    let mut bench = bench();
    for _ in 0..2 {
        bench.question();
        for count in 1..=LIMIT {
            bench.finish();
            bench.opened();
            assert_eq!(bench.chain(), count);
            bench.spoken();
            bench.replied(b"1");
        }
        bench.finish();
        bench.nothing_follows();
    }
}

#[test]
fn an_announcement_may_start_a_conversation_and_counts_as_the_first() {
    let mut bench = bench();
    for _ in 0..2 {
        bench.announce(true);
        bench.finish();
        for count in 1..=LIMIT {
            bench.opened();
            assert_eq!(bench.chain(), count);
            bench.spoken();
            bench.replied(b"1");
            bench.finish();
        }
        bench.nothing_follows();
    }
}

#[test]
fn an_announcement_that_did_not_play_or_was_cut_opens_nothing() {
    let mut bench = bench();
    bench.announce(true);
    bench.fake.finish(false);
    assert!(bench.expect(RESPONSE_FINISHED).is_empty());
    bench.nothing_follows();
    for how in ["mute", "stop", "ring"] {
        bench.announce(true);
        match how {
            "mute" => bench.voice.set_mute(Mute::On),
            "stop" => bench.voice.stop(),
            _ => {
                bench.voice.set_ring(false);
                bench.voice.set_ring(true);
            }
        }
        bench.voice.set_mute(Mute::Off);
        bench.finish();
        bench.nothing_follows();
    }
    for unmuted_during_it in [false, true] {
        bench.voice.set_mute(Mute::On);
        bench.announce(true);
        if unmuted_during_it {
            bench.voice.set_mute(Mute::Off);
        }
        bench.finish();
        bench.nothing_follows();
        bench.voice.set_mute(Mute::Off);
        bench.nothing_follows();
    }
    *bench.fake.refuse.lock().unwrap() = true;
    announce(&mut bench.client, URL, "", true);
    assert!(bench.expect(RESPONSE_FINISHED).is_empty());
    bench.nothing_follows();
    assert_eq!(bench.voice.status().run, 0);
}

#[test]
fn the_run_an_announcement_cuts_must_end_in_time() {
    for late in [false, true] {
        let mut bench = bench_with(Timing {
            drain: Duration::from_millis(600),
            ..timing()
        });
        bench.voice.start(MAX_FRAMES).unwrap();
        assert_eq!(bench.expect(RUN_REQUEST), run_request(None));
        bench.client.send(RUN_RESPONSE as u16, &[]);
        run_started(&mut bench.client, URL);
        assert!(audio(&bench.client.expect(AUDIO)).is_some());
        announce(&mut bench.client, URL, "", true);
        assert_eq!(bench.expect(RUN_REQUEST), STOP_REQUEST);
        sync(&mut bench.client);
        bench.finish();
        if late {
            thread::sleep(Duration::from_millis(900));
        } else {
            expect_silence(&mut bench.client);
        }
        event(&mut bench.client, EVENT_RUN_END);
        if late {
            wait_phase(&bench.voice, "idle");
            bench.nothing_follows();
        } else {
            bench.opened();
        }
    }
}

struct Wire(Vec<(u32, Vec<u8>)>);

impl Outlet for Wire {
    fn writable(&self) -> io::Result<bool> {
        Ok(true)
    }

    fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        self.0.push((kind, payload.to_vec()));
        Ok(())
    }

    fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        self.send(kind, payload)
    }
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

#[derive(Default)]
struct Seen {
    follow_ups: u32,
    longest: u32,
    silent: u32,
    audio: u32,
    early: u32,
    held_over: u32,
    kept: u32,
    away: u32,
    lapsed: u32,
    crossed: u32,
}

struct World<'a> {
    voice: &'a Voice,
    fake: Arc<Fake>,
    link: Option<Link<'a>>,
    report: Option<bool>,
    spoiled: bool,
    refused: bool,
    held: Option<ActionPress>,
    away: bool,
    crossed: bool,
    early: bool,
    open_run: bool,
    intent: bool,
    in_a_row: u32,
    seen: Seen,
}

impl<'a> World<'a> {
    fn receive(&mut self, kind: u32, payload: &[u8]) {
        if let Some(link) = &self.link
            && link.receive(kind, payload).is_err()
        {
            self.lose_client();
        }
    }

    fn event(&mut self, kind: u64, name: &str, value: &str) {
        let data = Message::default().string(1, name).string(2, value);
        let event = Message::default()
            .uint(1, kind)
            .bytes(2, &data.into_bytes());
        if kind == EVENT_RUN_END && self.link.is_some() {
            self.open_run = false;
        }
        self.receive(EVENT_RESPONSE, &event.into_bytes());
    }

    fn intent_end(&mut self, flag: &str) {
        let current = matches!(
            self.voice.lock().phase,
            Phase::Requested { .. } | Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
        );
        if flag == "1" && current && self.link.is_some() && !self.refused {
            self.spoiled = false;
        }
        self.intent = true;
        self.event(EVENT_INTENT_END, "continue_conversation", flag);
    }

    fn join(&mut self) {
        if self.link.is_none() {
            self.link = Some(self.voice.attach().unwrap());
            let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
            self.receive(SUBSCRIBE_REQUEST, &request);
        }
    }

    fn lose_client(&mut self) {
        self.link = None;
        self.away = false;
        self.spoiled = true;
        self.open_run = false;
    }

    fn resubscribe(&mut self) {
        let inner = self.voice.lock();
        let (run, phase) = (inner.run, inner.phase.name());
        let running = !inner.unanswered
            && matches!(
                inner.phase,
                Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
            );
        drop(inner);
        let Some(link) = self.link.as_ref().filter(|_| running) else {
            return;
        };
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        assert_eq!(link.receive(SUBSCRIBE_REQUEST, &[]).unwrap(), None);
        self.away = true;
        self.step();
        self.away = false;
        let link = self.link.as_ref().unwrap();
        assert_eq!(link.receive(SUBSCRIBE_REQUEST, &request).unwrap(), None);
        let status = self.voice.status();
        assert_eq!((status.run, status.phase), (run, phase), "{status}");
        self.seen.kept += 1;
    }

    fn go_away(&mut self) {
        let inner = self.voice.lock();
        let running = !inner.unanswered
            && matches!(
                inner.phase,
                Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
            );
        drop(inner);
        self.away = self.link.is_some();
        self.spoiled |= !running;
        self.seen.away += u32::from(running && self.away);
        self.receive(SUBSCRIBE_REQUEST, &[]);
    }

    fn come_back(&mut self, flags: u64) {
        let held = self.voice.lock().held.is_some();
        let request = Message::default().bool(1, true).uint(2, flags).into_bytes();
        self.receive(SUBSCRIBE_REQUEST, &request);
        self.away = flags & 4 == 0;
        self.spoiled |= self.away || !held;
        self.crossed = held && !self.away;
    }

    fn expire(&mut self) {
        let held = self.voice.lock().held.as_mut().map(|until| {
            *until = Instant::now();
        });
        if held.is_some() {
            self.step();
            assert!(self.voice.lock().owner.is_none());
            self.spoiled = true;
            self.seen.lapsed += 1;
        }
    }

    fn confirm(&mut self) {
        let run = self.voice.status().run;
        self.voice.confirm(run, Instant::now());
    }

    fn button(&mut self) {
        self.press();
        self.release();
    }

    fn press(&mut self) {
        self.held = Some(self.voice.action_press());
    }

    fn release(&mut self) {
        if let Some(press) = self.held.take() {
            self.refuse();
            let ended = self.voice.action_release(&press) == Err(Refused::EndedFollowUp);
            self.seen.held_over += u32::from(ended);
        }
    }

    fn refuse(&mut self) {
        self.spoiled = true;
        self.refused = true;
    }

    fn speak_early(&mut self) {
        self.event(EVENT_INTENT_PROGRESS, "tts_start_streaming", "1");
        let spoken = self.voice.lock().speech.as_ref().is_some_and(|s| s.early);
        self.seen.early += u32::from(spoken);
    }

    fn wake_word(&mut self) {
        if let Some(heard) = self.voice.listening()
            && self.voice.wake(heard, PHRASE).is_ok()
        {
            self.spoiled = true;
        }
    }

    fn sound_ends(&mut self, end: End) {
        let done = self.fake.done.lock().unwrap().take();
        if let Some(done) = done {
            done.finish(end);
        }
    }

    fn announce(&mut self, conversation: bool) {
        let refused = self.voice.lock().held.is_some();
        self.spoiled |= !refused;
        let request = Message::default()
            .string(1, URL)
            .bool(4, conversation)
            .into_bytes();
        self.receive(ANNOUNCE_REQUEST, &request);
        if !refused && conversation && self.voice.lock().follow.armed.is_some() {
            self.spoiled = false;
            self.refused = false;
            self.in_a_row = 0;
        }
    }

    fn silence(&mut self) {
        let mut inner = self.voice.lock();
        let listening = inner.follow.listening == Some(inner.run);
        if let Phase::Streaming { started } = &mut inner.phase
            && let Some(earlier) = started.checked_sub(self.voice.timing.unreported)
        {
            *started = earlier;
            self.seen.silent += u32::from(listening);
        }
    }

    fn step(&mut self) {
        let Some(link) = &self.link else {
            return;
        };
        let may_hear = {
            let inner = self.voice.lock();
            !self.away
                && inner.mute() == Mute::Off
                && inner
                    .ring
                    .as_ref()
                    .is_some_and(|ring| ring.ready && ring.checked.is_some())
        };
        let mut wire = Wire(Vec::new());
        if self.voice.step(link.id, &mut wire).is_err() {
            self.lose_client();
            return;
        }
        for (kind, payload) in wire.0 {
            match kind {
                AUDIO if audio(&payload).is_some() => {
                    assert!(may_hear, "audio without a confirmed ring and open Mute");
                    self.seen.audio += 1;
                }
                RESPONSE_FINISHED => {
                    assert!(!self.away, "a report without a subscription");
                    self.report = Some(!payload.is_empty());
                }
                RUN_REQUEST if !payload.is_empty() => self.requested(&payload),
                PING_REQUEST => self.receive(PING_RESPONSE, &[]),
                _ => {}
            }
        }
    }

    fn requested(&mut self, payload: &[u8]) {
        let (chain, mute, ring) = {
            let inner = self.voice.lock();
            (inner.follow.chain, inner.mute(), inner.ring_ready())
        };
        assert!(!self.away, "a run without a subscription");
        if chain == 0 {
            self.in_a_row = 0;
        } else {
            assert_eq!(payload, run_request(None));
            assert_eq!(self.report, Some(true), "no played answer before it");
            assert!(!self.spoiled, "the arming was taken away");
            assert!(!self.open_run, "the run before it had not ended");
            assert_eq!(mute, Mute::Off);
            assert!(ring);
            self.in_a_row += 1;
            assert!(self.in_a_row <= LIMIT, "{} in a row", self.in_a_row);
            self.seen.follow_ups += 1;
            self.seen.crossed += u32::from(self.crossed);
            self.seen.longest = self.seen.longest.max(self.in_a_row);
        }
        self.report = None;
        self.crossed = false;
        self.spoiled = false;
        self.refused = false;
        self.early = !self.early;
        self.open_run = true;
        self.intent = false;
    }

    fn onward(&mut self) {
        let (phase, confirmed, tts, started) = {
            let inner = self.voice.lock();
            let confirmed = inner.ring.as_ref().is_some_and(|r| r.checked.is_some());
            (inner.phase, confirmed, inner.tts, inner.early)
        };
        match phase {
            Phase::Requested { .. } => {
                self.receive(RUN_RESPONSE, &[]);
                self.event(EVENT_RUN_START, "url", URL);
            }
            Phase::Streaming { .. } if !confirmed => self.confirm(),
            Phase::Streaming { .. } => {
                self.event(EVENT_STT_VAD_START, "", "");
                self.event(EVENT_STT_VAD_END, "", "");
            }
            Phase::AwaitingEnd { .. } if !self.intent && self.early && !started => {
                self.speak_early();
            }
            Phase::AwaitingEnd { .. } if !self.intent => self.intent_end("1"),
            Phase::AwaitingEnd { .. } if tts == Tts::Waiting => {
                self.event(EVENT_TTS_START, "", "");
            }
            Phase::AwaitingEnd { .. } if tts == Tts::Started => {
                self.event(EVENT_TTS_END, "url", URL);
            }
            Phase::AwaitingEnd { .. } | Phase::Draining { .. } | Phase::Retiring { .. } => {
                self.receive(RUN_RESPONSE, &[]);
                self.event(EVENT_RUN_END, "", "");
            }
            Phase::Idle if self.fake.done.lock().unwrap().is_some() => {
                self.sound_ends(End::Played);
            }
            Phase::Idle if self.away => self.come_back(4),
            Phase::Idle if self.link.is_none() => self.join(),
            Phase::Idle => {
                self.voice.set_ring(true);
                self.voice.set_mute(Mute::Off);
                self.event(EVENT_RUN_END, "", "");
                self.button();
            }
            Phase::Quieting { .. } | Phase::Starting { .. } | Phase::Aborting => {}
        }
    }

    fn disturb(&mut self, dice: &mut Dice) {
        match dice.roll(23) {
            0 => self.button(),
            1 => self.wake_word(),
            2 => self.receive(RUN_RESPONSE, &[]),
            3 => self.confirm(),
            4 => self.event(EVENT_STT_VAD_START, "", ""),
            5 => self.intent_end(["0", "1"][dice.roll(2) as usize]),
            6 => self.event(EVENT_TTS_START, "", ""),
            7 => self.event(EVENT_TTS_END, "url", URL),
            8 => self.event(EVENT_RUN_END, "", ""),
            9 => {
                self.spoiled = true;
                self.event(EVENT_ERROR, "", "");
            }
            10 => self.sound_ends([End::Played, End::Unheard, End::Broken][dice.roll(3) as usize]),
            11 => self.announce(dice.roll(2) == 0),
            12 => {
                self.refuse();
                self.voice.set_mute(Mute::On);
                if dice.roll(2) == 0 {
                    self.voice.set_mute(Mute::Off);
                }
            }
            13 => self.voice.set_mute(Mute::Off),
            14 => {
                self.spoiled = true;
                self.voice.stop();
            }
            15 => {
                self.refuse();
                self.voice.set_ring(false);
                if dice.roll(2) == 0 {
                    self.voice.set_ring(true);
                }
            }
            16 => {
                self.lose_client();
                if dice.roll(2) == 0 {
                    self.join();
                }
            }
            17 => self.press(),
            18 => self.release(),
            19 => self.speak_early(),
            20 if !self.away => self.resubscribe(),
            21 if !self.away => self.go_away(),
            20 | 21 => match dice.roll(5) {
                0 => self.expire(),
                1 => self.come_back(8),
                _ => self.come_back(4),
            },
            _ => self.silence(),
        }
    }

    fn settle(&mut self) {
        self.join();
        if self.away {
            self.come_back(4);
        }
        self.voice.set_ring(true);
        self.voice.set_mute(Mute::Off);
        for _ in 0..40 {
            self.step();
            self.join();
            self.sound_ends(End::Played);
            self.receive(RUN_RESPONSE, &[]);
            let busy = self.voice.lock().phase != Phase::Idle;
            if busy {
                self.voice.stop();
            }
            self.step();
            self.event(EVENT_RUN_END, "", "");
            self.step();
        }
        let status = self.voice.status();
        assert_eq!(status.phase, "idle", "{status}");
        assert!(self.voice.listening().is_some(), "{status}");
    }
}

#[test]
fn any_order_of_events_keeps_the_promises() {
    let hour = Duration::from_secs(3600);
    let timing = Timing {
        frame: Duration::from_nanos(1),
        response: hour,
        end: hour,
        retire: hour,
        early: hour,
        drain: hour,
        lag: hour,
        probe: hour,
        answer: hour,
        claim: hour,
        silence: hour,
        run: hour,
        close: hour,
        verdict: hour,
        hold: hour,
        speech: Duration::from_secs(1),
        unreported: Duration::from_secs(1),
        signal: hour,
        fresh: hour,
    };
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let mut total = Seen::default();
    for episode in 0..3000 {
        let voice = Voice::with_timing(timing.clone());
        let fake = Arc::new(Fake::default());
        assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
        voice.set_ring(true);
        voice.set_mute(Mute::Off);
        assert!(voice.offer_follow_up());
        let mut world = World {
            voice: &voice,
            fake,
            link: None,
            report: None,
            spoiled: false,
            refused: false,
            held: None,
            away: false,
            crossed: false,
            early: false,
            open_run: false,
            intent: false,
            in_a_row: 0,
            seen: Seen::default(),
        };
        world.join();
        let trouble = [1, 4, 25][episode % 3];
        for _ in 0..300 {
            if dice.roll(100) < trouble {
                world.disturb(&mut dice);
            } else {
                world.onward();
            }
            world.step();
            world.step();
        }
        world.settle();
        total.follow_ups += world.seen.follow_ups;
        total.longest = total.longest.max(world.seen.longest);
        total.silent += world.seen.silent;
        total.audio += world.seen.audio;
        total.early += world.seen.early;
        total.held_over += world.seen.held_over;
        total.kept += world.seen.kept;
        total.away += world.seen.away;
        total.lapsed += world.seen.lapsed;
        total.crossed += world.seen.crossed;
    }
    assert!(total.follow_ups > 500, "{}", total.follow_ups);
    assert_eq!(total.longest, LIMIT);
    assert!(total.silent > 20, "{}", total.silent);
    assert!(total.audio > 1000, "{}", total.audio);
    assert!(total.early > 500, "{}", total.early);
    assert!(total.held_over > 5, "{}", total.held_over);
    assert!(total.kept > 50, "{}", total.kept);
    assert!(total.away > 100, "{}", total.away);
    assert!(total.lapsed > 10, "{}", total.lapsed);
    assert!(total.crossed > 20, "{}", total.crossed);
}
