use super::*;
use crate::{
    output::Notice,
    pcm::{Format, Sink},
    voice::stream::{EVENT_STREAM_END, EVENT_STREAM_START, FEATURE_SPEAKER, PIECE_BYTES},
};
use std::{io::ErrorKind, net::TcpListener};

const SAMPLES: usize = 512;
const FOREIGN: i16 = -7000;

#[derive(Default)]
struct Ear {
    heard: Mutex<Vec<i16>>,
    held: AtomicBool,
}

struct Cone(Arc<Ear>);

impl Sink for Cone {
    fn begin(&mut self, format: Format) {
        assert_eq!((format.rate, format.channels), (16_000, 1));
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.0.heard.lock().unwrap().extend(values(pcm));
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        while self.0.held.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.load(Ordering::SeqCst)
    }
}

fn values(pcm: &[u8]) -> Vec<i16> {
    let pairs = pcm.as_chunks::<2>().0;
    pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
}

fn piece(value: i16) -> Vec<u8> {
    constant(value, SAMPLES)
}

fn sound(client: &mut NoiseClient, pcm: &[u8]) {
    let message = Message::default().bytes(1, pcm);
    client.send(AUDIO as u16, &message.into_bytes());
}

fn foreign(client: &mut NoiseClient) {
    sound(client, &piece(FOREIGN));
}

fn opens(client: &mut NoiseClient) {
    event(client, EVENT_STREAM_START);
}

fn closes(client: &mut NoiseClient) {
    event(client, EVENT_STREAM_END);
}

fn ends_answer(client: &mut NoiseClient) {
    tts_end(client, "url", URL.as_bytes());
    event(client, EVENT_RUN_END);
}

fn features(client: &mut NoiseClient) -> u64 {
    client.send(DEVICE_INFO, &[]);
    let info = client.expect(10);
    Fields::new(&info)
        .find_map(|field| match field.unwrap() {
            (17, Value::Varint(features)) => Some(features),
            _ => None,
        })
        .unwrap_or(0)
}

struct Stage {
    voice: Arc<Voice>,
    player: Arc<Player>,
    ear: Arc<Ear>,
    addr: SocketAddr,
    client: NoiseClient,
}

fn stage_with(timing: Timing, sources: &[SocketAddr], streams: bool) -> Stage {
    let (voice, addr) = serve(timing);
    let ear = Arc::<Ear>::default();
    let player = Arc::new(logged_player(sources, Box::new(Cone(Arc::clone(&ear)))));
    assert!(voice.set_speaker(Arc::clone(&player) as Arc<dyn Speaker>));
    voice.stream_answers(streams);
    let mut client = connect(addr);
    subscribe(&mut client, 4);
    voice.set_mute(Mute::Off);
    Stage {
        voice,
        player,
        ear,
        addr,
        client,
    }
}

fn stage() -> Stage {
    stage_with(timing(), &[], true)
}

impl Stage {
    fn ask(&mut self) {
        listening(&self.voice, &mut self.client);
        event(&mut self.client, EVENT_TTS_START);
    }

    fn drain(&mut self) -> Vec<Vec<u8>> {
        self.client.send(PING, &[]);
        let mut finished = Vec::new();
        loop {
            match self.client.receive().expect("connection closed") {
                (PONG, _) => return finished,
                (RESPONSE_FINISHED, payload) => finished.push(payload),
                _ => {}
            }
        }
    }

