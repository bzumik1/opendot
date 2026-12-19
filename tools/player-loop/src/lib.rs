#![allow(dead_code)]

#[cfg(not(feature = "announce"))]
compile_error!("build with the default feature set");

use std::{
    fs::File,
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

type Console = Box<dyn FnOnce(&mut dyn BufRead) + Send>;

#[path = "../../../agent/src/alsa.rs"]
pub mod alsa;
#[path = "../../../agent/src/alsa_identity.rs"]
pub mod alsa_identity;
#[path = "../../../agent/src/announce.rs"]
pub mod announce;
#[path = "../../../agent/src/console.rs"]
pub mod console;
#[path = "../../../agent/src/dl2.rs"]
pub mod dl2;
#[path = "../../../agent/src/http_source.rs"]
pub mod http_source;
#[path = "../../loopback-pcm.rs"]
pub mod loopback;
#[path = "../../../agent/src/output.rs"]
pub mod output;
#[path = "../../../agent/src/pcm.rs"]
pub mod pcm;
#[path = "../../../agent/src/proto.rs"]
pub mod proto;
#[path = "../../../agent/src/speech.rs"]
pub mod speech;
#[path = "../../../agent/src/wav.rs"]
pub mod wav;

use alsa::{AlsaSink, Fault, Pcm, Report, Reported};
use announce::Player;
use http_source::{Limits, Origin};
use loopback::{BUFFER, CANCEL, Device};
use output::{Level, Order, Output, Playback};
use pcm::{Format, Sink};
use speech::Speaker;

const MARKER: &str = "opendot.player_loop=1";
const MARKER_KEY: &str = "opendot.player_loop";
const CMDLINE_LIMIT: u64 = 4_096;
pub const INPUT: Format = Format {
    rate: 48_000,
    channels: 1,
};
pub const MIN_BYTES: usize = 48_000;
pub const MAX_BYTES: usize = 288_000;
const CHUNK: usize = 16_384;
const STOP_AFTER: u64 = 9_600;
const INPUT_LIMIT: Duration = Duration::from_secs(10);
const ACCEPT_LIMIT: Duration = Duration::from_secs(5);
const SERVER_IO: Duration = Duration::from_secs(5);
const RUN_SLACK: Duration = Duration::from_secs(8);
const QUIET_LIMIT: Duration = Duration::from_secs(5);
const RELEASE_LIMIT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(2);
const REQUEST_LINE: &str = "GET /player/lab.wav HTTP/1.1\r\n";
pub const SOURCE_PATH: &str = "/player/";
pub const FILE: &str = "lab.wav";
const MALFORMED: [u8; 64] = [0x55; 64];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Play,
    Stop,
    Malformed,
    Truncated,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "play" => Some(Self::Play),
            "stop" => Some(Self::Stop),
            "malformed" => Some(Self::Malformed),
            "truncated" => Some(Self::Truncated),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Stop => "stop",
            Self::Malformed => "malformed",
            Self::Truncated => "truncated",
        }
    }
}

#[derive(Default)]
struct Stats {
    begins: AtomicU64,
    frames: AtomicU64,
    write_failures: AtomicU64,
    drains: AtomicU64,
    drain_failures: AtomicU64,
    discards: AtomicU64,
}

