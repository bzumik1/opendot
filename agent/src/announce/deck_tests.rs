use super::{super::tests::*, *};
use crate::{
    ceiling::{Ceiling, PEAK},
    dl2::Dl2,
    http_source::{
        Origin,
        tests::{origin, quick, read_request},
    },
    output::{Level, Output, Playback},
    proto::Message,
    speech::{Speaker, Ticket},
    timers::{self, Chimer, Parts, RING_LIMIT, Sound, Timers, tests::message},
    voice::{Mute, Voice},
    wav::tests::header,
};
use std::{
    cell::Cell,
    io::Write,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Mutex, OnceLock, atomic::AtomicUsize},
};

#[path = "burst_tests.rs"]
mod burst;

#[path = "rejoin_tests.rs"]
mod rejoin;

const RATE: usize = 48_000;
const FADE_IN: usize = RATE / 5;
const FADE_OUT: usize = RATE / 50;

type Handler = Box<dyn Fn(&str, TcpStream) + Send + Sync>;

struct Shop {
    addr: SocketAddr,
    paths: Arc<Mutex<Vec<String>>>,
    open: Arc<AtomicUsize>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Shop {
    fn new(respond: impl Fn(&str, TcpStream) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let respond: Arc<Handler> = Arc::new(Box::new(respond));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let open = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let (seen, count, stop) = (Arc::clone(&paths), Arc::clone(&open), Arc::clone(&done));
        let thread = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let (respond, seen, count) =
                    (Arc::clone(&respond), Arc::clone(&seen), Arc::clone(&count));
                count.fetch_add(1, Ordering::SeqCst);
                thread::spawn(move || {
                    let head = read_request(&mut stream);
                    let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                    seen.lock().unwrap().push(path.clone());
                    respond(&path, stream);
                    count.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            addr,
            paths,
            open,
            done,
            thread: Some(thread),
        }
    }

    fn url(&self, name: &str) -> String {
        format!("http://{}/announce/{name}", self.addr)
    }

    fn paths(&self) -> Vec<String> {
        let paths = self.paths.lock().unwrap();
        paths
            .iter()
            .map(|path| path.trim_start_matches("/announce/").to_string())
            .collect()
    }

    fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
struct Take {
    format: Format,
    samples: Vec<i16>,
    begun: Instant,
    last: Instant,
    drained: bool,
    discarded: bool,
}

#[derive(Default)]
struct Booth {
    takes: Mutex<Vec<Take>>,
    microphone: AtomicBool,
    trespasses: AtomicUsize,
    unhealthy: AtomicBool,
    panics: AtomicBool,
}

impl Booth {
    fn takes(&self) -> Vec<Take> {
        self.takes.lock().unwrap().clone()
    }

    fn samples(&self) -> Vec<i16> {
        self.takes()
            .into_iter()
            .flat_map(|take| take.samples)
            .collect()
    }

    fn count(&self) -> usize {
        let takes = self.takes.lock().unwrap();
        takes.iter().map(|take| take.samples.len()).sum()
    }
}

struct Stage {
    booth: Arc<Booth>,
    clock: super::super::SoftwareSink,
}

impl Stage {
    fn new(booth: &Arc<Booth>) -> Self {
        Self {
            booth: Arc::clone(booth),
            clock: super::super::SoftwareSink::new(Duration::from_millis(10)),
        }
    }
}

impl Sink for Stage {
    fn begin(&mut self, format: Format) {
        self.clock.begin(format);
        self.booth.takes.lock().unwrap().push(Take {
            format,
            samples: Vec::new(),
            begun: Instant::now(),
            last: Instant::now(),
            drained: false,
            discarded: false,
        });
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        assert!(!self.booth.panics.load(Ordering::SeqCst), "a broken sink");
        let written = self.clock.write(pcm, cancel);
        if self.booth.microphone.load(Ordering::SeqCst) {
            self.booth.trespasses.fetch_add(1, Ordering::SeqCst);
        }
        let mut takes = self.booth.takes.lock().unwrap();
        let take = takes.last_mut().expect("a write before a begin");
        let samples = pcm.as_chunks::<2>().0;
        take.samples
            .extend(samples.iter().map(|sample| i16::from_le_bytes(*sample)));
        take.last = Instant::now();
        written
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        let drained = self.clock.drain(cancel);
        if let Some(take) = self.booth.takes.lock().unwrap().last_mut() {
            take.drained = drained;
            take.last = Instant::now();
        }
        drained
    }

    fn discard(&mut self) {
        self.clock.discard();
        if let Some(take) = self.booth.takes.lock().unwrap().last_mut() {
            take.discarded = true;
        }
    }

    fn healthy(&self) -> bool {
        !self.booth.unhealthy.load(Ordering::SeqCst)
    }
}

struct Rig {
    player: Arc<Player>,
    output: Arc<Output>,
    engaged: Arc<AtomicBool>,
    booth: Arc<Booth>,
}

impl Rig {
    fn new(shop: &Shop) -> Self {
        Self::paced(shop, short_pace())
    }

    fn paced(shop: &Shop, pace: Pace) -> Self {
        let engaged = Arc::new(AtomicBool::new(false));
        let input = Arc::clone(&engaged);
        Self::with(
            shop,
            pace,
            engaged,
            Box::new(move || input.load(Ordering::SeqCst)),
        )
    }

    fn with(shop: &Shop, pace: Pace, engaged: Arc<AtomicBool>, asks: Engaged) -> Self {
        Self::over(origin(shop.addr), pace, engaged, asks)
    }

    fn over(origin: Origin, pace: Pace, engaged: Arc<AtomicBool>, asks: Engaged) -> Self {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let booth = Arc::new(Booth::default());
        let input = Arc::clone(&engaged);
        let player = Player::new(
            vec![origin],
            quick(),
            Box::new(Stage::new(&booth)),
            Arc::clone(&output),
            Box::new(move || input.load(Ordering::SeqCst)),
        )
        .with_desk(Desk {
            origins: Vec::new(),
            limits: quick(),
            pace,
            engaged: asks,
        });
        Self {
            player: Arc::new(player),
            output,
            engaged,
            booth,
        }
    }

    fn play(&self, url: &str) {
        self.player.play(url, Order::now()).unwrap();
    }

    fn enqueue(&self, url: &str) {
        self.player.enqueue(url, Order::now()).unwrap();
    }

    fn wait(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "timeout: {what}"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn sounds(&self, samples: usize) {
        let from = self.booth.count();
        self.wait("sound", |rig| rig.booth.count() >= from + samples);
    }

    fn silent(&self, span: Duration) {
        let count = self.booth.count();
        thread::sleep(span);
        assert_eq!(self.booth.count(), count);
    }

    fn listen(&self) {
        self.engaged.store(true, Ordering::SeqCst);
        self.player.interrupt();
        let asked = Instant::now();
        self.wait("quiet", |rig| rig.player.quiet());
        assert!(
            asked.elapsed() < Duration::from_millis(150),
            "{:?}",
            asked.elapsed()
        );
    }

    fn release(&self) {
        self.engaged.store(false, Ordering::SeqCst);
    }

    fn idle(&self) {
        wait_media_idle(&self.player);
    }

    fn activity(&self) -> Activity {
        self.output.activity()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.player.close();
        let closed = self
            .player
            .wait_closed(Instant::now() + Duration::from_secs(2));
        if !thread::panicking() && self.player.healthy() {
            assert!(closed, "the threads did not end");
        }
    }
}

fn ramp(frames: usize) -> Vec<i16> {
    (0..frames)
        .map(|frame| 5_000 + (frame % 20_000) as i16)
        .collect()
}

fn bytes(samples: &[i16]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect()
}

fn ok(stream: &mut TcpStream, rate: u32) {
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
    let _ = stream.write_all(&header(rate, 1, None));
}

fn file(stream: &mut TcpStream, samples: &[i16]) {
    ok(stream, 48_000);
    let _ = stream.write_all(&bytes(samples));
}

fn endless(mut stream: TcpStream) {
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
    chunked(&mut stream, &header(48_000, 1, None));
    let piece = constant(10_000, 4800);
    while write!(stream, "{:x}\r\n", piece.len()).is_ok()
        && stream.write_all(&piece).is_ok()
        && stream.write_all(b"\r\n").is_ok()
    {}
}

fn ticket() -> Arc<Ticket> {
    let (_, waker) = std::os::unix::net::UnixStream::pair().unwrap();
    Ticket::new(Arc::new(waker))
}

fn close_to_source(takes: &[Take], source: &[i16]) {
    let heard: Vec<i16> = takes.iter().flat_map(|take| take.samples.clone()).collect();
    assert_eq!(heard.len(), source.len(), "samples were lost or repeated");
    let mut position = 0;
    for (number, take) in takes.iter().enumerate() {
        let from = if number == 0 { 0 } else { FADE_IN };
        let until = if number + 1 == takes.len() {
            take.samples.len()
        } else {
            take.samples.len() - FADE_OUT.min(take.samples.len())
        };
        for index in 0..take.samples.len() {
            let (heard, wanted) = (take.samples[index], source[position + index]);
            if (from..until).contains(&index) {
                assert_eq!(heard, wanted, "take {number}, frame {index}");
            } else {
                assert!(
                    (0..=wanted).contains(&heard),
                    "take {number}, frame {index}"
                );
            }
        }
        if number > 0 && !take.samples.is_empty() {
            assert!(take.samples[0] < 100, "take {number} starts loud");
        }
        if number + 1 < takes.len() {
            assert_eq!(*take.samples.last().unwrap(), 0, "take {number} ends loud");
            assert!(take.drained && !take.discarded);
        }
        position += take.samples.len();
    }
}

#[test]
fn a_voice_run_fades_the_media_out_and_it_goes_on_with_the_next_sample() {
    let source = ramp(RATE * 3 / 2);
    let sent = source.clone();
    let shop = Shop::new(move |_, mut stream| file(&mut stream, &sent));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(9_600);
    for _ in 0..2 {
        rig.listen();
        assert!(!rig.player.playing());
        rig.silent(Duration::from_millis(100));
        assert_eq!(rig.activity(), Activity::Playing);
        let ended = rig.booth.takes().last().unwrap().last;
        let released = Instant::now();
        rig.release();
        let count = rig.booth.takes().len();
        rig.wait("resume", |rig| rig.booth.takes().len() > count);
        let begun = rig.booth.takes().last().unwrap().begun;
        assert!(begun - released >= Duration::from_millis(40) && begun > ended);
        rig.sounds(FADE_IN + 4_800);
    }
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 3);
    close_to_source(&takes, &source);
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_user_pause_keeps_the_stream_and_play_goes_on_with_the_next_sample() {
    let source = ramp(RATE);
    let sent = source.clone();
    let shop = Shop::new(move |_, mut stream| file(&mut stream, &sent));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(4_800);
    rig.player.transport(Transport::Pause);
    assert_eq!(rig.activity(), Activity::Paused);
    rig.wait("quiet", |rig| rig.player.quiet());
    rig.silent(Duration::from_millis(120));
    rig.player.transport(Transport::Pause);
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    assert_eq!(rig.activity(), Activity::Playing);
    rig.sounds(FADE_IN);
    rig.player.transport(Transport::Toggle);
    assert_eq!(rig.activity(), Activity::Paused);
    rig.wait("quiet", |rig| rig.player.quiet());
    rig.player.transport(Transport::Toggle);
    rig.idle();
    close_to_source(&rig.booth.takes(), &source);
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_transport_without_media_changes_nothing() {
    let shop = Shop::new(|_, stream| endless(stream));
    let rig = Rig::new(&shop);
    for transport in [
        Transport::Play,
        Transport::Pause,
        Transport::Toggle,
        Transport::ClearPlaylist,
    ] {
        rig.player.transport(transport);
        assert_eq!(rig.activity(), Activity::Idle);
    }
    rig.player.stop();
    assert!(rig.player.quiet() && shop.paths().is_empty());
}

#[test]
fn a_pause_or_a_stop_during_a_voice_run_wins_over_the_resume() {
    let shop = Shop::new(|_, stream| endless(stream));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.listen();
    rig.player.transport(Transport::Pause);
    assert_eq!(rig.activity(), Activity::Paused);
    rig.release();
    rig.silent(Duration::from_millis(200));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.sounds(2_400);

    rig.listen();
    rig.release();
    thread::sleep(Duration::from_millis(30));
    rig.player.transport(Transport::Pause);
    rig.silent(Duration::from_millis(200));
    rig.player.transport(Transport::Play);
    rig.sounds(2_400);

    rig.listen();
    rig.player.stop();
    assert_eq!(rig.activity(), Activity::Idle);
    rig.release();
    rig.silent(Duration::from_millis(200));
    rig.idle();
    rig.wait("close", |_| shop.open() == 0);
}

#[test]
fn play_during_a_voice_run_waits_for_its_end() {
    let shop = Shop::new(|_, stream| endless(stream));
    let rig = Rig::new(&shop);
    rig.engaged.store(true, Ordering::SeqCst);
    rig.play(&shop.url("a.wav"));
    assert_eq!(rig.activity(), Activity::Playing);
    rig.player.transport(Transport::Pause);
    rig.player.transport(Transport::Play);
    rig.silent(Duration::from_millis(150));
    assert!(shop.paths().is_empty(), "nothing is fetched during the run");
    rig.release();
    rig.sounds(2_400);
    assert_eq!(shop.paths(), ["a.wav"]);
}

#[test]
fn a_run_that_starts_between_the_look_and_the_claim_gets_silence() {
    let shop = Shop::new(|_, stream| endless(stream));
    let engaged = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(AtomicUsize::new(0));
    let (state, count) = (Arc::clone(&engaged), Arc::clone(&asked));
    let rig = Rig::with(
        &shop,
        short_pace(),
        engaged,
        Box::new(move || {
            if count.fetch_add(1, Ordering::SeqCst) == 2 {
                state.store(true, Ordering::SeqCst);
            }
            state.load(Ordering::SeqCst)
        }),
    );
    rig.play(&shop.url("a.wav"));
    rig.wait("the claim", |_| asked.load(Ordering::SeqCst) > 4);
    assert!(rig.player.quiet());
    rig.silent(Duration::from_millis(100));
    assert!(rig.booth.takes().is_empty());
    let released = Instant::now();
    rig.release();
    rig.sounds(2_400);
    assert!(rig.booth.takes()[0].begun - released >= Duration::from_millis(40));
}

#[test]
fn a_run_that_is_seen_only_at_the_claim_still_gets_the_settle() {
    let shop = Shop::new(|_, stream| endless(stream));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let looks = Arc::clone(&seen);
    let rig = Rig::with(
        &shop,
        short_pace(),
        Arc::default(),
        Box::new(move || {
            let mut looks = looks.lock().unwrap();
            looks.push(Instant::now());
            looks.len() == 3
        }),
    );
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    let claimed = seen.lock().unwrap()[2];
    assert!(rig.booth.takes()[0].begun - claimed >= Duration::from_millis(40));
}

#[test]
fn no_sample_is_written_while_the_microphone_is_open() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; 480]);
        } else {
            endless(stream);
        }
    });
    let pace = Pace {
        settle: Duration::ZERO,
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.sounds(960);
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                let _ = rig.player.announce(&shop.url("speech.wav"), Order::now());
                thread::sleep(Duration::from_millis(7));
                rig.player.transport(Transport::Toggle);
                rig.player.transport(Transport::Toggle);
            }
        });
        for round in 0..60u64 {
            rig.engaged.store(true, Ordering::SeqCst);
            rig.player.interrupt();
            let started = Instant::now();
            while !rig.player.quiet() {
                assert!(started.elapsed() < Duration::from_secs(3), "never quiet");
                thread::sleep(Duration::from_micros(200));
            }
            rig.booth.microphone.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(3 + round % 5));
            rig.booth.microphone.store(false, Ordering::SeqCst);
            rig.engaged.store(false, Ordering::SeqCst);
            thread::sleep(Duration::from_micros(700 * (round % 23)));
        }
        done.store(true, Ordering::SeqCst);
    });
    assert_eq!(rig.booth.trespasses.load(Ordering::SeqCst), 0);
    rig.sounds(2_400);
    assert_eq!(rig.activity(), Activity::Playing);
}