    fn settle(&self) {
        let started = Instant::now();
        loop {
            let done = {
                let inner = self.voice.lock();
                inner.speech.is_none() && inner.phase == Phase::Idle
            };
            if done && self.player.quiet() {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "not settled");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn take(&self) -> Vec<i16> {
        wait_quiet(&self.player);
        mem::take(&mut self.ear.heard.lock().unwrap())
    }

    fn wait_heard(&self) {
        let started = Instant::now();
        while self.ear.heard.lock().unwrap().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "nothing heard");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn played(&mut self) {
        assert_eq!(self.client.expect(RESPONSE_FINISHED), [8, 1]);
    }

    fn not_played(&mut self) {
        assert!(self.client.expect(RESPONSE_FINISHED).is_empty());
    }

    fn nothing_reported(&mut self) {
        self.settle();
        assert!(self.drain().is_empty());
        assert!(self.take().is_empty());
    }

    fn reported_once_as_silent(&mut self) {
        self.settle();
        assert_eq!(self.drain(), [Vec::<u8>::new()]);
        assert!(self.take().is_empty());
    }

    fn a_clean_answer_is_heard(&mut self, value: i16) {
        self.ask();
        opens(&mut self.client);
        sound(&mut self.client, &piece(value));
        closes(&mut self.client);
        ends_answer(&mut self.client);
        self.played();
        assert_eq!(self.take(), values(&piece(value)));
    }
}

#[test]
fn the_answer_from_the_connection_is_heard_sample_for_sample() {
    let mut stage = stage();
    let pieces: Vec<Vec<u8>> = (1..=8).map(|number| piece(1000 + number)).collect();
    for before_the_end in [true, false] {
        stage.ask();
        if before_the_end {
            opens(&mut stage.client);
            for pcm in &pieces[..4] {
                sound(&mut stage.client, pcm);
            }
            ends_answer(&mut stage.client);
            for pcm in &pieces[4..] {
                sound(&mut stage.client, pcm);
            }
        } else {
            ends_answer(&mut stage.client);
            opens(&mut stage.client);
            for pcm in &pieces {
                sound(&mut stage.client, pcm);
            }
        }
        closes(&mut stage.client);
        stage.played();
        assert_eq!(stage.take(), values(&pieces.concat()));
        expect_silence(&mut stage.client);
    }
}

#[test]
fn only_sound_between_the_marks_of_the_current_answer_is_heard() {
    let mut stage = stage();
    listening(&stage.voice, &mut stage.client);
    let client = &mut stage.client;
    foreign(client);
    opens(client);
    foreign(client);
    event(client, EVENT_TTS_START);
    foreign(client);
    closes(client);
    foreign(client);
    opens(client);
    sound(client, &piece(100));
    sound(client, &[0x80; 3]);
    sound(client, &[]);
    sound(client, &constant(FOREIGN, PIECE_BYTES / 2 + 1));
    sound(client, &constant(200, PIECE_BYTES / 2));
    closes(client);
    foreign(client);
    opens(client);
    foreign(client);
    ends_answer(client);
    foreign(client);
    stage.played();
    let wanted = [piece(100), constant(200, PIECE_BYTES / 2)].concat();
    assert_eq!(stage.take(), values(&wanted));
    foreign(&mut stage.client);
    opens(&mut stage.client);
    foreign(&mut stage.client);
    stage.nothing_reported();
    stage.a_clean_answer_is_heard(300);
}

#[test]
fn nothing_is_heard_without_a_whole_start_of_the_answer() {
    let mut stage = stage();
    stage.ask();
    opens(&mut stage.client);
    foreign(&mut stage.client);
    closes(&mut stage.client);
    event(&mut stage.client, EVENT_RUN_END);
    stage.reported_once_as_silent();
    stage.a_clean_answer_is_heard(100);

    listening(&stage.voice, &mut stage.client);
    opens(&mut stage.client);
    foreign(&mut stage.client);
    ends_answer(&mut stage.client);
    stage.nothing_reported();

    stage.ask();
    opens(&mut stage.client);
    foreign(&mut stage.client);
    closes(&mut stage.client);
    tts_end(&mut stage.client, "text", URL.as_bytes());
    foreign(&mut stage.client);
    event(&mut stage.client, EVENT_RUN_END);
    stage.reported_once_as_silent();

    stage.ask();
    opens(&mut stage.client);
    for _ in 0..17 {
        sound(&mut stage.client, &constant(FOREIGN, PIECE_BYTES / 2));
    }
    ends_answer(&mut stage.client);
    stage.reported_once_as_silent();
    stage.a_clean_answer_is_heard(200);
}

#[test]
fn a_full_hold_before_the_end_of_the_answer_is_played_whole() {
    let mut stage = stage();
    stage.ask();
    opens(&mut stage.client);
    let whole = constant(100, PIECE_BYTES / 2);
    for _ in 0..16 {
        sound(&mut stage.client, &whole);
    }
    closes(&mut stage.client);
    ends_answer(&mut stage.client);
    stage.played();
    assert_eq!(stage.take(), values(&whole.repeat(16)));
}

#[test]
fn a_stream_without_sound_is_reported_not_played() {
    let mut stage = stage();
    for before_the_end in [true, false] {
        stage.ask();
        if before_the_end {
            opens(&mut stage.client);
            closes(&mut stage.client);
            ends_answer(&mut stage.client);
        } else {
            ends_answer(&mut stage.client);
            opens(&mut stage.client);
            closes(&mut stage.client);
        }
        stage.not_played();
        assert!(stage.take().is_empty());
    }
    stage.a_clean_answer_is_heard(100);
}

#[test]
fn only_the_client_that_owns_the_run_is_heard() {
    let mut stage = stage();
    let mut other = connect(stage.addr);
    subscribe(&mut other, 4);
    stage.ask();
    sync(&mut stage.client);
    event(&mut other, EVENT_TTS_START);
    opens(&mut other);
    foreign(&mut other);
    closes(&mut other);
    ends_answer(&mut other);
    sync(&mut other);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    sync(&mut stage.client);
    foreign(&mut other);
    closes(&mut other);
    sync(&mut other);
    sound(&mut stage.client, &piece(100));
    closes(&mut stage.client);
    ends_answer(&mut stage.client);
    stage.played();
    assert_eq!(stage.take(), values(&piece(100).repeat(2)));
}

#[test]
fn a_stop_or_an_error_ends_the_sound_for_good() {
    let mut stage = stage();
    for error in [false, true] {
        stage.ask();
        tts_end(&mut stage.client, "url", URL.as_bytes());
        if !error {
            event(&mut stage.client, EVENT_RUN_END);
        }
        opens(&mut stage.client);
        sound(&mut stage.client, &piece(100));
        stage.wait_heard();
        if error {
            event(&mut stage.client, EVENT_ERROR);
        } else {
            sync(&mut stage.client);
            stage.voice.stop();
        }
        foreign(&mut stage.client);
        opens(&mut stage.client);
        foreign(&mut stage.client);
        closes(&mut stage.client);
        let mut finished = stage.drain();
        if error {
            event(&mut stage.client, EVENT_RUN_END);
        }
        stage.settle();
        finished.extend(stage.drain());
        assert_eq!(finished, [Vec::<u8>::new()]);
        let heard = stage.take();
        let sounding = heard.iter().filter(|sample| **sample != 0).count();
        assert!(sounding <= SAMPLES, "{sounding}");
        assert!(heard.iter().all(|sample| (0..=100).contains(sample)));
    }
    stage.a_clean_answer_is_heard(200);
}

#[test]
fn an_answer_goes_on_while_the_client_subscribes_again() {
    let mut stage = stage();
    let pieces: Vec<Vec<u8>> = (1..=3).map(|number| piece(1000 + number)).collect();
    for end_at in 0..=3 {
        stage.ask();
        opens(&mut stage.client);
        for (at, pcm) in pieces.iter().enumerate() {
            if at == end_at {
                tts_end(&mut stage.client, "url", URL.as_bytes());
            }
            match at {
                1 => stage.client.send(SUBSCRIBE_REQUEST as u16, &[]),
                2 => subscribe(&mut stage.client, 4),
                _ => {}
            }
            sound(&mut stage.client, pcm);
        }
        closes(&mut stage.client);
        if end_at == 3 {
            tts_end(&mut stage.client, "url", URL.as_bytes());
        }
        event(&mut stage.client, EVENT_RUN_END);
        stage.played();
        assert_eq!(stage.take(), values(&pieces.concat()), "{end_at}");
    }
}

#[test]
fn an_answer_ends_when_the_client_does_not_subscribe_again() {
    for playing in [false, true] {
        let mut stage = stage();
        stage.ask();
        opens(&mut stage.client);
        if playing {
            tts_end(&mut stage.client, "url", URL.as_bytes());
        }
        sound(&mut stage.client, &piece(100));
        if playing {
            stage.wait_heard();
        }
        stage.client.send(SUBSCRIBE_REQUEST as u16, &[]);
        sync(&mut stage.client);
        *stage.voice.lock().held.as_mut().unwrap() = Instant::now();
        assert!(stage.client.expect(RUN_REQUEST).is_empty());
        assert!(stage.voice.lock().owner.is_none());
        foreign(&mut stage.client);
        if !playing {
            tts_end(&mut stage.client, "url", URL.as_bytes());
        }
        closes(&mut stage.client);
        sync(&mut stage.client);
        stage.settle();
        let heard = stage.take();
        assert!(heard.iter().all(|sample| (0..=100).contains(sample)));
        assert_eq!(heard.is_empty(), !playing);
    }
}

#[test]
fn a_stop_before_the_end_of_the_answer_drops_what_was_held() {
    let mut stage = stage();
    stage.ask();
    opens(&mut stage.client);
    foreign(&mut stage.client);
    sync(&mut stage.client);
    stage.voice.stop();
    assert!(stage.client.expect(RUN_REQUEST).is_empty());
    foreign(&mut stage.client);
    tts_end(&mut stage.client, "url", URL.as_bytes());
    foreign(&mut stage.client);
    closes(&mut stage.client);
    event(&mut stage.client, EVENT_RUN_END);
    stage.reported_once_as_silent();
    stage.a_clean_answer_is_heard(100);
}

#[test]
fn a_new_run_cuts_the_stream_and_takes_nothing_from_it() {
    let mut stage = stage();
    stage.ask();
    ends_answer(&mut stage.client);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    stage.wait_heard();
    stage.voice.start(1).unwrap();
    stage.not_played();
    accept(&mut stage.client);
    stage.client.expect(AUDIO);
    stage.client.expect(AUDIO);
    let old = stage.take();
    assert!(old.iter().all(|sample| (0..=100).contains(sample)));
    foreign(&mut stage.client);
    opens(&mut stage.client);
    foreign(&mut stage.client);
    closes(&mut stage.client);
    event(&mut stage.client, EVENT_TTS_START);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(200));
    closes(&mut stage.client);
    ends_answer(&mut stage.client);
    stage.played();
    assert_eq!(stage.take(), values(&piece(200)));
}

#[test]
fn an_announcement_cuts_the_stream() {
    let mut stage = stage();
    stage.ask();
    ends_answer(&mut stage.client);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    stage.wait_heard();
    announce(&mut stage.client, URL, "", false);
    foreign(&mut stage.client);
    closes(&mut stage.client);
    stage.not_played();
    expect_silence(&mut stage.client);
    let heard = stage.take();
    assert!(heard.iter().all(|sample| (0..=100).contains(sample)));
    stage.a_clean_answer_is_heard(200);
}

#[test]
fn a_lost_client_ends_the_sound() {
    let mut stage = stage();
    stage.ask();
    ends_answer(&mut stage.client);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    stage.wait_heard();
    let lost = Instant::now();
    drop(stage.client);
    wait_quiet(&stage.player);
    assert!(lost.elapsed() < Duration::from_secs(1));
}

#[test]
fn the_microphone_stays_closed_until_the_last_sample() {
    let mut stage = stage();
    stage.ear.held.store(true, Ordering::SeqCst);
    stage.ask();
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    closes(&mut stage.client);
    ends_answer(&mut stage.client);
    stage.wait_heard();
    expect_silence(&mut stage.client);
    assert!(stage.voice.lock().responding);
    stage.ear.held.store(false, Ordering::SeqCst);
    stage.played();
    sync(&mut stage.client);
    assert!(!stage.voice.lock().responding);
}

#[test]
fn a_stream_that_never_ends_is_cut_at_the_limit_of_an_answer() {
    let short = Timing {
        early: Duration::from_millis(400),
        ..timing()
    };
    let mut stage = stage_with(short, &[], true);
    for some in [false, true] {
        stage.ask();
        ends_answer(&mut stage.client);
        if some {
            opens(&mut stage.client);
            sound(&mut stage.client, &piece(100));
        }
        stage.not_played();
        foreign(&mut stage.client);
        stage.settle();
        let heard = stage.take();
        assert!(heard.iter().all(|sample| (0..=100).contains(sample)));
    }
    stage.a_clean_answer_is_heard(200);
}

#[test]
fn no_address_is_fetched_on_the_connection() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let addr = server.local_addr().unwrap();
    let address = url(addr);
    let mut stage = stage_with(timing(), &[addr], true);
    listening(&stage.voice, &mut stage.client);
    run_started(&mut stage.client, &address);
    progress(&mut stage.client, b"1");
    full_answer(&mut stage.client, &address);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    closes(&mut stage.client);
    stage.played();
    assert_eq!(stage.take(), values(&piece(100)));
    let asked = server.accept().map(|_| ()).unwrap_err();
    assert_eq!(asked.kind(), ErrorKind::WouldBlock);
}

