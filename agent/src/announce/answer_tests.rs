use super::{
    super::{
        Outcome, Playback, Player,
        tests::{chunked, ticket, url},
    },
    *,
};
use crate::{
    http_source::tests::{origin, quick, serve},
    output::Output,
    speech::{End, Feed, Speaker, Ticket},
    wav::tests::header,
};
use std::{io::Write, net::TcpStream, sync::mpsc};

const RATE: u32 = 16_000;
const CARD: Duration = Duration::from_millis(80);
const LONG: Duration = Duration::from_secs(3);
const PROMPT: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Heard {
    format: Option<Format>,
    pcm: Vec<u8>,
    held: u64,
    started: Option<Instant>,
    first: Option<Instant>,
    underruns: u32,
    discards: u32,
}

impl Heard {
    fn played(&self) -> u64 {
        match (self.started, self.format) {
            (Some(at), Some(format)) => {
                (at.elapsed().as_secs_f64() * f64::from(format.rate)) as u64
            }
            _ => 0,
        }
    }

    fn dry(&mut self) {
        if self.started.is_some() && self.played() > self.held {
            self.underruns += 1;
            self.started = None;
            self.held = 0;
        }
    }
}

struct Card(Arc<Mutex<Heard>>);

impl Sink for Card {
    fn begin(&mut self, format: Format) {
        let mut heard = self.0.lock().unwrap();
        heard.format = Some(format);
        heard.held = 0;
        heard.started = None;
    }

    fn write(&mut self, mut pcm: &[u8], cancel: &AtomicBool) -> bool {
        while !pcm.is_empty() {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let mut heard = self.0.lock().unwrap();
            let format = heard.format.unwrap();
            let frame = format.frame_bytes();
            assert_eq!(pcm.len() % frame, 0);
            heard.dry();
            let capacity = (bytes(format, CARD) / frame) as u64;
            let queued = heard.held - heard.played().min(heard.held);
            let room = capacity.saturating_sub(queued) as usize * frame;
            let (taken, left) = pcm.split_at(pcm.len().min(room));
            heard.first.get_or_insert_with(Instant::now);
            heard.pcm.extend_from_slice(taken);
            heard.held += (taken.len() / frame) as u64;
            if heard.started.is_none() && heard.held >= capacity {
                heard.started = Some(Instant::now());
            }
            pcm = left;
            drop(heard);
            if !pcm.is_empty() {
                thread::sleep(Duration::from_millis(1));
            }
        }
        true
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        let mut heard = self.0.lock().unwrap();
        heard.dry();
        heard.started.get_or_insert_with(Instant::now);
        while heard.played() < heard.held {
            drop(heard);
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
            heard = self.0.lock().unwrap();
        }
        heard.started = None;
        heard.held = 0;
        true
    }

    fn discard(&mut self) {
        let mut heard = self.0.lock().unwrap();
        heard.discards += 1;
        heard.started = None;
        heard.held = 0;
    }
}

struct Bench {
    player: Player,
    heard: Arc<Mutex<Heard>>,
}

fn bench(addrs: &[std::net::SocketAddr]) -> Bench {
    let heard = Arc::new(Mutex::new(Heard::default()));
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let mut player = Player::new(
        addrs.iter().map(|addr| origin(*addr)).collect(),
        quick(),
        Box::new(Card(Arc::clone(&heard))),
        output,
        Box::new(|| false),
    );
    player.early = Limits {
        response: LONG,
        stall: LONG,
        ..quick()
    };
    Bench { player, heard }
}

impl Bench {
    fn ask(&self, addr: std::net::SocketAddr, early: bool) -> (u64, Arc<Ticket>) {
        let ticket = ticket();
        let id = self
            .player
            .answer(&url(addr), early, Order::now(), ticket.completion())
            .unwrap();
        (id, ticket)
    }