#[test]
fn an_announcement_over_paused_media_leaves_it_paused() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; 4_800]);
        } else {
            endless(stream);
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.player.transport(Transport::Pause);
    rig.wait("quiet", |rig| rig.player.quiet());
    let count = rig.booth.takes().len();
    rig.player
        .announce(&shop.url("speech.wav"), Order::now())
        .unwrap();
    while !rig.player.quiet() {
        assert_eq!(rig.activity(), Activity::Paused);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rig.booth.takes().len(), count + 2);
    rig.silent(Duration::from_millis(150));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.sounds(2_400);
}

#[test]
fn only_a_finished_timer_interrupts_media_and_the_media_goes_on_after_it() {
    let source = ramp(RATE);
    let sent = source.clone();
    let shop = Shop::new(move |_, mut stream| file(&mut stream, &sent));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(9_600);
    for sound in [Sound::Ack, Sound::Started, Sound::Cancelled] {
        assert_eq!(
            rig.player
                .chime(sound, false, false)
                .map_err(|refusal| refusal.reason),
            Err("the output is in use".into())
        );
    }
    rig.player.chime(Sound::Finished(0), false, false).unwrap();
    assert_eq!(rig.activity(), Activity::Playing);
    assert_eq!(
        rig.player
            .chime(Sound::Finished(0), true, false)
            .map_err(|refusal| refusal.reason),
        Err("another sound is playing".into())
    );
    rig.idle();
    let mut takes = rig.booth.takes();
    assert_eq!(takes.len(), 3);
    assert_eq!(
        takes.remove(1).samples,
        crate::chime::samples(Sound::Finished(0))
    );
    close_to_source(&takes, &source);
}