struct Release(Arc<AtomicBool>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Probe<S> {
    sink: S,
    stats: Arc<Stats>,
    frame: usize,
    _release: Release,
}

impl<S: Sink> Sink for Probe<S> {
    fn begin(&mut self, format: Format) {
        self.stats.begins.fetch_add(1, Ordering::SeqCst);
        self.frame = format.frame_bytes();
        self.sink.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let played = self.sink.write(pcm, cancel);
        if played {
            let frames = (pcm.len() / self.frame.max(1)) as u64;
            self.stats.frames.fetch_add(frames, Ordering::SeqCst);
        } else {
            self.stats.write_failures.fetch_add(1, Ordering::SeqCst);
        }
        played
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        let drained = self.sink.drain(cancel);
        let count = if drained {
            &self.stats.drains
        } else {
            &self.stats.drain_failures
        };
        count.fetch_add(1, Ordering::SeqCst);
        drained
    }

    fn discard(&mut self) {
        self.stats.discards.fetch_add(1, Ordering::SeqCst);
        self.sink.discard();
    }
}

#[derive(Default)]
struct Served {
    requests: u32,
    sent: u64,
    complete: bool,
}

pub fn marked(cmdline: &str) -> bool {
    let mut words = cmdline
        .split_whitespace()
        .filter(|word| word.starts_with(MARKER_KEY));
    words.next() == Some(MARKER) && words.next().is_none()
}

fn require_marker() -> Result<(), String> {
    let mut text = String::new();
    File::open("/proc/cmdline")
        .and_then(|file| file.take(CMDLINE_LIMIT + 1).read_to_string(&mut text))
        .map_err(|error| format!("cannot read /proc/cmdline: {error}"))?;
    if text.len() as u64 > CMDLINE_LIMIT || !marked(&text) {
        return Err(format!("the kernel command line lacks {MARKER}"));
    }
    Ok(())
}

pub fn check_input(bytes: usize) -> Result<(), String> {
    if bytes < MIN_BYTES || bytes > MAX_BYTES || bytes % 2 != 0 {
        return Err(format!(
            "the input has {bytes} bytes, expected an even count from {MIN_BYTES} to {MAX_BYTES}"
        ));
    }
    Ok(())
}

fn read_input() -> Result<Vec<u8>, String> {
    let end = Instant::now() + INPUT_LIMIT;
    let mut stdin = io::stdin().lock();
    let mut input = Vec::new();
    let mut chunk = [0u8; CHUNK];
    loop {
        if CANCEL.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if Instant::now() >= end {
            return Err("the input did not end in time".into());
        }
        if !loopback::wait_for_input()? {
            continue;
        }
        match stdin.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                input.extend_from_slice(&chunk[..count]);
                if input.len() > MAX_BYTES {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("stdin failed: {error}")),
        }
    }
    check_input(input.len())?;
    Ok(input)
}

pub fn wav(pcm: &[u8]) -> Vec<u8> {
    let size = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&INPUT.channels.to_le_bytes());
    out.extend_from_slice(&INPUT.rate.to_le_bytes());
    out.extend_from_slice(&(INPUT.rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

fn response(mode: Mode, pcm: &[u8]) -> (Vec<u8>, usize) {
    let body = match mode {
        Mode::Malformed => MALFORMED.to_vec(),
        _ => wav(pcm),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let sent = match mode {
        Mode::Truncated => 44 + pcm.len() / 2 / 2 * 2,
        _ => body.len(),
    };
    let mut out = head.into_bytes();
    out.extend_from_slice(&body[..sent]);
    (out, sent)
}

fn answer(listener: TcpListener, reply: &[u8], body: usize, done: &AtomicBool) -> Served {
    let end = Instant::now() + ACCEPT_LIMIT;
    let mut served = Served::default();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < end && !done.load(Ordering::SeqCst) => {
                thread::sleep(TICK);
            }
            Err(_) => return served,
        }
    };
    served.requests = 1;
    let ready = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(SERVER_IO)))
        .and_then(|()| stream.set_write_timeout(Some(SERVER_IO)));
    if ready.is_err() {
        return served;
    }
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 4_096 {
        if !matches!(stream.read(&mut byte), Ok(1)) {
            return served;
        }
        head.push(byte[0]);
    }
    if !head.starts_with(REQUEST_LINE.as_bytes()) || !head.ends_with(b"\r\n\r\n") {
        return served;
    }
    served.complete = stream
        .write_all(reply)
        .and_then(|()| stream.flush())
        .is_ok();
    served.sent = if served.complete { body as u64 } else { 0 };
    served
}

fn serve(
    mode: Mode,
    pcm: &[u8],
    done: Arc<AtomicBool>,
) -> Result<(SocketAddr, thread::JoinHandle<Served>), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| format!("cannot listen on loopback: {error}"))?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    if !addr.is_ipv4() || !addr.ip().is_loopback() || addr.port() == 0 {
        return Err("the lab server is not on an IPv4 loopback port".into());
    }
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let (reply, body) = response(mode, pcm);
    let handle = thread::Builder::new()
        .name("lab-server".into())
        .spawn(move || answer(listener, &reply, body, &done))
        .map_err(|error| format!("cannot start the lab server: {error}"))?;
    Ok((addr, handle))
}