#[test]
fn the_speaker_is_offered_only_for_the_connection_way() {
    for streams in [false, true] {
        let mut stage = stage_with(timing(), &[], streams);
        let offered = features(&mut stage.client) & FEATURE_SPEAKER != 0;
        assert_eq!(offered, streams);
        stage.ask();
        opens(&mut stage.client);
        sound(&mut stage.client, &piece(100));
        closes(&mut stage.client);
        event(&mut stage.client, EVENT_RUN_END);
        stage.reported_once_as_silent();
    }
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Thinks,
    Opens,
    Sound,
    Closes,
    Answered,
    RunEnd,
    Odd,
    Stranger,
    Stop,
    Error,
}

fn story(dice: &mut Dice) -> Vec<Step> {
    let mut steps = vec![Step::Thinks, Step::Opens];
    steps.extend([Step::Sound; 3]);
    steps.push(Step::Closes);
    for left_out in [Step::Opens, Step::Closes] {
        if dice.roll(8) == 0 {
            steps.retain(|step| *step != left_out);
        }
    }
    let at = 1 + dice.roll(steps.len());
    steps.insert(at, Step::RunEnd);
    if dice.roll(8) != 0 {
        steps.insert(at, Step::Answered);
    }
    for fault in [Step::Sound, Step::Sound, Step::Odd, Step::Stranger] {
        if dice.roll(2) == 0 {
            steps.insert(dice.roll(steps.len() + 1), fault);
        }
    }
    if dice.roll(4) == 0 {
        steps.insert(dice.roll(steps.len() + 1), Step::Stop);
    }
    if dice.roll(10) == 0 {
        steps.insert(dice.roll(steps.len() + 1), Step::Error);
    }
    steps
}