#[test]
fn a_timer_cue_plays_over_paused_media_and_leaves_it_paused() {
    let shop = Shop::new(|_, stream| endless(stream));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.player.transport(Transport::Pause);
    rig.wait("quiet", |rig| rig.player.quiet());
    let count = rig.booth.takes().len();
    rig.player.chime(Sound::Started, false, false).unwrap();
    rig.wait("quiet", |rig| rig.player.quiet());
    assert_eq!(rig.booth.takes().len(), count + 1);
    rig.silent(Duration::from_millis(150));
    assert_eq!(rig.activity(), Activity::Paused);
}

#[test]
fn a_pause_that_gets_too_long_during_an_announcement_ends_after_it() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; RATE / 2]);
        } else {
            endless(stream);
        }
    });
    let pace = Pace {
        pause: Duration::from_millis(250),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.player.transport(Transport::Pause);
    rig.wait("quiet", |rig| rig.player.quiet());
    rig.player
        .announce(&shop.url("speech.wav"), Order::now())
        .unwrap();
    while !rig.player.quiet() {
        assert_eq!(rig.activity(), Activity::Paused);
        thread::sleep(Duration::from_millis(1));
    }
    rig.idle();
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 3);
    assert_eq!(takes[2].samples, vec![3_000; RATE / 2]);
    rig.wait("close", |_| shop.open() == 0);
    rig.player.transport(Transport::Play);
    rig.silent(Duration::from_millis(100));
}

#[test]
fn an_answer_and_the_run_around_it_are_one_hold() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; 4_800]);
        } else {
            endless(stream);
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.listen();
    let ticket = ticket();
    rig.player
        .speak(
            &[&shop.url("speech.wav")],
            Order::now(),
            ticket.completion(),
        )
        .unwrap();
    rig.wait("the answer", |_| ticket.played() == Some(true));
    assert_eq!(rig.booth.takes().len(), 2);
    rig.silent(Duration::from_millis(120));
    let answered = rig.booth.takes()[1].last;
    rig.release();
    rig.wait("resume", |rig| rig.booth.takes().len() == 3);
    let takes = rig.booth.takes();
    assert_eq!(takes[1].samples, vec![3_000; 4_800]);
    assert!(takes[2].begun - answered >= Duration::from_millis(160));
}

#[test]
fn a_late_answer_plays_to_its_end_and_music_held_too_long_ends_after_it() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; RATE]);
        } else {
            endless(stream);
        }
    });
    let pace = Pace {
        hold: Duration::from_secs(1),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.sounds(2_400);
    let held = Instant::now();
    rig.listen();
    thread::sleep(pace.hold / 4);
    let ticket = ticket();
    rig.player
        .speak(
            &[&shop.url("speech.wav")],
            Order::now(),
            ticket.completion(),
        )
        .unwrap();
    rig.wait("the answer", |_| ticket.played() == Some(true));
    assert!(held.elapsed() > pace.hold);
    rig.idle();
    assert!(rig.engaged.load(Ordering::SeqCst));
    rig.wait("close", |_| shop.open() == 0);
    rig.release();
    rig.silent(Duration::from_millis(150));
    assert_eq!(rig.activity(), Activity::Idle);
    let takes = rig.booth.takes();
    assert_eq!(takes.len(), 2);
    assert_eq!(takes[1].samples, vec![3_000; RATE]);
    assert_eq!(shop.paths(), ["a.wav", "speech.wav"]);
}

