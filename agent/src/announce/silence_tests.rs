use super::{
    Order, Outcome, Player,
    tests::{chunked, short_desk, url, wait_media_idle},
};
use crate::{
    alsa::{EPIPE, Pcm, State},
    dl2::{self, Dl2},
    http_source::{
        Limits,
        tests::{Script, origin, serve_within},
    },
    output::{Output, Playback, Transport},
    pcm::Sink,
    speaker::{BUFFER_FRAMES, Board, Ceiling, Opening, Speaker},
    timers::{Chimer, Sound},
    wav::tests::header,
};
use std::{
    collections::VecDeque,
    net::TcpStream,
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

const STUCK_ABOVE: i16 = 63;
const STUCK_FRAMES: usize = 96 * 256;
const BUFFER: usize = BUFFER_FRAMES as usize;
const LEVEL: i16 = 10_000;
const SWING: usize = 1_000;
const STEP: i32 = 12;

#[derive(Default)]
struct Amplifier {
    queue: VecDeque<i16>,
    heard: Vec<i16>,
    stuck: usize,
    fault: bool,
    on: bool,
    state: Option<State>,
    at: Option<Instant>,
    opens: usize,
    underruns: usize,
    zeros_after: bool,
    first: Vec<Option<Instant>>,
}

impl Amplifier {
    fn hear(&mut self, sample: i16) {
        let same = self.heard.last() == Some(&sample) && sample.abs() > STUCK_ABOVE;
        self.stuck = if same { self.stuck + 1 } else { 0 };
        self.fault |= self.stuck >= STUCK_FRAMES;
        self.heard.push(sample);
        if sample != 0
            && let Some(first) = self.first.last_mut()
            && first.is_none()
        {
            *first = self.at;
        }
    }

    fn advance(&mut self) {
        let now = Instant::now();
        let Some(at) = self.at else {
            return;
        };
        let frames = (now - at).as_micros() as usize * 96 / 1000;
        self.at = Some(at + Duration::from_micros(frames as u64 * 1000 / 96));
        for _ in 0..frames {
            let sample = match self.queue.pop_front() {
                Some(sample) => sample,
                None => {
                    if self.state == Some(State::Running) {
                        self.state = Some(State::Xrun);
                        self.underruns += 1;
                    }
                    if self.zeros_after {
                        0
                    } else {
                        self.heard.last().copied().unwrap_or(0)
                    }
                }
            };
            self.hear(sample);
        }
    }
}

type Bench = Arc<Mutex<Amplifier>>;

fn look(bench: &Bench) -> MutexGuard<'_, Amplifier> {
    let mut amplifier = bench.lock().unwrap();
    amplifier.advance();
    amplifier
}

struct Line(Bench);

impl Pcm for Line {
    fn prepare(&mut self) -> Result<(), i32> {
        look(&self.0).state = Some(State::Prepared);
        Ok(())
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        let mut amplifier = look(&self.0);
        if amplifier.state == Some(State::Xrun) {
            return Err(EPIPE);
        }
        let room = BUFFER - amplifier.queue.len();
        let frames = pcm.as_chunks::<4>().0;
        let taken = frames.len().min(room);
        for frame in &frames[..taken] {
            let sample = i16::from_le_bytes([frame[0], frame[1]]);
            amplifier.queue.push_back(sample);
        }
        if amplifier.state == Some(State::Prepared) && amplifier.queue.len() == BUFFER {
            amplifier.state = Some(State::Running);
            amplifier.at = Some(Instant::now());
        }
        Ok(taken)
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        thread::sleep(limit.min(Duration::from_millis(5)));
        Ok(true)
    }

    fn queued(&mut self) -> Result<u64, i32> {
        Ok(look(&self.0).queue.len() as u64)
    }

    fn state(&mut self) -> State {
        look(&self.0).state.unwrap_or(State::Setup)
    }

    fn drain(&mut self) -> Result<(), i32> {
        let mut amplifier = look(&self.0);
        if amplifier.at.is_none() {
            amplifier.at = Some(Instant::now());
        }
        amplifier.state = Some(if amplifier.queue.is_empty() {
            State::Setup
        } else {
            State::Draining
        });
        Ok(())
    }

    fn halt(&mut self) -> Result<(), i32> {
        look(&self.0).state = Some(State::Setup);
        Ok(())
    }

    fn now(&mut self) -> Duration {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        BASE.get_or_init(Instant::now).elapsed()
    }

    fn sleep(&mut self, span: Duration) {
        thread::sleep(span);
        let mut amplifier = look(&self.0);
        if amplifier.state == Some(State::Draining) && amplifier.queue.is_empty() {
            amplifier.state = Some(State::Setup);
        }
    }
}

struct Table(Bench);