fn until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if ready() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(TICK);
    }
}

struct Observed {
    mode: Mode,
    bytes: usize,
    stopped: Option<u64>,
    timed_out: bool,
    cancelled: bool,
    quiet: bool,
    released: bool,
    begins: u64,
    frames_in: u64,
    write_failures: u64,
    drains: u64,
    drain_failures: u64,
    discards: u64,
    frames_out: u64,
    report: Report,
    errno: Option<i32>,
    served: Served,
}

impl Observed {
    fn counts(&self) -> String {
        format!(
            "mode={} bytes_in={} frames_in={} frames_out={} begins={} drains={} drain_failures={} discards={} write_failures={} stopped_at={:?} served_bytes={} fault={:?} halt={:?} errno={:?}",
            self.mode.name(),
            self.bytes,
            self.frames_in,
            self.frames_out,
            self.begins,
            self.drains,
            self.drain_failures,
            self.discards,
            self.write_failures,
            self.stopped,
            self.served.sent,
            self.report.fault,
            self.report.halt,
            self.errno,
        )
    }

    fn faults(&self) -> Vec<&'static str> {
        let mut faults = Vec::new();
        let mut expect = |holds: bool, fault: &'static str| {
            if !holds {
                faults.push(fault);
            }
        };
        let input = (self.bytes / 2) as u64;
        expect(!self.cancelled, "cancelled by a signal");
        expect(!self.timed_out, "the run timed out");
        expect(self.quiet, "the player did not become quiet");
        expect(self.released, "the PCM was not released");
        expect(self.report.halt.is_none(), "the halt failed");
        expect(self.errno.is_none(), "an ALSA call failed");
        expect(self.served.requests == 1, "no single request was served");
        match self.mode {
            Mode::Play => {
                expect(self.report.fault.is_none(), "the sink reported a fault");
                expect(self.begins == 1, "the stream did not begin once");
                expect(self.frames_in == input, "not every input frame was played");
                expect(self.write_failures == 0, "a write failed");
                expect(
                    self.drains == 1 && self.drain_failures == 0,
                    "no clean drain",
                );
                expect(self.discards == 0, "the audio was discarded");
                expect(
                    self.frames_out == 2 * input,
                    "the output frame count is wrong",
                );
                expect(self.served.complete, "the response was not fully sent");
            }
            Mode::Stop => {
                expect(self.stopped.is_some(), "the stop never fired");
                expect(
                    matches!(self.report.fault, None | Some(Fault::Cancelled)),
                    "the sink reported an unexpected fault",
                );
                expect(self.discards >= 1, "the audio was not discarded");
                expect(
                    self.frames_out >= STOP_AFTER,
                    "too few frames before the stop",
                );
                expect(self.frames_out < 2 * input, "the stream ran to its end");
            }
            Mode::Malformed => {
                expect(self.report.fault.is_none(), "the sink reported a fault");
                expect(self.begins == 0, "a malformed stream began");
                expect(
                    self.frames_in == 0 && self.frames_out == 0,
                    "PCM was played",
                );
                expect(self.served.complete, "the response was not fully sent");
            }
            Mode::Truncated => {
                expect(self.report.fault.is_none(), "the sink reported a fault");
                expect(self.begins == 1, "the stream did not begin once");
                expect(
                    self.frames_in > 0 && self.frames_in < input,
                    "the played frames do not match a cut stream",
                );
                expect(self.write_failures == 0, "a write failed");
                expect(
                    self.drains == 1 && self.drain_failures == 0,
                    "no clean drain",
                );
                expect(self.discards == 0, "the audio was discarded");
                expect(
                    self.frames_out == 2 * self.frames_in,
                    "the output frame count is wrong",
                );
                expect(self.served.complete, "the response was not cut as planned");
            }
        }
        faults
    }
}

fn level() -> Result<Arc<Output>, String> {
    let output = Arc::new(Output::default());
    output.set_percent(100, "player-loop");
    output.set_muted(false, "player-loop");
    if output.level()
        != (Level {
            percent: 100,
            muted: false,
        })
    {
        return Err("the output level is not 100% unmuted".into());
    }
    Ok(output)
}