#[test]
fn speech_during_a_stalled_stream_starts_at_once_and_the_stream_goes_on() {
    let source = ramp(RATE / 2);
    let sent = source.clone();
    let shop = Shop::new(move |path, mut stream| {
        if path.ends_with("speech.wav") {
            file(&mut stream, &[3_000; 480]);
            return;
        }
        file(&mut stream, &sent[..9_600]);
        thread::sleep(Duration::from_millis(500));
        let _ = stream.write_all(&bytes(&sent[9_600..]));
    });
    let mut limits = quick();
    limits.stall = Duration::from_secs(2);
    let mut rig = Rig::new(&shop);
    let engaged = Arc::clone(&rig.engaged);
    let desk = Desk {
        origins: Vec::new(),
        limits,
        pace: short_pace(),
        engaged: Box::new(move || engaged.load(Ordering::SeqCst)),
    };
    Arc::get_mut(&mut rig.player).unwrap().desk = Arc::new(desk);
    rig.play(&shop.url("a.wav"));
    rig.wait("the stall", |rig| rig.booth.count() > 9_600 - 2_048);
    thread::sleep(Duration::from_millis(60));
    rig.listen();
    rig.release();
    rig.idle();
    let takes = rig.booth.takes();
    let heard = rig.booth.samples();
    assert_eq!(takes.len(), 2);
    assert_eq!(heard.len(), source.len());
    let first = takes[0].samples.len();
    assert!((9_600 - 2_047..=9_600).contains(&first), "{first}");
    assert_eq!(heard[..first], source[..first]);
    assert_eq!(heard[first + FADE_IN..], source[first + FADE_IN..]);
}