    fn settle(&self) -> Report {
        let started = Instant::now();
        loop {
            let idle = self.player.shared.lock().current.is_none();
            if idle && self.player.shared.workers.load(Ordering::SeqCst) == 0 {
                return self.player.shared.lock().last.take().expect("no report");
            }
            assert!(started.elapsed() < Duration::from_secs(6), "did not settle");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn samples(&self) -> Vec<i16> {
        let heard = self.heard.lock().unwrap();
        let pairs = heard.pcm.as_chunks::<2>().0;
        pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
    }

    fn wait_sound(&self, frames: usize) {
        let started = Instant::now();
        while self.samples().len() < frames {
            assert!(started.elapsed() < Duration::from_secs(2), "no sound");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn underruns(&self) -> u32 {
        self.heard.lock().unwrap().underruns
    }
}

fn voice(channels: u16, speak: impl FnOnce(&mut TcpStream) + Send + 'static) -> Script {
    serve(move |mut stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(&mut stream, &header(RATE, channels, None));
        speak(&mut stream);
    })
}

type Script = crate::http_source::tests::Script;
type Speak = fn(&mut TcpStream);

fn tone(samples: usize) -> Vec<i16> {
    (0..samples)
        .map(|i| 8000 + (i * 37 % 1000) as i16)
        .collect()
}

fn wire(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn span(length: u64) -> usize {
    (u64::from(RATE) * length / 1000) as usize
}

fn done(stream: &mut TcpStream) {
    let _ = stream.write_all(b"0\r\n\r\n");
}

fn pause(length: u64) {
    thread::sleep(Duration::from_millis(length));
}

fn accounted(source: &[i16], heard: &[i16], channels: usize, gaps: u32) -> usize {
    let mut kept = Vec::new();
    let mut silent = 0;
    let mut zero = false;
    for frame in heard.chunks(channels) {
        let quiet = frame.iter().all(|sample| *sample == 0);
        if quiet && zero {
            silent += 1;
            continue;
        }
        zero = quiet;
        kept.extend_from_slice(frame);
    }
    assert_eq!(kept.len(), source.len(), "samples lost or doubled");
    let changed = kept
        .chunks(channels)
        .zip(source.chunks(channels))
        .filter(|(kept, source)| kept != source)
        .count();
    assert!(changed <= 2 * span(10) * gaps as usize, "{changed}");
    for (kept, source) in kept.iter().zip(source) {
        assert!((0..=*source).contains(kept), "{kept} for {source}");
    }
    silent
}

fn outcome_failed(report: &Report) -> &str {
    match &report.outcome {
        Outcome::Failed(reason) => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn gaps_are_filled_with_silence_and_no_sample_is_lost() {
    let source = tone(span(1200));
    let sent = source.clone();
    let script = voice(1, move |s| {
        let (first, rest) = sent.split_at(span(200));
        let (second, rest) = rest.split_at(span(400));
        let (third, fourth) = rest.split_at(span(100));
        chunked(s, &wire(first));
        pause(260);
        chunked(s, &wire(second));
        pause(1400);
        chunked(s, &wire(third));
        pause(500);
        chunked(s, &wire(fourth));
        done(s);
    });
    let bench = bench(&[script.addr]);
    let (_, ticket) = bench.ask(script.addr, true);
    let report = bench.settle();
    assert_eq!(report.outcome, Outcome::Finished);
    assert_eq!(ticket.end(), Some(End::Played));
    assert_eq!(report.gaps, 3);
    let silent = accounted(&source, &bench.samples(), 1, report.gaps);
    assert_eq!(report.frames, source.len() as u64);
    let logged = report.silence.as_secs_f64() * f64::from(RATE);
    assert!((logged - silent as f64).abs() <= 3.0, "{logged} {silent}");
    assert!(silent > span(1200), "{silent}");
    assert_eq!(bench.underruns(), 0);
}

#[test]
fn odd_splits_of_a_stereo_stream_keep_whole_frames() {
    let source = tone(span(600) * 2);
    let sent = wire(&source);
    let script = voice(2, move |s| {
        let mut rest = &sent[..];
        let sizes = [1, 3, 5, 7, 1001, 4097, 2, 4093];
        let mut told = 0;
        for size in sizes.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (piece, left) = rest.split_at(rest.len().min(*size));
            chunked(s, piece);
            told += piece.len();
            rest = left;
            if told > sent.len() / 2 && told - piece.len() <= sent.len() / 2 {
                pause(450);
            }
        }
        done(s);
    });
    let bench = bench(&[script.addr]);
    let (_, ticket) = bench.ask(script.addr, true);
    let report = bench.settle();
    assert_eq!(ticket.end(), Some(End::Played));
    assert!(report.gaps >= 1);
    accounted(&source, &bench.samples(), 2, report.gaps);
    assert_eq!(report.frames, source.len() as u64 / 2);
    assert_eq!(bench.underruns(), 0);
}

#[test]
fn an_answer_that_ends_inside_a_gap_is_played_whole() {
    let source = tone(span(200));
    let sent = source.clone();
    let script = voice(1, move |s| {
        chunked(s, &wire(&sent));
        pause(400);
        done(s);
    });
    let bench = bench(&[script.addr]);
    let (_, ticket) = bench.ask(script.addr, false);
    let report = bench.settle();
    assert_eq!(ticket.end(), Some(End::Broken));
    assert_eq!(report.gaps, 1);
    let script = voice(1, {
        let sent = source.clone();
        move |s| {
            chunked(s, &wire(&sent));
            pause(400);
            done(s);
        }
    });
    let bench = self::bench(&[script.addr]);
    let (_, ticket) = bench.ask(script.addr, true);
    let report = bench.settle();
    assert_eq!(ticket.end(), Some(End::Played));
    assert_eq!(report.gaps, 1);
    assert!(report.silence < Duration::from_millis(400));
    accounted(&source, &bench.samples(), 1, 1);
}

#[test]
fn a_stall_beyond_the_limit_breaks_the_answer_off() {
    let script = voice(1, |s| {
        chunked(s, &wire(&tone(span(200))));
        pause(1500);
    });
    let mut bench = bench(&[script.addr]);
    bench.player.early.stall = Duration::from_millis(500);
    let (_, ticket) = bench.ask(script.addr, true);
    let started = Instant::now();
    let report = bench.settle();
    assert!(started.elapsed() < Duration::from_millis(1100));
    assert_eq!(ticket.end(), Some(End::Broken));
    assert_eq!(outcome_failed(&report), Refusal::Stalled.describe());
    assert_eq!(report.frames, span(200) as u64);
}

#[test]
fn a_failure_before_any_sound_is_not_played() {
    let refused = serve(|mut s| {
        let _ = s.write_all(b"HTTP/1.1 500 Oh\r\nContent-Length: 0\r\n\r\n");
    });
    let empty = voice(1, done);
    let silent = voice(1, |_| pause(900));
    let good = voice(1, |s| {
        chunked(s, &wire(&tone(span(150))));
        done(s);
    });
    let mut bench = bench(&[refused.addr, empty.addr, silent.addr, good.addr]);
    bench.player.early.response = Duration::from_millis(500);
    for addr in [refused.addr, empty.addr, silent.addr] {
        let (_, ticket) = bench.ask(addr, true);
        let report = bench.settle();
        assert!(matches!(report.outcome, Outcome::Failed(_)));
        assert_eq!(ticket.end(), Some(End::Unheard));
        assert_eq!(ticket.played(), Some(false));
    }
    assert!(bench.samples().is_empty());
    let (_, ticket) = bench.ask(good.addr, true);
    assert_eq!(bench.settle().outcome, Outcome::Finished);
    assert_eq!(ticket.end(), Some(End::Played));
    assert_eq!(bench.samples().len(), span(150));
}

#[test]
fn a_stream_cut_off_after_sound_is_broken() {
    let dropped = voice(1, |s| chunked(s, &wire(&tone(span(200)))));
    let truncated = voice(1, |s| {
        chunked(s, &wire(&tone(span(200))));
        let _ = s.write_all(b"1000\r\nabcdefgh");
    });
    let bench = bench(&[dropped.addr, truncated.addr]);
    for addr in [dropped.addr, truncated.addr] {
        let before = bench.samples().len();
        let (_, ticket) = bench.ask(addr, true);
        let report = bench.settle();
        assert_eq!(ticket.end(), Some(End::Broken));
        assert!(matches!(report.outcome, Outcome::Failed(_)));
        assert!(bench.samples().len() - before >= span(200));
    }
}

#[test]
fn only_an_early_answer_waits_long_for_sound_and_through_a_pause() {
    for early in [true, false] {
        let slow = voice(1, |s| {
            pause(600);
            chunked(s, &wire(&tone(span(150))));
            done(s);
        });
        let halting = voice(1, |s| {
            chunked(s, &wire(&tone(span(150))));
            pause(600);
            chunked(s, &wire(&tone(span(150))));
            done(s);
        });
        let bench = bench(&[slow.addr, halting.addr]);
        let (_, first) = bench.ask(slow.addr, early);
        bench.settle();
        let (_, second) = bench.ask(halting.addr, early);
        bench.settle();
        let ends = match early {
            true => (End::Played, End::Played),
            false => (End::Unheard, End::Broken),
        };
        assert_eq!((first.end(), second.end()), (Some(ends.0), Some(ends.1)));
    }
}

#[test]
fn a_short_beginning_is_heard_without_waiting_for_more() {
    let (release, wait) = mpsc::channel();
    let script = voice(1, move |s| {
        chunked(s, &wire(&tone(span(30))));
        let _ = wait.recv_timeout(Duration::from_secs(3));
        done(s);
    });
    let bench = bench(&[script.addr]);
    let asked = Instant::now();
    let (_, ticket) = bench.ask(script.addr, true);
    bench.wait_sound(1);
    let first = bench.heard.lock().unwrap().first.unwrap() - asked;
    assert!(first >= Duration::from_millis(90), "{first:?}");
    assert!(first < Duration::from_millis(400), "{first:?}");
    release.send(()).unwrap();
    bench.settle();
    assert_eq!(ticket.end(), Some(End::Played));
}

#[test]
fn cancelling_is_quick_in_every_state() {
    let (hold, held) = mpsc::channel::<()>();
    let held = Arc::new(Mutex::new(held));
    let keep = |speak: Speak| {
        let held = Arc::clone(&held);
        serve(move |mut s| {
            speak(&mut s);
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(5));
        })
    };
    fn begun(s: &mut TcpStream) {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        chunked(s, &header(RATE, 1, None));
    }
    let states: [(Speak, usize); 5] = [
        (|_| {}, 0),
        (begun, 0),
        (
            |s| {
                begun(s);
                chunked(s, &wire(&tone(span(1000))));
            },
            1,
        ),
        (
            |s| {
                begun(s);
                chunked(s, &wire(&tone(span(100))));
            },
            span(250),
        ),
        (
            |s| {
                begun(s);
                chunked(s, &wire(&tone(span(5000))));
            },
            span(100),
        ),
    ];
    for (speak, sound) in states {
        let script = keep(speak);
        let bench = bench(&[script.addr]);
        let (id, ticket) = bench.ask(script.addr, true);
        bench.wait_sound(sound);
        pause(30);
        let cancelled = Instant::now();
        bench.player.hush(id);
        let report = bench.settle();
        assert!(cancelled.elapsed() < PROMPT, "{:?}", cancelled.elapsed());
        assert_eq!(report.outcome, Outcome::Stopped);
        assert_eq!(ticket.end(), Some(End::Broken));
        assert!(sound == 0 || bench.heard.lock().unwrap().discards > 0);
        let _ = hold.send(());
        script.handle.join().unwrap();
    }
}

#[test]
fn a_stop_and_a_newer_answer_silence_an_answer_in_a_gap() {
    let halting = || {
        voice(1, |s| {
            chunked(s, &wire(&tone(span(100))));
            pause(800);
        })
    };
    let (first, second) = (halting(), halting());
    let good = voice(1, |s| {
        chunked(s, &wire(&tone(span(150))));
        done(s);
    });
    let bench = bench(&[first.addr, second.addr, good.addr]);
    let (_, stopped) = bench.ask(first.addr, true);
    bench.wait_sound(span(250));
    let cancelled = Instant::now();
    bench.player.stop();
    bench.settle();
    assert!(cancelled.elapsed() < PROMPT);
    assert_eq!(stopped.end(), Some(End::Broken));
    let before = bench.samples().len();
    let (_, replaced) = bench.ask(second.addr, true);
    bench.wait_sound(before + span(250));
    let cancelled = Instant::now();
    let (_, next) = bench.ask(good.addr, true);
    while replaced.end().is_none() {
        assert!(cancelled.elapsed() < PROMPT);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(replaced.end(), Some(End::Broken));
    bench.settle();
    assert_eq!(next.end(), Some(End::Played));
}

#[test]
fn the_queue_holds_two_seconds_and_never_more_than_its_limit() {
    for (rate, channels, limit) in [(16_000, 1, 64_000), (48_000, 2, MAX_QUEUE_BYTES)] {
        let queue = Arc::new(Queue::default());
        queue.open(Format { rate, channels }, Instant::now());
        let writer = Arc::clone(&queue);
        let pushing = thread::spawn(move || while writer.push(&[1; 4096]) {});
        let started = Instant::now();
        while queue.lock().pcm.len() + 4096 <= limit {
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(1));
        }
        pause(10);
        assert!(queue.lock().pcm.len() <= limit);
        queue.lock().closed = true;
        queue.changed.notify_all();
        pushing.join().unwrap();
    }
}

fn fed_bench(response: u64, stall: u64) -> Bench {
    let mut bench = bench(&[]);
    bench.player.early.response = Duration::from_millis(response);
    bench.player.early.stall = Duration::from_millis(stall);
    bench
}

fn stream(bench: &Bench) -> (Box<dyn Feed>, Arc<Ticket>) {
    let ticket = ticket();
    let (_, feed) = bench
        .player
        .stream(Order::now(), ticket.completion())
        .unwrap();
    (feed, ticket)
}

#[test]
fn a_stream_that_never_starts_is_given_up() {
    let bench = fed_bench(100, 3000);
    let (feed, ticket) = stream(&bench);
    let started = Instant::now();
    let report = bench.settle();
    assert!(started.elapsed() < Duration::from_millis(1000));
    assert_eq!(ticket.end(), Some(End::Unheard));
    assert_eq!(
        outcome_failed(&report),
        "the sound from Home Assistant stalled"
    );
    assert!(!feed.push(&[1, 0]));
    assert!(bench.samples().is_empty());
}

#[test]
fn a_stream_that_stops_sending_plays_what_came_and_breaks_off() {
    let bench = fed_bench(3000, 200);
    let (feed, ticket) = stream(&bench);
    for block in wire(&tone(span(200))).chunks(1024) {
        assert!(feed.push(block));
    }
    let started = Instant::now();
    let report = bench.settle();
    assert!(started.elapsed() < Duration::from_millis(1100));
    assert_eq!(ticket.end(), Some(End::Broken));
    assert_eq!(
        outcome_failed(&report),
        "the sound from Home Assistant stalled"
    );
    assert_eq!(report.frames, span(200) as u64);
}

#[test]
fn a_stream_that_ends_without_a_sample_or_goes_away_is_reported() {
    let bench = fed_bench(3000, 3000);
    let (feed, ticket) = stream(&bench);
    feed.end();
    assert_eq!(outcome_failed(&bench.settle()), "no audio in the stream");
    assert_eq!(ticket.end(), Some(End::Unheard));
    let (feed, ticket) = stream(&bench);
    assert!(feed.push(&[1, 0, 2, 0]));
    drop(feed);
    assert_eq!(
        outcome_failed(&bench.settle()),
        "the sound from Home Assistant stopped"
    );
    assert_eq!(ticket.end(), Some(End::Broken));
}

#[test]
fn a_stream_faster_than_playback_is_refused_without_waiting() {
    let (queue, feed) = fed(quick());
    let block = [0u8; 4096];
    let started = Instant::now();
    let mut taken = 0;
    while feed.push(&block) {
        taken += block.len();
        assert!(taken <= FED_BYTES);
    }
    assert_eq!(taken, FED_BYTES);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!feed.push(&block[..2]));
    let fill = queue.lock();
    assert_eq!(fill.pcm.len(), FED_BYTES);
    assert_eq!(
        fill.end,
        Some(Err("the sound came faster than it can be played".into()))
    );
}