pub fn session<P: Pcm + Send + 'static>(
    mode: Mode,
    input: &[u8],
    open: impl FnOnce(Arc<AtomicU64>, Arc<Mutex<Option<i32>>>) -> Result<P, String>,
) -> Result<String, String> {
    let output = level()?;
    let frames = Arc::new(AtomicU64::new(0));
    let errno = Arc::new(Mutex::new(None));
    let report = Arc::new(Mutex::new(Report::default()));
    let stats = Arc::new(Stats::default());
    let released = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (addr, server) = serve(mode, input, Arc::clone(&done))?;
    let source = match open(Arc::clone(&frames), Arc::clone(&errno)) {
        Ok(pcm) => pcm,
        Err(error) => {
            done.store(true, Ordering::SeqCst);
            let _ = server.join();
            return Err(error);
        }
    };
    let chain = Probe {
        sink: dl2::Dl2::new(
            Reported::new(
                AlsaSink::new(source, dl2::FORMAT, BUFFER as u32),
                Arc::clone(&report),
            ),
            Arc::clone(&output),
        ),
        stats: Arc::clone(&stats),
        frame: INPUT.frame_bytes(),
        _release: Release(Arc::clone(&released)),
    };
    let limits = Limits {
        connect: Duration::from_secs(2),
        response: Duration::from_secs(3),
        stall: Duration::from_secs(2),
    };
    let origin = Origin::parse(&format!("http://{addr}{SOURCE_PATH}"))?;
    let player = Player::new(
        vec![origin],
        limits,
        Box::new(chain),
        Arc::clone(&output),
        Box::new(|| false),
    );
    let started = player.play(&format!("http://{addr}{SOURCE_PATH}{FILE}"), Order::now());
    let (mut stopped, mut timed_out, mut cancelled) = (None, false, false);
    if started.is_ok() {
        let audio = Duration::from_secs_f64(input.len() as f64 / 96_000.0);
        let end = Instant::now() + audio + RUN_SLACK;
        while !player.quiet() {
            if CANCEL.load(Ordering::SeqCst) {
                cancelled = true;
            }
            if Instant::now() >= end {
                timed_out = true;
            }
            if cancelled || timed_out {
                player.stop();
                break;
            }
            let out = frames.load(Ordering::SeqCst);
            if mode == Mode::Stop && stopped.is_none() && out >= STOP_AFTER {
                stopped = Some(out);
                player.stop();
            }
            thread::sleep(TICK);
        }
    }
    player.close();
    let quiet = until(QUIET_LIMIT, || player.quiet());
    drop(player);
    let released = until(RELEASE_LIMIT, || released.load(Ordering::SeqCst));
    done.store(true, Ordering::SeqCst);
    let served = server.join().unwrap_or_default();
    started.map_err(|error| format!("the player refused the source: {error}"))?;
    let observed = Observed {
        mode,
        bytes: input.len(),
        stopped,
        timed_out,
        cancelled,
        quiet,
        released,
        begins: stats.begins.load(Ordering::SeqCst),
        frames_in: stats.frames.load(Ordering::SeqCst),
        write_failures: stats.write_failures.load(Ordering::SeqCst),
        drains: stats.drains.load(Ordering::SeqCst),
        drain_failures: stats.drain_failures.load(Ordering::SeqCst),
        discards: stats.discards.load(Ordering::SeqCst),
        frames_out: frames.load(Ordering::SeqCst),
        report: *report.lock().unwrap_or_else(PoisonError::into_inner),
        errno: *errno.lock().unwrap_or_else(PoisonError::into_inner),
        served,
    };
    let faults = observed.faults();
    if faults.is_empty() {
        Ok(observed.counts())
    } else {
        Err(format!("{} ({})", faults.join("; "), observed.counts()))
    }
}

pub fn run(mode: Mode) -> Result<String, String> {
    require_marker()?;
    loopback::guard()?;
    loopback::install_handlers()?;
    let input = read_input()?;
    session(mode, &input, Device::open)
}
