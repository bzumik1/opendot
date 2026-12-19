#![allow(dead_code)]

#[cfg(not(feature = "announce"))]
compile_error!("build with the default feature set");

use std::{
    fs::{self, File},
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    os::unix::net::UnixStream,
    path::Path,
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

use alsa::{AlsaSink, Fault, Pcm, Report, Reported, State};
use announce::Player;
use http_source::{Limits, Origin};
use loopback::{BUFFER, CANCEL, Device};
use output::{Level, Order, Output, Playback};
use pcm::{Format, Sink};
use speech::{Speaker, Ticket};

const MARKER: &str = "opendot.player_loop=1";
const MARKER_KEY: &str = "opendot.player_loop";
const CMDLINE_LIMIT: u64 = 4_096;
const COMPATIBLE: &str = "proc/device-tree/compatible";
const NET: &str = "sys/class/net";
const MACHINE: &[u8] = b"linux,dummy-virt";
const LOOPBACK_NET: &str = "lo";
const FILE_LIMIT: u64 = 4_096;
const NET_LIMIT: usize = 64;
const CUE_FRAMES: u64 = 7_680;
const RESPONSE_DELAY: Duration = Duration::from_millis(400);
pub const INPUT: Format = Format {
    rate: 48_000,
    channels: 1,
};
pub const MIN_BYTES: usize = 48_000;
pub const MAX_BYTES: usize = 288_000;
const CHUNK: usize = 16_384;
const STOP_AFTER: u64 = 9_600;
const EIO: i32 = 5;
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(2);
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
    HaltFault,
    Malformed,
    Truncated,
    CueDelay,
    PairDelay,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "play" => Some(Self::Play),
            "stop" => Some(Self::Stop),
            "halt-fault" => Some(Self::HaltFault),
            "malformed" => Some(Self::Malformed),
            "truncated" => Some(Self::Truncated),
            "cue-delay" => Some(Self::CueDelay),
            "pair-delay" => Some(Self::PairDelay),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Stop => "stop",
            Self::HaltFault => "halt-fault",
            Self::Malformed => "malformed",
            Self::Truncated => "truncated",
            Self::CueDelay => "cue-delay",
            Self::PairDelay => "pair-delay",
        }
    }

    fn requests(self) -> u32 {
        match self {
            Self::PairDelay => 2,
            _ => 1,
        }
    }

    fn delay(self, request: u32) -> Duration {
        match (self, request) {
            (Self::CueDelay, 0) | (Self::PairDelay, 1) => RESPONSE_DELAY,
            _ => Duration::ZERO,
        }
    }

    fn budget(self, audio: Duration) -> Duration {
        match self {
            Self::PairDelay => 2 * audio + RESPONSE_DELAY,
            Self::CueDelay => audio + RESPONSE_DELAY + Duration::from_millis(160),
            _ => audio,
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
    segments: Mutex<Vec<u64>>,
}

impl Stats {
    fn open_segment(&self) {
        self.segments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(0);
    }

    fn grow_segment(&self, frames: u64) {
        if let Some(last) = self
            .segments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last_mut()
        {
            *last += frames;
        }
    }

    fn segments(&self) -> Vec<u64> {
        self.segments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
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
        self.stats.open_segment();
        self.sink.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let played = self.sink.write(pcm, cancel);
        if played {
            let frames = (pcm.len() / self.frame.max(1)) as u64;
            self.stats.frames.fetch_add(frames, Ordering::SeqCst);
            self.stats.grow_segment(frames);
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

    fn healthy(&self) -> bool {
        self.sink.healthy()
    }
}

struct Inject<P> {
    inner: P,
    armed: bool,
    injected: Arc<AtomicU64>,
}

impl<P: Pcm> Pcm for Inject<P> {
    fn prepare(&mut self) -> Result<(), i32> {
        self.inner.prepare()
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        self.inner.write(pcm)
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        self.inner.wait(limit)
    }

    fn queued(&mut self) -> Result<u64, i32> {
        self.inner.queued()
    }

    fn state(&mut self) -> State {
        self.inner.state()
    }

    fn drain(&mut self) -> Result<(), i32> {
        self.inner.drain()
    }

    fn halt(&mut self) -> Result<(), i32> {
        self.inner.halt()?;
        if self.armed && self.injected.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(EIO);
        }
        Ok(())
    }

    fn now(&mut self) -> Duration {
        self.inner.now()
    }

    fn sleep(&mut self, span: Duration) {
        self.inner.sleep(span);
    }
}

#[derive(Default)]
struct HaltProbe {
    injected: u64,
    healthy_quiet: Option<bool>,
    refused: Option<String>,
    healthy_after: Option<bool>,
    shutdown: Duration,
}

#[derive(Default)]
struct Served {
    watch_failed: bool,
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

fn read_small(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(FILE_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(format!("{} is too long", path.display()));
    }
    Ok(bytes)
}

pub fn virtual_machine(compatible: &[u8]) -> bool {
    compatible
        .split(|byte| *byte == 0)
        .any(|entry| entry == MACHINE)
}

pub fn only_loopback_net(names: &[std::ffi::OsString]) -> bool {
    matches!(names, [name] if name == LOOPBACK_NET)
}

pub fn require_virtual(root: &Path) -> Result<(), String> {
    let compatible = read_small(&root.join(COMPATIBLE))?;
    if !virtual_machine(&compatible) {
        return Err("the machine is not compatible with linux,dummy-virt".into());
    }
    let net = root.join(NET);
    let mut names = Vec::new();
    for entry in
        fs::read_dir(&net).map_err(|error| format!("cannot list {}: {error}", net.display()))?
    {
        names.push(entry.map_err(|error| error.to_string())?.file_name());
        if names.len() > NET_LIMIT {
            return Err("there are too many network interfaces".into());
        }
    }
    if !only_loopback_net(&names) {
        return Err(format!("the network is not only {LOOPBACK_NET}"));
    }
    Ok(())
}

pub fn check_input(bytes: usize) -> Result<(), String> {
    if !(MIN_BYTES..=MAX_BYTES).contains(&bytes) || !bytes.is_multiple_of(2) {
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

struct Reply {
    bytes: Vec<u8>,
    body: usize,
    delay: Duration,
}

fn pause(span: Duration, done: &AtomicBool) {
    let end = Instant::now() + span;
    while Instant::now() < end && !done.load(Ordering::SeqCst) {
        thread::sleep(TICK);
    }
}

fn exchange(
    listener: &TcpListener,
    reply: &Reply,
    limit: Duration,
    done: &AtomicBool,
    served: &mut Served,
) -> bool {
    let end = Instant::now() + limit;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < end && !done.load(Ordering::SeqCst) => {
                thread::sleep(TICK);
            }
            Err(_) => return false,
        }
    };
    served.requests += 1;
    let ready = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(SERVER_IO)))
        .and_then(|()| stream.set_write_timeout(Some(SERVER_IO)));
    if ready.is_err() {
        return false;
    }
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 4_096 {
        if !matches!(stream.read(&mut byte), Ok(1)) {
            return false;
        }
        head.push(byte[0]);
    }
    if !head.starts_with(REQUEST_LINE.as_bytes()) || !head.ends_with(b"\r\n\r\n") {
        return false;
    }
    pause(reply.delay, done);
    let sent = stream
        .write_all(&reply.bytes)
        .and_then(|()| stream.flush())
        .is_ok();
    if sent {
        served.sent += reply.body as u64;
    }
    sent
}

fn answer(
    listener: TcpListener,
    replies: &[Reply],
    later: Duration,
    done: &AtomicBool,
    watch: bool,
) -> Served {
    let mut served = Served::default();
    let mut complete = true;
    for (index, reply) in replies.iter().enumerate() {
        let limit = if index == 0 {
            ACCEPT_LIMIT
        } else {
            ACCEPT_LIMIT + later
        };
        if !exchange(&listener, reply, limit, done, &mut served) {
            complete = false;
            break;
        }
    }
    served.complete = complete;
    if watch {
        loop {
            let finished = done.load(Ordering::SeqCst);
            match listener.accept() {
                Ok(_) => {
                    served.requests += 1;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    served.watch_failed = true;
                    break;
                }
            }
            if finished {
                break;
            }
            thread::sleep(TICK);
        }
    }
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
    let (bytes, body) = response(mode, pcm);
    let replies: Vec<Reply> = (0..mode.requests())
        .map(|request| Reply {
            bytes: bytes.clone(),
            body,
            delay: mode.delay(request),
        })
        .collect();
    let later = audio_time(pcm.len());
    let watch = mode == Mode::HaltFault;
    let handle = thread::Builder::new()
        .name("lab-server".into())
        .spawn(move || answer(listener, &replies, later, &done, watch))
        .map_err(|error| format!("cannot start the lab server: {error}"))?;
    Ok((addr, handle))
}

fn audio_time(bytes: usize) -> Duration {
    Duration::from_secs_f64(bytes as f64 / 96_000.0)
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
    closed: bool,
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
    segments: Vec<u64>,
    ticket: Option<bool>,
    woken: bool,
    halt_probe: HaltProbe,
}

impl Observed {
    fn counts(&self) -> String {
        let mut text = self.base_counts();
        if self.mode == Mode::HaltFault {
            let probe = &self.halt_probe;
            text.push_str(&format!(
                " injected={} healthy_at_quiet={:?} refused={:?} healthy_after={:?} shutdown_ms={}",
                probe.injected,
                probe.healthy_quiet,
                probe.refused,
                probe.healthy_after,
                probe.shutdown.as_millis(),
            ));
        }
        text
    }

    fn base_counts(&self) -> String {
        format!(
            "mode={} bytes_in={} frames_in={} frames_out={} begins={} drains={} drain_failures={} discards={} write_failures={} stopped_at={:?} served_bytes={} fault={:?} halt={:?} errno={:?} requests={} segments={:?} ticket={:?}",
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
            self.served.requests,
            self.segments,
            self.ticket,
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
        let halt_fault = self.mode == Mode::HaltFault;
        if halt_fault {
            expect(!self.served.watch_failed, "the loopback listener failed");
            expect(!self.closed, "the player reported a clean close");
        } else {
            expect(self.closed, "the player did not close cleanly");
            expect(self.report.halt.is_none(), "the halt failed");
        }
        expect(self.released, "the PCM was not released");
        expect(self.errno.is_none(), "an ALSA call failed");
        expect(
            self.served.requests == self.mode.requests(),
            "the wrong number of requests was served",
        );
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
            Mode::HaltFault => {
                let probe = &self.halt_probe;
                expect(self.stopped.is_some(), "the stop never fired");
                expect(probe.injected == 1, "the halt fault was not injected once");
                expect(self.report.halt == Some(EIO), "the halt did not report EIO");
                expect(
                    matches!(self.report.fault, Some(Fault::Cancelled | Fault::Halt(EIO))),
                    "the sink reported an unexpected fault",
                );
                expect(self.begins == 1, "the stream did not begin once");
                expect(self.discards >= 1, "the audio was not discarded");
                expect(
                    self.frames_out >= STOP_AFTER,
                    "too few frames before the stop",
                );
                expect(self.frames_out < 2 * input, "the stream ran to its end");
                expect(
                    probe.healthy_quiet == Some(false),
                    "the player was healthy once quiet",
                );
                expect(
                    probe.refused.as_deref() == Some("the output failed"),
                    "a further play was not refused as a failed output",
                );
                expect(
                    probe.healthy_after == Some(false),
                    "the player recovered after the failure",
                );
                expect(
                    probe.shutdown < SHUTDOWN_LIMIT,
                    "the shutdown was not bounded",
                );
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
            Mode::CueDelay | Mode::PairDelay => {
                let pair = self.mode == Mode::PairDelay;
                let streams = if pair {
                    vec![input, input]
                } else {
                    vec![CUE_FRAMES, input]
                };
                let total: u64 = streams.iter().sum();
                expect(self.report.fault.is_none(), "the sink reported a fault");
                expect(self.begins == 2, "the streams did not begin exactly twice");
                expect(
                    self.drains == 2 && self.drain_failures == 0,
                    "no clean drain after each stream",
                );
                expect(
                    self.segments == streams,
                    "the streams have the wrong frames",
                );
                expect(self.frames_in == total, "the played frame count is wrong");
                expect(self.write_failures == 0, "a write failed");
                expect(self.discards == 0, "the audio was discarded");
                expect(
                    self.frames_out == 2 * total,
                    "the output frame count is wrong",
                );
                expect(self.served.complete, "the responses were not fully sent");
                if pair {
                    expect(
                        self.ticket == Some(true),
                        "the ticket did not report success",
                    );
                    expect(self.woken, "the ticket did not wake its peer once");
                }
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
    let (mut wake, waker) = UnixStream::pair().map_err(|error| error.to_string())?;
    wake.set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let frames = Arc::new(AtomicU64::new(0));
    let errno = Arc::new(Mutex::new(None));
    let report = Arc::new(Mutex::new(Report::default()));
    let stats = Arc::new(Stats::default());
    let released = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (addr, server) = serve(mode, input, Arc::clone(&done))?;
    let injected = Arc::new(AtomicU64::new(0));
    let source = match open(Arc::clone(&frames), Arc::clone(&errno)) {
        Ok(pcm) => Inject {
            inner: pcm,
            armed: mode == Mode::HaltFault,
            injected: Arc::clone(&injected),
        },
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
    let url = format!("http://{addr}{SOURCE_PATH}{FILE}");
    let ticket = Ticket::new(Arc::new(waker));
    let started = match mode {
        Mode::CueDelay => player.announce(&url, Order::now()),
        Mode::PairDelay => player
            .speak(&[&url, &url], Order::now(), ticket.completion())
            .map(|_| ()),
        _ => player.play(&url, Order::now()),
    };
    let (mut stopped, mut timed_out, mut cancelled) = (None, false, false);
    let mut probe = HaltProbe::default();
    if started.is_ok() {
        let end = Instant::now() + mode.budget(audio_time(input.len())) + RUN_SLACK;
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
            if matches!(mode, Mode::Stop | Mode::HaltFault)
                && stopped.is_none()
                && out >= STOP_AFTER
            {
                stopped = Some(out);
                player.stop();
            }
            thread::sleep(TICK);
        }
    }
    if mode == Mode::HaltFault && started.is_ok() && !cancelled && !timed_out {
        probe.healthy_quiet = Some(player.healthy());
        probe.refused = player.play(&url, Order::now()).err();
        probe.healthy_after = Some(player.healthy());
    }
    let shutdown_start = Instant::now();
    player.close();
    let limit = if mode == Mode::HaltFault {
        SHUTDOWN_LIMIT
    } else {
        QUIET_LIMIT
    };
    let closed = player.wait_closed(shutdown_start + limit);
    probe.shutdown = shutdown_start.elapsed();
    drop(player);
    let released = until(RELEASE_LIMIT, || released.load(Ordering::SeqCst));
    if mode == Mode::PairDelay {
        until(RELEASE_LIMIT, || ticket.played().is_some());
    }
    let woken = wake.read(&mut [0u8; 8]).is_ok_and(|count| count == 1);
    done.store(true, Ordering::SeqCst);
    let served = server.join().unwrap_or_default();
    probe.injected = injected.load(Ordering::SeqCst);
    started.map_err(|error| format!("the player refused the source: {error}"))?;
    let observed = Observed {
        mode,
        bytes: input.len(),
        stopped,
        timed_out,
        cancelled,
        closed,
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
        segments: stats.segments(),
        ticket: ticket.played(),
        woken,
        halt_probe: probe,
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
    require_virtual(Path::new("/"))?;
    loopback::guard()?;
    loopback::install_handlers()?;
    let input = read_input()?;
    session(mode, &input, Device::open)
}