#[test]
fn random_stories_never_play_a_foreign_sample_and_always_come_back() {
    let mut stage = stage();
    let mut other = connect(stage.addr);
    subscribe(&mut other, 4);
    let mut turn = 0;
    let (mut clean, mut broken) = (0, 0);
    for seed in [1, 7, 42, 0x5eed] {
        let mut dice = Dice(seed);
        for _ in 0..40 {
            turn += 1;
            let value = 30_000 - 100 * turn;
            let steps = story(&mut dice);
            let context = format!("seed {seed}, turn {turn}: {steps:?}");
            listening(&stage.voice, &mut stage.client);
            let mut finished = Vec::new();
            let (mut thinks, mut open, mut closed) = (false, false, false);
            let (mut stopped, mut run_over, mut answered) = (false, false, false);
            let mut accepted = 0;
            for step in &steps {
                match step {
                    Step::Thinks => {
                        event(&mut stage.client, EVENT_TTS_START);
                        thinks = true;
                    }
                    Step::Opens => {
                        opens(&mut stage.client);
                        open |= thinks;
                    }
                    Step::Sound => {
                        let allowed = open && !closed && !stopped;
                        accepted += usize::from(allowed);
                        let sample = if allowed { value } else { FOREIGN };
                        sound(&mut stage.client, &piece(sample));
                    }
                    Step::Closes => {
                        closes(&mut stage.client);
                        closed |= open;
                    }
                    Step::Answered => {
                        tts_end(&mut stage.client, "url", URL.as_bytes());
                        answered = thinks;
                    }
                    Step::RunEnd => {
                        event(&mut stage.client, EVENT_RUN_END);
                        run_over = true;
                    }
                    Step::Odd => sound(&mut stage.client, &[0x80; 3]),
                    Step::Stranger => {
                        finished.extend(stage.drain());
                        opens(&mut other);
                        foreign(&mut other);
                        closes(&mut other);
                        sync(&mut other);
                    }
                    Step::Stop => {
                        finished.extend(stage.drain());
                        stage.voice.stop();
                        stopped = true;
                    }
                    Step::Error => {
                        event(&mut stage.client, EVENT_ERROR);
                        stopped |= !run_over;
                    }
                }
            }
            finished.extend(stage.drain());
            if stage.voice.lock().speech.is_some() && !closed {
                stage.voice.stop();
            }
            stage.settle();
            finished.extend(stage.drain());
            let heard = stage.take();
            assert!(finished.len() <= 1, "{context}: {finished:?}");
            assert!(
                heard.iter().all(|sample| (0..=value).contains(sample)),
                "{context}"
            );
            if !stopped && closed && answered && accepted > 0 {
                assert_eq!(finished, [vec![8, 1]], "{context}");
                assert!(!heard.is_empty(), "{context}");
                clean += 1;
            } else {
                broken += 1;
            }
            assert!(!stage.voice.lock().responding, "{context}");
        }
    }
    assert!(clean >= 40 && broken >= 40, "{clean} {broken}");
    stage.a_clean_answer_is_heard(100);
}