#[test]
fn a_stalled_stream_ends_and_the_next_one_plays() {
    let source = ramp(9_600);
    let sent = source.clone();
    let shop = Shop::new(move |path, mut stream| {
        if path.ends_with("stall.wav") {
            file(&mut stream, &[1_000; 2_400]);
            thread::sleep(Duration::from_millis(600));
        } else {
            file(&mut stream, &sent);
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("stall.wav"));
    rig.wait("the first audio", |rig| rig.booth.count() == 2_400);
    let started = Instant::now();
    rig.idle();
    assert!(started.elapsed() < Duration::from_millis(550));
    rig.play(&shop.url("a.wav"));
    rig.idle();
    assert_eq!(rig.booth.takes()[1].samples, source);
    assert!(rig.player.healthy());
}

#[test]
fn a_dripping_stream_counts_as_stalled() {
    let shop = Shop::new(|_, mut stream| {
        file(&mut stream, &[1_000; 2_400]);
        for _ in 0..30 {
            thread::sleep(quick().stall / 3);
            if stream.write_all(&1_000i16.to_le_bytes()).is_err() {
                return;
            }
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("drip.wav"));
    rig.sounds(2_048);
    let started = Instant::now();
    rig.idle();
    assert!(started.elapsed() < quick().stall * 3);
    assert!((2_400..2_410).contains(&rig.booth.count()));
    assert!(rig.player.healthy());
}

#[test]
fn a_stereo_hold_fades_for_the_whole_twenty_milliseconds() {
    let shop = Shop::new(|_, mut stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 2, None));
        while stream.write_all(&constant(10_000, 4_800)).is_ok() {}
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    for turn in 1..=5 {
        rig.sounds(FADE_IN * 2 + 9_600 + turn * 770);
        rig.listen();
        let takes = rig.booth.takes();
        let samples = &takes.last().unwrap().samples;
        let (steady, fade) = samples.split_at(samples.len() - FADE_OUT * 2);
        assert_eq!(steady.last(), Some(&10_000));
        assert!((9_900..10_000).contains(&fade[0]), "{}", fade[0]);
        assert!(fade.is_sorted_by(|a, b| a >= b));
        assert_eq!(fade.last(), Some(&0));
        rig.release();
        rig.wait("resume", |rig| rig.booth.takes().len() > takes.len());
    }
}

#[test]
fn a_run_that_ends_while_the_stream_opens_still_gets_its_pause() {
    let shop = Shop::new(|_, mut stream| {
        thread::sleep(Duration::from_millis(200));
        file(&mut stream, &ramp(4_800));
    });
    let settle = Duration::from_millis(400);
    let rig = Rig::paced(
        &shop,
        Pace {
            settle,
            ..short_pace()
        },
    );
    rig.play(&shop.url("a.wav"));
    rig.wait("the request", |_| shop.paths().len() == 1);
    rig.engaged.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(80));
    let released = Instant::now();
    rig.release();
    rig.wait("sound", |rig| rig.booth.count() > 0);
    assert!(rig.booth.takes()[0].begun - released >= settle);
    rig.idle();
}

#[test]
fn an_output_that_fails_during_a_pause_ends_the_media() {
    for user in [false, true] {
        let shop = Shop::new(|_, stream| endless(stream));
        let rig = Rig::new(&shop);
        rig.play(&shop.url("a.wav"));
        rig.enqueue(&shop.url("b.wav"));
        rig.sounds(960);
        if user {
            rig.player.transport(Transport::Pause);
            rig.wait("quiet", |rig| rig.player.quiet());
        } else {
            rig.listen();
        }
        rig.player.shared.fail_output();
        let failed = Instant::now();
        rig.wait("idle", |rig| rig.activity() == Activity::Idle);
        assert!(failed.elapsed() < Duration::from_secs(1));
        rig.wait("close", |_| shop.open() == 0);
        assert_eq!(shop.paths(), ["a.wav"]);
    }
}

#[test]
fn a_hold_does_not_count_as_a_stall() {
    let source = ramp(RATE * 2);
    let sent = source.clone();
    let shop = Shop::new(move |_, mut stream| file(&mut stream, &sent));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.listen();
    thread::sleep(quick().stall + Duration::from_millis(200));
    rig.release();
    rig.idle();
    close_to_source(&rig.booth.takes(), &source);
}

#[test]
fn a_pause_may_last_an_hour_and_an_automatic_hold_four_minutes() {
    assert_eq!(Pace::default().pause, Duration::from_secs(60 * 60));
    assert_eq!(Pace::default().hold, Duration::from_secs(240));
    assert!(Pace::default().hold < crate::timers::RING_LIMIT);
}

#[test]
fn a_hold_within_a_pause_neither_shortens_it_nor_starts_it_again() {
    let shop = Shop::new(|_, stream| endless(stream));
    let pace = Pace {
        pause: Duration::from_millis(2_000),
        hold: Duration::from_millis(200),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    let paused = Instant::now();
    rig.player.transport(Transport::Pause);
    thread::sleep(Duration::from_millis(1_000));
    rig.listen();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.activity(), Activity::Paused);
    let released = Instant::now();
    rig.release();
    rig.idle();
    assert!(paused.elapsed() >= pace.pause);
    assert!(released.elapsed() < pace.pause / 2);
}

#[test]
fn a_pause_during_a_hold_and_play_during_it_each_start_their_own_limit() {
    let shop = Shop::new(|_, stream| endless(stream));
    let pace = Pace {
        hold: Duration::from_millis(600),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.listen();
    rig.player.transport(Transport::Pause);
    thread::sleep(pace.hold * 2);
    assert_eq!(rig.activity(), Activity::Paused);
    let played = Instant::now();
    rig.player.transport(Transport::Play);
    rig.idle();
    assert!(played.elapsed() >= pace.hold);
    assert!(rig.engaged.load(Ordering::SeqCst));
}

#[test]
fn an_alarm_that_nobody_dismisses_ends_playing_music_and_keeps_paused_music() {
    let pace = Pace {
        pause: Duration::from_secs(60),
        hold: Duration::from_millis(600),
        ..short_pace()
    };
    for paused in [false, true] {
        let shop = Shop::new(|_, stream| endless(stream));
        let ringing = Arc::new(AtomicBool::new(false));
        let rings = Arc::clone(&ringing);
        let asks = Box::new(move || rings.load(Ordering::SeqCst));
        let rig = Rig::with(&shop, pace, Arc::default(), asks);
        rig.play(&shop.url("a.wav"));
        rig.enqueue(&shop.url("b.wav"));
        rig.sounds(2_400);
        if paused {
            rig.player.transport(Transport::Pause);
            rig.wait("quiet", |rig| rig.player.quiet());
        }
        let count = rig.booth.takes().len();
        let started = Instant::now();
        ringing.store(true, Ordering::SeqCst);
        let mut rings = 0;
        while rings < 3 || started.elapsed() < pace.hold * 2 {
            rings += 1;
            let ring = rig.player.chime(Sound::Finished(0), false, false).unwrap();
            thread::sleep(Duration::from_millis(300));
            rig.player.silence(ring.id);
            rig.wait("the end of a ring", |rig| {
                rig.player.shared.lock().current.is_none() && !rig.player.shared.busy()
            });
            thread::sleep(Duration::from_millis(100));
        }
        ringing.store(false, Ordering::SeqCst);
        let melody = crate::chime::samples(Sound::Finished(0));
        assert!(
            rig.booth.takes()[count..]
                .iter()
                .all(|take| melody.starts_with(&take.samples))
        );
        rig.silent(Duration::from_millis(200));
        assert_eq!(shop.paths(), ["a.wav"]);
        if paused {
            assert_eq!(rig.activity(), Activity::Paused);
            rig.player.transport(Transport::Play);
            rig.sounds(2_400);
        } else {
            rig.idle();
            rig.player.transport(Transport::Play);
            rig.silent(Duration::from_millis(200));
        }
    }
}

#[test]
fn a_long_pause_ends_the_media_and_closes_the_stream() {
    let shop = Shop::new(|_, stream| endless(stream));
    let pace = Pace {
        pause: Duration::from_millis(150),
        hold: Duration::from_millis(150),
        ..short_pace()
    };
    for engaged in [false, true] {
        let rig = Rig::paced(&shop, pace);
        rig.play(&shop.url("a.wav"));
        rig.enqueue(&shop.url("b.wav"));
        rig.sounds(2_400);
        let started = Instant::now();
        if engaged {
            rig.listen();
        } else {
            rig.player.transport(Transport::Pause);
        }
        rig.idle();
        assert!(started.elapsed() >= Duration::from_millis(150));
        rig.wait("close", |_| shop.open() == 0);
        rig.release();
        rig.player.transport(Transport::Play);
        rig.silent(Duration::from_millis(150));
        assert_eq!(rig.activity(), Activity::Idle);
    }
    assert_eq!(shop.paths(), ["a.wav", "a.wav"]);
}

#[test]
fn a_stream_that_ended_during_a_pause_still_plays_its_rest() {
    let source = ramp(24_000);
    let sent = source.clone();
    let shop = Shop::new(move |_, mut stream| file(&mut stream, &sent));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(2_400);
    rig.player.transport(Transport::Pause);
    rig.wait("quiet", |rig| rig.player.quiet());
    rig.wait("the server is done", |_| shop.open() == 0);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.idle();
    close_to_source(&rig.booth.takes(), &source);
}

#[test]
fn queued_items_play_in_order_without_an_idle_state_between_them() {
    let shop = Shop::new(|path, mut stream| {
        let level = i16::from(path.as_bytes()["/announce/".len()]) * 10;
        file(&mut stream, &vec![level; 7_200]);
    });
    let rig = Rig::new(&shop);
    rig.enqueue(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.enqueue(&shop.url("c.wav"));
    while rig.booth.count() < 3 * 7_200 {
        assert_eq!(rig.activity(), Activity::Playing);
        thread::sleep(Duration::from_micros(300));
    }
    rig.idle();
    assert_eq!(shop.paths(), ["a.wav", "b.wav", "c.wav"]);
    let levels: Vec<_> = rig
        .booth
        .takes()
        .iter()
        .map(|take| (take.samples[0], take.samples.len(), take.drained))
        .collect();
    assert_eq!(
        levels,
        [(970, 7_200, true), (980, 7_200, true), (990, 7_200, true)]
    );
}

#[test]
fn the_queue_is_bounded_and_clearing_it_keeps_the_current_item() {
    let shop = Shop::new(|_, mut stream| file(&mut stream, &[1_000; 9_600]));
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(960);
    rig.player.transport(Transport::Pause);
    for _ in 0..MAX_PENDING {
        rig.enqueue(&shop.url("b.wav"));
    }
    assert_eq!(
        rig.player.enqueue(&shop.url("b.wav"), Order::now()),
        Err("the queue is full".into())
    );
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::ClearPlaylist);
    assert_eq!(rig.activity(), Activity::Paused);
    rig.player.transport(Transport::Play);
    rig.idle();
    assert_eq!(rig.booth.count(), 9_600);
    assert_eq!(shop.paths(), ["a.wav"]);
    let long = shop.url(&"x".repeat(MAX_URL_BYTES));
    assert_eq!(
        rig.player.play(&long, Order::now()),
        Err("the URL is too long".into())
    );
}

#[test]
fn a_new_play_replaces_the_item_and_the_queue() {
    let shop = Shop::new(|path, mut stream| {
        if path.ends_with("new.wav") {
            file(&mut stream, &[2_000; 4_800]);
        } else {
            endless(stream);
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.sounds(2_400);
    rig.player.transport(Transport::Pause);
    rig.play(&shop.url("new.wav"));
    assert_eq!(rig.activity(), Activity::Playing);
    rig.idle();
    assert_eq!(shop.paths(), ["a.wav", "new.wav"]);
    let last = rig.booth.takes().pop().unwrap();
    assert_eq!(last.samples, vec![2_000; 4_800]);
    rig.wait("close", |_| shop.open() == 0);
}

#[test]
fn a_failed_item_is_skipped_and_three_in_a_row_drop_the_queue() {
    let shop = Shop::new(|path, mut stream| {
        if path.contains("bad") {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n");
        } else {
            file(&mut stream, &[1_000; 2_400]);
        }
    });
    let rig = Rig::new(&shop);
    rig.engaged.store(true, Ordering::SeqCst);
    for name in ["bad1", "bad2", "good1", "bad3", "bad4", "bad5", "good2"] {
        rig.enqueue(&shop.url(name));
    }
    rig.release();
    rig.idle();
    assert_eq!(
        shop.paths(),
        ["bad1", "bad2", "good1", "bad3", "bad4", "bad5"]
    );
    assert_eq!(rig.booth.count(), 2_400);
    rig.play(&shop.url("good3"));
    rig.idle();
    assert_eq!(rig.booth.count(), 4_800);
}

#[test]
fn refused_and_broken_streams_end_quietly() {
    let shop = Shop::new(|path, mut stream| {
        let answer: &[u8] = match path.trim_start_matches("/announce/") {
            "redirect" => b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\n\r\n",
            "mp3" => {
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\n\r\nID3\x04\0\0\0\0\0\0\xff\xfb"
            }
            "flac" => b"HTTP/1.1 200 OK\r\n\r\nfLaC\0\0\0\x22",
            "empty" => b"HTTP/1.1 200 OK\r\n\r\n",
            _ => b"",
        };
        let _ = stream.write_all(answer);
    });
    let rig = Rig::new(&shop);
    let quiet = Level {
        percent: 40,
        muted: true,
    };
    rig.output.set_percent(quiet.percent, "test");
    rig.output.set_muted(quiet.muted, "test");
    for name in ["redirect", "mp3", "flac", "empty", "nothing"] {
        rig.play(&shop.url(name));
        rig.idle();
        assert_eq!(rig.output.level(), quiet);
    }
    assert_eq!(shop.paths().len(), 5);
    assert!(rig.booth.takes().is_empty());
    assert!(rig.player.healthy());
}

#[test]
fn an_item_repeats_until_it_is_told_not_to() {
    let shop = Shop::new(|_, mut stream| file(&mut stream, &[1_000; 9_600]));
    let pace = Pace {
        repeat: Duration::from_millis(150),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.player.transport(Transport::RepeatOne);
    rig.play(&shop.url("a.wav"));
    rig.enqueue(&shop.url("b.wav"));
    rig.wait("two repeats", |_| shop.paths().len() == 3);
    assert_eq!(rig.activity(), Activity::Playing);
    rig.player.transport(Transport::RepeatOff);
    rig.idle();
    assert_eq!(shop.paths(), ["a.wav", "a.wav", "a.wav", "b.wav"]);
    assert_eq!(rig.booth.count(), 4 * 9_600);
}

#[test]
fn a_short_or_failing_item_does_not_repeat() {
    let served = AtomicUsize::new(0);
    let shop = Shop::new(move |path, mut stream| match path {
        "/announce/short" => file(&mut stream, &[1_000; 4_800]),
        "/announce/once" if served.fetch_add(1, Ordering::SeqCst) > 0 => {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
        _ => file(&mut stream, &[1_000; 9_600]),
    });
    let pace = Pace {
        repeat: Duration::from_millis(150),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.player.transport(Transport::RepeatOne);
    rig.play(&shop.url("short"));
    rig.idle();
    assert_eq!(shop.paths(), ["short"]);
    rig.play(&shop.url("once"));
    rig.enqueue(&shop.url("short"));
    rig.idle();
    assert_eq!(shop.paths(), ["short", "once", "once", "short"]);
}

#[test]
fn a_stop_or_a_new_item_during_a_repeat_ends_the_old_one() {
    let served = AtomicUsize::new(0);
    let shop = Shop::new(move |_, mut stream| {
        if served.fetch_add(1, Ordering::SeqCst) % 2 == 1 {
            thread::sleep(Duration::from_millis(200));
        }
        file(&mut stream, &[1_000; 9_600]);
    });
    let pace = Pace {
        repeat: Duration::from_millis(150),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.player.transport(Transport::RepeatOne);
    rig.play(&shop.url("a.wav"));
    rig.wait("a repeat", |_| shop.paths().len() == 2);
    assert_eq!(rig.activity(), Activity::Playing);
    rig.player.stop();
    rig.idle();
    rig.silent(Duration::from_millis(300));
    assert_eq!(rig.booth.count(), 9_600);
    rig.play(&shop.url("b.wav"));
    rig.wait("a repeat", |_| shop.paths().len() == 4);
    rig.play(&shop.url("c.wav"));
    rig.wait("a repeat", |_| shop.paths().len() == 6);
    rig.player.stop();
    assert_eq!(
        shop.paths(),
        ["a.wav", "a.wav", "b.wav", "b.wav", "c.wav", "c.wav"]
    );
    assert_eq!(rig.booth.count(), 3 * 9_600);
}

#[test]
fn a_media_source_serves_only_media() {
    let shop = Shop::new(|_, stream| endless(stream));
    let mut rig = Rig::new(&shop);
    let engaged = Arc::clone(&rig.engaged);
    let mut origins = Vec::new();
    for path in ["flow", "single", "source"] {
        MediaOrigin::add(&mut origins, &format!("http://10.0.0.2:8097/{path}/")).unwrap();
    }
    let desk = Desk {
        origins,
        limits: quick(),
        pace: short_pace(),
        engaged: Box::new(move || engaged.load(Ordering::SeqCst)),
    };
    Arc::get_mut(&mut rig.player).unwrap().desk = Arc::new(desk);
    rig.engaged.store(true, Ordering::SeqCst);
    let url = "http://10.0.0.2:8097/flow/a.wav";
    let refused = Err("source not approved".to_string());
    assert_eq!(rig.player.announce(url, Order::now()), refused);
    assert_eq!(
        rig.player
            .speak(&[url], Order::now(), ticket().completion()),
        Err("source not approved".into())
    );
    for other in [
        "http://10.0.0.2:8097/announcement/a.wav",
        "http://10.0.0.2:8097/flow/../announcement/a.wav",
        "http://10.0.0.2:8097/single/%2e%2e/announcement/a.wav",
        "http://10.0.0.2:8097/flow%2f..%2fannouncement/a.wav",
        "http://10.0.0.2:8097/flow/..\\announcement/a.wav",
        "http://10.0.0.3:8097/flow/a.wav",
        "http://10.0.0.2:8098/flow/a.wav",
        "http://169.254.169.254/latest/meta-data/",
        "http://localhost:8097/flow/a.wav",
    ] {
        assert_eq!(rig.player.play(other, Order::now()), refused, "{other}");
    }
    assert_eq!(rig.activity(), Activity::Idle);
    for path in ["flow/q/a.wav", "single/s/q/i/p.wav", "source/x.wav"] {
        let url = format!("http://10.0.0.2:8097/{path}");
        let media = rig.player.admit_media(&url, Order::now()).unwrap();
        assert!(!media.repeatable);
    }
    let approved = rig
        .player
        .admit_media(&shop.url("a.wav"), Order::now())
        .unwrap();
    assert!(approved.repeatable);
}

#[test]
fn an_endless_stream_takes_only_what_is_played_and_a_paused_one_nothing() {
    let sent = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&sent);
    let shop = Shop::new(move |_, mut stream| {
        ok(&mut stream, 48_000);
        let piece = constant(1_000, 2_400);
        while stream.write_all(&piece).is_ok() {
            count.fetch_add(piece.len(), Ordering::SeqCst);
        }
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.sounds(9_600);
    rig.player.transport(Transport::Pause);
    rig.wait("quiet", |rig| rig.player.quiet());
    thread::sleep(Duration::from_millis(100));
    let before = sent.load(Ordering::SeqCst);
    thread::sleep(Duration::from_millis(250));
    assert_eq!(sent.load(Ordering::SeqCst), before);
    let handles = rig.player.shared.handles().len();
    assert_eq!((handles, shop.open()), (1, 1));
    for _ in 0..50 {
        rig.player.transport(Transport::Play);
        rig.player.transport(Transport::Pause);
    }
    assert_eq!(rig.player.shared.handles().len(), 1);
}

#[test]
fn the_reader_keeps_one_mebibyte_ahead_in_equal_blocks() {
    const MEBIBYTE: usize = 1024 * 1024;
    let sent = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&sent);
    let shop = Shop::new(move |_, mut stream| {
        ok(&mut stream, 48_000);
        let piece = constant(1_000, 1_111);
        while stream.write_all(&piece).is_ok() {
            count.fetch_add(piece.len(), Ordering::SeqCst);
        }
    });
    let rig = Rig::new(&shop);
    let entry = rig
        .player
        .admit_media(&shop.url("a.wav"), Order::now())
        .unwrap();
    let feed = Feed::start(&entry, &rig.player.desk, &rig.player.shared).unwrap();
    let before = Cell::new(0);
    rig.wait("a full queue", |_| {
        thread::sleep(Duration::from_millis(300));
        let now = sent.load(Ordering::SeqCst);
        before.replace(now) == now && now > MEBIBYTE
    });
    feed.cancel.store(true, Ordering::SeqCst);
    let mut blocks = Vec::new();
    loop {
        match feed.next(Duration::from_secs(5)) {
            Some(Event::Format(_)) => {}
            Some(Event::Block(block)) => blocks.push((block.len(), block.capacity())),
            _ => break,
        }
    }
    let held: usize = blocks.iter().map(|(length, _)| length).sum();
    assert!(held.abs_diff(MEBIBYTE) <= 2 * BLOCK_BYTES, "{held}");
    blocks.pop();
    assert!(
        blocks
            .iter()
            .all(|&block| block == (BLOCK_BYTES, BLOCK_BYTES))
    );
}

#[test]
fn many_new_items_leave_one_thread_and_one_connection() {
    let shop = Shop::new(|_, stream| endless(stream));
    let rig = Rig::new(&shop);
    for _ in 0..30 {
        rig.play(&shop.url("a.wav"));
        thread::sleep(Duration::from_millis(5));
        assert!(rig.player.shared.handles().len() <= 2);
        assert!(shop.open() <= 2);
    }
    rig.sounds(2_400);
    rig.wait("one connection", |_| shop.open() == 1);
}

#[test]
fn a_stream_ends_at_its_longest_playing_time() {
    let shop = Shop::new(|_, mut stream| {
        ok(&mut stream, 48_000);
        while stream.write_all(&constant(1_000, RATE / 20)).is_ok() {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let pace = Pace {
        lifetime: Duration::from_millis(200),
        ..short_pace()
    };
    let rig = Rig::paced(&shop, pace);
    rig.play(&shop.url("a.wav"));
    rig.sounds(960);
    rig.idle();
    assert!(!rig.booth.takes()[0].discarded);
    rig.wait("close", |_| shop.open() == 0);
}

#[test]
fn a_failed_output_ends_the_media_and_refuses_the_next() {
    for panics in [false, true] {
        let shop = Shop::new(|_, stream| endless(stream));
        let rig = Rig::new(&shop);
        rig.play(&shop.url("a.wav"));
        rig.enqueue(&shop.url("b.wav"));
        rig.sounds(960);
        if panics {
            rig.booth.panics.store(true, Ordering::SeqCst);
        } else {
            rig.booth.unhealthy.store(true, Ordering::SeqCst);
            rig.player.transport(Transport::Pause);
        }
        rig.wait("the failure", |rig| !rig.player.healthy());
        rig.wait("idle", |rig| rig.activity() == Activity::Idle);
        assert_eq!(
            rig.player.play(&shop.url("c.wav"), Order::now()),
            Err(output_failed())
        );
        assert!(!rig.player.playing());
        rig.wait("close", |_| shop.open() == 0);
        assert_eq!(shop.paths(), ["a.wav"]);
        assert_eq!(rig.output.level().percent, 100);
    }
}

#[test]
fn closing_the_player_ends_a_stalled_stream() {
    let shop = Shop::new(|_, mut stream| {
        file(&mut stream, &[1_000; 960]);
        thread::sleep(Duration::from_millis(800));
    });
    let rig = Rig::new(&shop);
    rig.play(&shop.url("a.wav"));
    rig.wait("the stall", |rig| rig.booth.count() == 960);
    rig.player.close();
    assert_eq!(rig.activity(), Activity::Idle);
    let started = Instant::now();
    assert!(rig.player.wait_closed(started + Duration::from_millis(250)));
    assert_eq!(
        rig.player.play(&shop.url("a.wav"), Order::now()),
        Err(STOPPING.into())
    );
}

#[test]
fn the_speaker_chain_keeps_full_scale_media_below_the_ceiling() {
    let shop = Shop::new(|_, mut stream| {
        let square: Vec<i16> = (0..RATE / 2)
            .map(|frame| {
                if frame / 24 % 2 == 0 {
                    i16::MAX
                } else {
                    i16::MIN
                }
            })
            .collect();
        file(&mut stream, &square);
    });
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let booth = Arc::new(Booth::default());
    let ceiling = Ceiling::new(Stage::new(&booth));
    let player = Player::new(
        vec![origin(shop.addr)],
        quick(),
        Box::new(Dl2::new(ceiling, Arc::clone(&output))),
        Arc::clone(&output),
        Box::new(|| false),
    )
    .with_desk(short_desk(Box::new(|| false)));
    player.play(&shop.url("a.wav"), Order::now()).unwrap();
    let started = Instant::now();
    while booth.count() < 40_000 {
        assert!(started.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(1));
    }
    player.transport(Transport::Pause);
    wait_quiet(&player);
    player.transport(Transport::Play);
    wait_media_idle(&player);
    let peak = booth
        .samples()
        .iter()
        .map(|sample| sample.unsigned_abs())
        .max()
        .unwrap();
    assert!((800..=PEAK).contains(&peak), "{peak}");
    assert!(player.healthy());
    let formats: Vec<_> = booth.takes().iter().map(|take| take.format).collect();
    assert_eq!(formats, [crate::dl2::FORMAT; 2]);
}

struct Alarm {
    rig: Rig,
    timers: Arc<Timers>,
    _voice: Arc<Voice>,
}

impl Alarm {
    fn new(shop: &Shop) -> Self {
        Self::paced(shop, short_pace())
    }

    fn paced(shop: &Shop, pace: Pace) -> Self {
        let engaged = Arc::new(AtomicBool::new(false));
        let input = Arc::clone(&engaged);
        Self::melody_of_each_pass();
        let voice = Arc::new(Voice::synthetic());
        let assist = Arc::downgrade(&voice);
        let asks = move || {
            input.load(Ordering::SeqCst) || assist.upgrade().is_some_and(|voice| voice.engaged())
        };
        let rig = Rig::with(shop, pace, engaged, Box::new(asks));
        let chimer = Arc::clone(&rig.player) as Arc<dyn Chimer>;
        let timers = Timers::start(Parts {
            chimer: Some(chimer),
            busy: Box::new(|| false),
            command: Box::new(|_, _| (false, None)),
            store: None,
            limit: RING_LIMIT,
        })
        .unwrap();
        assert!(voice.set_timers(Arc::clone(&timers)));
        voice.set_mute(Mute::Off);
        Self {
            rig,
            timers,
            _voice: voice,
        }
    }

    fn ring(&self) {
        let finished = message(3, "a", "", 0, 0, false);
        self.timers
            .receive(timers::decode(&finished).unwrap().unwrap());
        assert!(self.ringing());
    }

    fn ringing(&self) -> bool {
        self.timers.describe().contains("1 ringing")
    }

    fn melody_of_each_pass() -> &'static [Vec<i16>] {
        static MELODIES: OnceLock<Vec<Vec<i16>>> = OnceLock::new();
        MELODIES.get_or_init(|| {
            (0..8)
                .map(|pass| crate::chime::samples(Sound::Finished(pass)))
                .collect()
        })
    }

    fn whole(take: &Take) -> bool {
        Self::melody_of_each_pass().contains(&take.samples)
    }

    fn partial(take: &Take) -> bool {
        take.samples.len() > 100
            && Self::melody_of_each_pass().iter().any(|melody| {
                melody.len() > take.samples.len() && melody.starts_with(&take.samples)
            })
    }

    fn melodies(&self) -> usize {
        let takes = self.rig.booth.takes();
        takes.iter().filter(|take| Self::whole(take)).count()
    }

    fn sounding(&self) -> usize {
        let found = Cell::new(None);
        self.rig.wait("the melody", |rig| {
            found.set(rig.booth.takes().iter().rposition(Self::partial));
            found.get().is_some()
        });
        found.get().unwrap()
    }

    fn rings_on(&self, sounding: usize) {
        assert!(self.ringing(), "the media stop dismissed the timer");
        self.rig.wait("the rest of the melody", |rig| {
            Self::whole(&rig.booth.takes()[sounding])
        });
        let heard = self.melodies();
        let completed = Instant::now();
        while self.melodies() == heard {
            assert!(
                completed.elapsed() < Duration::from_secs(12),
                "no next melody after the media stop"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn command_stop(&self) {
        let stop = Message::default()
            .fixed32(1, 1)
            .bool(2, true)
            .uint(3, 2)
            .into_bytes();
        let mut link = self.rig.output.attach().unwrap();
        link.receive(1, &stop, Some(&*self.rig.player)).unwrap();
    }

    fn answer(&self, shop: &Shop) -> Arc<Ticket> {
        let ticket = ticket();
        self.rig
            .player
            .speak(
                &[&shop.url("speech.wav")],
                Order::now(),
                ticket.completion(),
            )
            .unwrap();
        self.rig.sounds(2_400);
        ticket
    }

    fn pause(&self) {
        self.rig.player.transport(Transport::Pause);
        self.rig.wait("quiet", |rig| rig.player.quiet());
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        self.timers.close();
        let closed = self
            .timers
            .wait_closed(Instant::now() + Duration::from_secs(2));
        if !thread::panicking() {
            assert!(closed, "the timer thread did not end");
        }
    }
}

fn music_or_speech() -> Shop {
    Shop::new(|_, stream| endless(stream))
}

fn playing(shop: &Shop) -> Alarm {
    let alarm = Alarm::new(shop);
    alarm.rig.play(&shop.url("a.wav"));
    alarm.rig.sounds(2_400);
    alarm
}

#[test]
fn a_media_stop_over_held_media_lets_the_alarm_ring_on() {
    let shop = music_or_speech();
    let alarm = playing(&shop);
    alarm.ring();
    let melody = alarm.sounding();
    assert_eq!(alarm.rig.activity(), Activity::Playing);
    alarm.command_stop();
    assert_eq!(alarm.rig.activity(), Activity::Idle);
    alarm.rings_on(melody);
}

#[test]
fn a_media_stop_after_a_pause_on_the_device_lets_the_alarm_ring_on() {
    let shop = music_or_speech();
    let alarm = playing(&shop);
    alarm.pause();
    alarm.ring();
    let melody = alarm.sounding();
    assert_eq!(alarm.rig.activity(), Activity::Paused);
    alarm.command_stop();
    assert_eq!(alarm.rig.activity(), Activity::Idle);
    alarm.rings_on(melody);
}

#[test]
fn a_media_stop_and_a_play_over_held_media_let_the_alarm_ring_on() {
    let shop = music_or_speech();
    let alarm = playing(&shop);
    alarm.ring();
    let melody = alarm.sounding();
    alarm.command_stop();
    alarm.rig.play(&shop.url("b.wav"));
    assert_eq!(alarm.rig.activity(), Activity::Playing);
    alarm.rings_on(melody);
}

#[test]
fn two_media_stops_without_media_let_the_alarm_ring_on() {
    let shop = music_or_speech();
    let alarm = Alarm::new(&shop);
    alarm.ring();
    let melody = alarm.sounding();
    alarm.command_stop();
    alarm.command_stop();
    alarm.rings_on(melody);
}

#[test]
fn a_media_stop_after_held_media_ended_by_itself_lets_the_alarm_ring_on() {
    let shop = music_or_speech();
    let pace = Pace {
        hold: Duration::from_secs(4),
        ..short_pace()
    };
    let alarm = Alarm::paced(&shop, pace);
    alarm.rig.play(&shop.url("a.wav"));
    alarm.rig.sounds(2_400);
    let rang = Instant::now();
    alarm.ring();
    alarm.sounding();
    assert_eq!(alarm.rig.activity(), Activity::Playing);
    while alarm.rig.activity() != Activity::Idle {
        assert!(
            rang.elapsed() < Duration::from_secs(12),
            "the hold did not end"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(rang.elapsed() >= pace.hold);
    assert!(alarm.ringing());
    let melody = alarm.sounding();
    alarm.command_stop();
    alarm.rings_on(melody);
}

#[test]
fn a_media_stop_ends_an_answer_and_the_media_under_it_and_not_the_alarm() {
    let shop = music_or_speech();
    let alarm = playing(&shop);
    alarm.pause();
    let ticket = alarm.answer(&shop);
    alarm.ring();
    alarm.command_stop();
    alarm
        .rig
        .wait("the answer ends", |_| ticket.played() == Some(false));
    assert_eq!(alarm.rig.activity(), Activity::Idle);
    let melody = alarm.sounding();
    alarm.rings_on(melody);
}