impl Board for Table {
    type Pcm = Line;

    fn verify(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn disarm(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn arm(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn open(&mut self) -> Result<Line, Opening> {
        let mut amplifier = look(&self.0);
        amplifier.opens += 1;
        amplifier.first.push(None);
        amplifier.on = true;
        Ok(Line(Arc::clone(&self.0)))
    }

    fn close(&mut self, _: Line) -> Result<(), String> {
        let mut amplifier = look(&self.0);
        amplifier.queue.clear();
        amplifier.at = None;
        amplifier.state = None;
        amplifier.on = false;
        Ok(())
    }

    fn fault(&mut self) -> bool {
        look(&self.0).fault
    }

    fn off(&mut self) -> bool {
        !look(&self.0).on
    }

    fn silence(&mut self) -> Result<(), String> {
        look(&self.0).on = false;
        Ok(())
    }
}

fn bench() -> (Bench, Speaker<Table, Ceiling>) {
    let bench = Bench::default();
    let speaker = Speaker::new(Table(Arc::clone(&bench)), Ceiling::new(-31).unwrap()).unwrap();
    (bench, speaker)
}

fn speech() -> Limits {
    Limits {
        stall: Duration::from_secs(2),
        ..Limits::speech()
    }
}

fn playing(addr: std::net::SocketAddr) -> (Bench, Player) {
    let (bench, speaker) = bench();
    (bench, over(addr, speaker))
}

fn over(addr: std::net::SocketAddr, speaker: Speaker<Table, Ceiling>) -> Player {
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    Player::new(
        vec![origin(addr)],
        speech(),
        Box::new(Dl2::new(speaker, Arc::clone(&output))),
        output,
        Box::new(|| false),
    )
    .with_desk(super::Desk {
        limits: speech(),
        ..short_desk(Box::new(|| false))
    })
}

fn wave(frames: usize, channels: usize) -> Vec<u8> {
    (0..frames)
        .flat_map(|frame| {
            let up = frame % (2 * SWING);
            let sample = LEVEL + up.min(2 * SWING - up) as i16;
            sample.to_le_bytes().repeat(channels)
        })
        .collect()
}

fn sound(stream: &mut TcpStream, millis: usize) {
    for piece in wave(48 * millis, 1).chunks(960) {
        chunked(stream, piece);
    }
}

fn with_gaps(gaps: &'static [u64], end_after: u64) -> Script {
    serve_within(Duration::from_secs(5), move |mut stream| {
        use std::io::Write;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(&mut stream, &header(48_000, 1, None));
        sound(&mut stream, 300);
        for gap in gaps {
            thread::sleep(Duration::from_millis(300 + gap));
            sound(&mut stream, 300);
        }
        thread::sleep(Duration::from_millis(end_after));
        let _ = stream.write_all(b"0\r\n\r\n");
    })
}

fn finished(player: &Player) -> super::Report {
    let started = Instant::now();
    loop {
        {
            let mut state = player.shared.lock();
            if state.current.is_none()
                && player
                    .shared
                    .workers
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == 0
                && let Some(report) = state.last.take()
            {
                return report;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(12), "no end");
        thread::sleep(Duration::from_millis(5));
    }
}

fn smooth(heard: &[i16]) {
    let edge = 96 * 5;
    let first = heard.iter().position(|sample| *sample != 0).unwrap();
    let last = heard.iter().rposition(|sample| *sample != 0).unwrap();
    for (at, pair) in heard[first + edge..last - edge].windows(2).enumerate() {
        let step = i32::from(pair[1]) - i32::from(pair[0]);
        assert!(step.abs() <= STEP, "a step of {step} at {at}");
    }
}

fn loud(heard: &[i16]) -> usize {
    heard
        .iter()
        .filter(|sample| sample.abs() > STUCK_ABOVE)
        .count()
        / 96
}

#[test]
fn a_second_without_sound_in_an_answer_does_not_trip_the_amplifier() {
    let script = with_gaps(&[1_000], 0);
    let (bench, player) = playing(script.addr);
    player.announce(&url(script.addr), Order::now()).unwrap();
    let report = finished(&player);
    assert!(player.shared.healthy(), "the speaker stopped for good");
    assert_eq!(report.outcome, Outcome::Finished);
    assert_eq!(report.frames, 48 * 600);
    let amplifier = look(&bench);
    assert!(!amplifier.fault);
    assert_eq!((amplifier.underruns, amplifier.opens), (0, 1 + 1));
}

#[test]
fn media_goes_on_through_gaps_without_a_click_or_an_underrun() {
    let script = with_gaps(
        &[1_000, 120, 120, 120, 120, 120, 120, 120, 120, 120, 120, 120],
        0,
    );
    let (bench, player) = playing(script.addr);
    player.play(&url(script.addr), Order::now()).unwrap();
    wait_within(&player, Duration::from_secs(12));
    assert!(player.shared.healthy(), "the speaker stopped for good");
    let amplifier = look(&bench);
    assert!(!amplifier.fault);
    assert_eq!((amplifier.underruns, amplifier.opens), (0, 1));
    smooth(&amplifier.heard);
    let loud = loud(&amplifier.heard);
    assert!((3_600..=3_950).contains(&loud), "{loud} ms of sound");
}

fn wait_within(player: &Player, limit: Duration) {
    let started = Instant::now();
    while player.shared.lock().deck.activity().is_some() {
        assert!(started.elapsed() < limit, "media did not end");
        thread::sleep(Duration::from_millis(5));
    }
    wait_media_idle(player);
}

#[test]
fn an_answer_without_data_ends_at_its_stall_limit_and_in_silence() {
    let script = with_gaps(&[], 4_000);
    let (bench, player) = playing(script.addr);
    let started = Instant::now();
    player.announce(&url(script.addr), Order::now()).unwrap();
    let report = finished(&player);
    assert_eq!(report.outcome, Outcome::Failed("stream stalled".into()));
    let lasted = started.elapsed();
    assert!(
        (Duration::from_millis(1_900)..Duration::from_millis(3_200)).contains(&lasted),
        "{lasted:?}"
    );
    assert!(player.shared.healthy());
    let amplifier = look(&bench);
    assert!(!amplifier.fault && !amplifier.on);
    assert_eq!(amplifier.underruns, 0);
}

#[test]
fn a_stop_during_the_silence_takes_effect_at_once() {
    let script = with_gaps(&[1_500], 0);
    let (bench, player) = playing(script.addr);
    player.announce(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(900));
    let asked = Instant::now();
    player.stop();
    let report = finished(&player);
    assert!(asked.elapsed() < Duration::from_millis(150));
    assert_eq!(report.outcome, Outcome::Stopped);
    assert!(!look(&bench).on);
}

#[test]
fn a_pause_during_the_silence_switches_off_and_the_rest_plays_later() {
    let script = with_gaps(&[700], 0);
    let (bench, player) = playing(script.addr);
    player.play(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(700));
    let asked = Instant::now();
    player.transport(Transport::Pause);
    while look(&bench).on {
        assert!(asked.elapsed() < Duration::from_millis(150), "still on");
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(600));
    assert!(!look(&bench).on);
    player.transport(Transport::Play);
    wait_within(&player, Duration::from_secs(5));
    let amplifier = look(&bench);
    assert_eq!((amplifier.underruns, amplifier.opens), (0, 2));
    let loud = loud(&amplifier.heard);
    assert!((540..=610).contains(&loud), "{loud} ms of sound");
}

fn alarm_after(sound_for: usize, wait: u64) -> Duration {
    let script = serve_within(Duration::from_secs(5), move |mut stream| {
        use std::io::Write;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(&mut stream, &header(48_000, 1, None));
        sound(&mut stream, sound_for);
        thread::sleep(Duration::from_millis(1_500));
    });
    let (bench, player) = playing(script.addr);
    look(&bench).zeros_after = true;
    player.play(&url(script.addr), Order::now()).unwrap();
    let started = Instant::now();
    while look(&bench).heard.iter().all(|sample| *sample == 0) {
        assert!(started.elapsed() < Duration::from_secs(3), "no sound");
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(wait));
    let asked = Instant::now();
    player.chime(Sound::Finished(0), false, false).ok().unwrap();
    thread::sleep(Duration::from_millis(700));
    let rang = look(&bench).first.last().copied().flatten();
    player.close();
    rang.expect("no alarm") - asked
}

#[test]
fn an_alarm_in_a_gap_rings_sooner_than_over_music() {
    let middle = |sound_for, wait| {
        let mut times: Vec<_> = (0..5)
            .map(|round| alarm_after(sound_for, wait + round))
            .collect();
        times.sort_unstable();
        times[2]
    };
    let over_music = middle(1_500, 400);
    for wait in [400, 700] {
        let in_gap = middle(300, wait);
        assert!(in_gap < over_music, "{in_gap:?} and {over_music:?}");
    }
}

#[test]
fn a_stream_that_ends_after_silence_is_no_gap() {
    for media in [true, false] {
        let script = with_gaps(&[], 700);
        let (bench, speaker) = bench();
        let filled = speaker.filled();
        let player = over(script.addr, speaker);
        if media {
            player.play(&url(script.addr), Order::now()).unwrap();
            wait_within(&player, Duration::from_secs(5));
        } else {
            player.announce(&url(script.addr), Order::now()).unwrap();
            assert_eq!(finished(&player).outcome, Outcome::Finished);
        }
        let lines = filled.lock().unwrap().clone();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}");
        };
        assert!(
            line.starts_with("filled ") && line.ends_with(" ms before the end"),
            "{line}"
        );
        let amplifier = look(&bench);
        assert_eq!(amplifier.underruns, 0);
        assert!(!amplifier.fault && !amplifier.on);
    }
}

#[test]
fn a_fault_during_the_silence_switches_off_within_a_piece() {
    let script = with_gaps(&[1_500], 0);
    let (bench, player) = playing(script.addr);
    player.play(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(900));
    look(&bench).fault = true;
    let started = Instant::now();
    while look(&bench).on || player.shared.healthy() {
        assert!(started.elapsed() < Duration::from_millis(80), "still on");
        thread::sleep(Duration::from_millis(1));
    }
    assert!(player.play(&url(script.addr), Order::now()).is_err());
}

#[test]
fn a_mute_during_the_silence_holds_when_the_sound_comes_back() {
    let script = with_gaps(&[700], 0);
    let (bench, player) = playing(script.addr);
    player.play(&url(script.addr), Order::now()).unwrap();
    thread::sleep(Duration::from_millis(700));
    player.shared.output.set_muted(true, "test");
    let before = look(&bench).heard.len();
    wait_within(&player, Duration::from_secs(5));
    let amplifier = look(&bench);
    assert_eq!(amplifier.opens, 1);
    assert!(amplifier.heard.len() > before + 96 * 500);
    assert!(amplifier.heard[before..].iter().all(|sample| *sample == 0));
}

#[test]
fn a_held_up_process_is_still_an_underrun_and_the_silence_covers_the_new_start() {
    let cancel = AtomicBool::new(false);
    let (bench, mut speaker) = bench();
    let sound = |millis: usize| wave(96 * millis, 2);
    speaker.begin(dl2::FORMAT);
    assert!(speaker.write(&sound(200), &cancel));
    thread::sleep(Duration::from_millis(200));
    assert!(speaker.write(&sound(20), &cancel));
    assert_eq!(speaker.underruns().len(), 1);
    assert!(!speaker.started());
    for _ in 0..30 {
        assert!(speaker.keep(&cancel));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(speaker.started());
    assert!(speaker.write(&sound(200), &cancel));
    assert!(speaker.drain(&cancel));
    let amplifier = look(&bench);
    assert_eq!(speaker.underruns().len() + 1, amplifier.opens);
    assert!(!amplifier.fault);
}

#[test]
fn a_late_end_is_no_gap_and_stays_short() {
    let cancel = AtomicBool::new(false);
    let (bench, mut speaker) = bench();
    speaker.begin(dl2::FORMAT);
    assert!(speaker.write(&wave(96 * 200, 2), &cancel));
    let written = Instant::now();
    while written.elapsed() < Duration::from_millis(150) {
        assert!(speaker.keep(&cancel));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(speaker.drain(&cancel));
    assert!(written.elapsed() < Duration::from_millis(200));
    let amplifier = look(&bench);
    assert_eq!((amplifier.underruns, amplifier.opens), (0, 1));
    let filled = speaker.filled();
    let lines = filled.lock().unwrap();
    let [line] = lines.as_slice() else {
        panic!("{lines:?}");
    };
    assert!(
        line.starts_with("filled ") && line.ends_with(" ms before the end"),
        "{line}"
    );
}

#[test]
fn nothing_is_filled_before_the_sound_starts_or_while_enough_waits() {
    let cancel = AtomicBool::new(false);
    let (bench, mut speaker) = bench();
    assert!(speaker.keep(&cancel));
    speaker.begin(dl2::FORMAT);
    assert!(speaker.keep(&cancel));
    assert!(speaker.write(&wave(96 * 40, 2), &cancel));
    for _ in 0..20 {
        assert!(speaker.keep(&cancel));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!speaker.started());
    assert_eq!(look(&bench).queue.len(), 96 * 40);
    assert!(speaker.write(&wave(96 * 40, 2), &cancel));
    for _ in 0..4 {
        assert!(speaker.keep(&cancel));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(speaker.write(&wave(96 * 80, 2), &cancel));
    assert!(speaker.drain(&cancel));
    assert!(speaker.filled().lock().unwrap().is_empty());
    let heard = &look(&bench).heard;
    let sound = heard.iter().filter(|sample| **sample != 0).count();
    assert_eq!(sound, 96 * 160);
    let sent = [40, 40, 80].map(|millis| wave(96 * millis, 2)).concat();
    let wanted = Ceiling::new(-31).unwrap().apply(&sent);
    let wanted = wanted.as_chunks::<4>().0.iter();
    assert!(
        wanted
            .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
            .eq(heard[..96 * 160].iter().copied())
    );
}