#[test]
fn an_announcement_without_a_working_https_address_is_reported() {
    let mut stage = stage();
    announce(
        &mut stage.client,
        "http://192.0.2.7:8123/api/tts_proxy/x.wav",
        "",
        false,
    );
    stage.not_played();
    assert_eq!(stage.player.notice(), Notice::NoHttps);
    stage.a_clean_answer_is_heard(7);
    assert_eq!(stage.player.notice(), Notice::NoHttps);
}

#[test]
fn the_first_announcement_after_a_connection_is_reported_when_it_is_mp3() {
    let mp3 = crate::http_source::tests::serve(|mut s| {
        let _ =
            std::io::Write::write_all(&mut s, b"HTTP/1.1 200 OK\r\n\r\nID3\x04\0\0\0\0\0\0\0\0\0");
    });
    let mut stage = stage_with(timing(), &[mp3.addr], true);
    announce(
        &mut stage.client,
        &crate::announce::tests::url(mp3.addr),
        "",
        false,
    );
    stage.not_played();
    assert_eq!(stage.player.notice(), Notice::NotWav);
    stage.settle();
    assert!(stage.take().is_empty());
}

#[cfg(feature = "simulated-peripherals")]
#[test]
fn a_follow_up_waits_for_the_last_sample_from_the_connection() {
    let mut stage = stage();
    stage.voice.set_ring(true);
    assert!(stage.voice.offer_follow_up());
    let _keeper = super::follow_up::Keeper::new(&stage.voice);
    stage.ear.held.store(true, Ordering::SeqCst);
    listening(&stage.voice, &mut stage.client);
    said(
        &mut stage.client,
        crate::voice::follow_up::EVENT_INTENT_END,
        "continue_conversation",
        b"1",
    );
    event(&mut stage.client, EVENT_TTS_START);
    opens(&mut stage.client);
    sound(&mut stage.client, &piece(100));
    ends_answer(&mut stage.client);
    closes(&mut stage.client);
    stage.wait_heard();
    thread::sleep(Duration::from_millis(200));
    stage.client.send(PING, &[]);
    loop {
        let (kind, payload) = stage.client.receive().expect("connection closed");
        if kind == PONG {
            break;
        }
        assert_ne!(kind, RESPONSE_FINISHED);
        assert!(
            kind != RUN_REQUEST || payload.is_empty(),
            "a run was opened"
        );
    }
    stage.ear.held.store(false, Ordering::SeqCst);
    stage.played();
    assert_eq!(stage.client.expect(RUN_REQUEST), run_request(None));
}
