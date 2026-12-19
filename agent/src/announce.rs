use crate::{
    http_source::{self, Limits, Origin, Refusal},
    wav::{BLOCK_BYTES, DecodeError, Decoder, Format},
};
use std::{
    f64::consts::PI,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const MAX_WORKERS: usize = 2;
const CUE_FORMAT: Format = Format {
    rate: 48_000,
    channels: 1,
};
const CUE_TONES: [(f64, f64); 2] = [(880.0, 0.07), (1320.0, 0.09)];
const CUE_AMPLITUDE: f64 = 0.25;
const CUE_FADE_S: f64 = 0.005;
const SINK_LEAD: Duration = Duration::from_millis(200);
const SINK_SLICE: Duration = Duration::from_millis(10);

pub trait Sink: Send {
    fn begin(&mut self, format: Format);
    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool;
    fn drain(&mut self, cancel: &AtomicBool) -> bool;
}

pub type SinkFactory = Arc<dyn Fn() -> Box<dyn Sink> + Send + Sync>;

pub struct SoftwareSink {
    lead: Duration,
    base: Instant,
    rate: u32,
    channels: u16,
    frames: u64,
}

impl SoftwareSink {
    pub fn new(lead: Duration) -> Self {
        Self {
            lead,
            base: Instant::now(),
            rate: CUE_FORMAT.rate,
            channels: CUE_FORMAT.channels,
            frames: 0,
        }
    }

    pub fn factory() -> SinkFactory {
        Arc::new(|| Box::new(Self::new(SINK_LEAD)))
    }

    fn end(&self) -> Instant {
        self.base + Duration::from_secs_f64(self.frames as f64 / f64::from(self.rate))
    }

    fn wait_until(target: Instant, cancel: &AtomicBool) -> bool {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= target {
                return true;
            }
            thread::sleep((target - now).min(SINK_SLICE));
        }
    }
}

impl Sink for SoftwareSink {
    fn begin(&mut self, format: Format) {
        self.base = self.end().max(Instant::now());
        self.rate = format.rate;
        self.channels = format.channels;
        self.frames = 0;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.frames += (pcm.len() / (usize::from(self.channels) * 2)) as u64;
        Self::wait_until(
            self.end().checked_sub(self.lead).unwrap_or(self.base),
            cancel,
        )
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        Self::wait_until(self.end(), cancel)
    }
}

pub fn cue() -> &'static [u8] {
    static CUE: OnceLock<Vec<u8>> = OnceLock::new();
    CUE.get_or_init(|| {
        let rate = f64::from(CUE_FORMAT.rate);
        let mut pcm = Vec::new();
        for (frequency, seconds) in CUE_TONES {
            let count = (seconds * rate) as usize;
            for index in 0..count {
                let t = index as f64 / rate;
                let edge = t.min(seconds - t).min(CUE_FADE_S) / CUE_FADE_S;
                let envelope = 0.5 - 0.5 * (PI * edge).cos();
                let sample = CUE_AMPLITUDE * envelope * (2.0 * PI * frequency * t).sin();
                pcm.extend_from_slice(&((sample * f64::from(i16::MAX)) as i16).to_le_bytes());
            }
        }
        pcm
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Finished,
    Stopped,
    Replaced,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub cue: Duration,
    pub response: Option<Duration>,
    pub first_block: Option<Duration>,
    pub format: Option<Format>,
    pub frames: u64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub playing: bool,
    pub last: Option<Report>,
    last_id: u64,
}

struct Job {
    id: u64,
    cancel: Arc<AtomicBool>,
}

struct Shared {
    status: Mutex<Status>,
    version: AtomicU64,
    current: Mutex<Option<Job>>,
    workers: AtomicUsize,
    next_id: AtomicU64,
}

impl Shared {
    fn lock_status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_current(&self) -> MutexGuard<'_, Option<Job>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn started(&self, id: u64) {
        let current = self.lock_current();
        if current.as_ref().is_some_and(|job| job.id == id) {
            self.lock_status().playing = true;
            self.version.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn finished(&self, id: u64, report: Report) {
        let mut current = self.lock_current();
        let is_current = current.as_ref().is_some_and(|job| job.id == id);
        if is_current {
            *current = None;
        }
        let mut status = self.lock_status();
        if id >= status.last_id {
            status.last_id = id;
            status.last = Some(report);
        }
        if is_current {
            status.playing = false;
            self.version.fetch_add(1, Ordering::SeqCst);
        }
    }
}

struct Worker(Arc<Shared>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.0.workers.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Player {
    origin: Origin,
    limits: Limits,
    sink: SinkFactory,
    shared: Arc<Shared>,
}

impl Player {
    pub fn new(origin: Origin, limits: Limits, sink: SinkFactory) -> Self {
        Self {
            origin,
            limits,
            sink,
            shared: Arc::new(Shared {
                status: Mutex::new(Status::default()),
                version: AtomicU64::new(0),
                current: Mutex::new(None),
                workers: AtomicUsize::new(0),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    pub fn version(&self) -> u64 {
        self.shared.version.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> Status {
        self.shared.lock_status().clone()
    }

    pub fn announce(&self, url: &str, received: Instant) -> Result<(), Refusal> {
        let target = self.origin.admit(url)?.to_string();
        if self.shared.workers.fetch_add(1, Ordering::SeqCst) >= MAX_WORKERS {
            self.shared.workers.fetch_sub(1, Ordering::SeqCst);
            eprintln!("announce: busy, command dropped");
            return Err(Refusal::Cancelled);
        }
        let worker = Worker(Arc::clone(&self.shared));
        let cancel = Arc::new(AtomicBool::new(false));
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        if let Some(previous) = self.shared.lock_current().replace(Job {
            id,
            cancel: Arc::clone(&cancel),
        }) {
            previous.cancel.store(true, Ordering::SeqCst);
        }
        let origin = self.origin.clone();
        let limits = self.limits;
        let sink = (self.sink)();
        let spawned = thread::Builder::new()
            .name("announce".into())
            .spawn(move || {
                let shared = Arc::clone(&worker.0);
                let report = run(
                    &shared, id, &origin, &target, limits, sink, &cancel, received,
                );
                log_end(&report);
                shared.finished(id, report);
                drop(worker);
            });
        if spawned.is_err() {
            self.stop();
            eprintln!("announce: cannot start a thread");
            return Err(Refusal::Io);
        }
        Ok(())
    }

    pub fn stop(&self) {
        let Some(job) = self.shared.lock_current().take() else {
            return;
        };
        job.cancel.store(true, Ordering::SeqCst);
        let mut status = self.shared.lock_status();
        status.playing = false;
        drop(status);
        self.shared.version.fetch_add(1, Ordering::SeqCst);
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    shared: &Shared,
    id: u64,
    origin: &Origin,
    target: &str,
    limits: Limits,
    mut sink: Box<dyn Sink>,
    cancel: &Arc<AtomicBool>,
    received: Instant,
) -> Report {
    let mut report = Report {
        cue: Duration::ZERO,
        response: None,
        first_block: None,
        format: None,
        frames: 0,
        outcome: Outcome::Finished,
    };
    let interrupted = |cancel: &AtomicBool| {
        if !cancel.load(Ordering::SeqCst) {
            return None;
        }
        let current = shared.lock_current();
        Some(if current.is_some() {
            Outcome::Replaced
        } else {
            Outcome::Stopped
        })
    };
    sink.begin(CUE_FORMAT);
    for (index, block) in cue().chunks(BLOCK_BYTES).enumerate() {
        if index == 0 {
            report.cue = received.elapsed();
            shared.started(id);
        }
        if !sink.write(block, cancel) {
            break;
        }
    }
    if let Some(outcome) = interrupted(cancel) {
        report.outcome = outcome;
        return report;
    }
    let body = match http_source::fetch(origin, target, limits, Arc::clone(cancel)) {
        Ok(body) => body,
        Err(refusal) => {
            report.outcome =
                interrupted(cancel).unwrap_or_else(|| Outcome::Failed(refusal.describe()));
            return report;
        }
    };
    report.response = Some(body.responded - received);
    let mut decoder = match Decoder::open(body) {
        Ok(decoder) => decoder,
        Err(error) => {
            report.outcome = interrupted(cancel).unwrap_or_else(|| failed(error));
            return report;
        }
    };
    let format = decoder.format();
    report.format = Some(format);
    sink.begin(format);
    loop {
        let block = match decoder.next_block() {
            Ok(Some(block)) => block,
            Ok(None) => break,
            Err(error) => {
                report.outcome =
                    interrupted(cancel).unwrap_or_else(|| failed(DecodeError::Io(error)));
                return report;
            }
        };
        if report.first_block.is_none() {
            report.first_block = Some(received.elapsed());
            log_start(&report);
        }
        report.frames += (block.len() / format.frame_bytes()) as u64;
        if !sink.write(block, cancel) {
            break;
        }
    }
    if report.first_block.is_none() && interrupted(cancel).is_none() {
        report.outcome = Outcome::Failed("no audio in the stream".into());
        return report;
    }
    if !sink.drain(cancel) || cancel.load(Ordering::SeqCst) {
        report.outcome = interrupted(cancel).unwrap_or(Outcome::Stopped);
    }
    report
}

fn failed(error: DecodeError) -> Outcome {
    Outcome::Failed(match error {
        DecodeError::Wav(wav) => wav.describe().into(),
        DecodeError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            "stream ended early".into()
        }
        DecodeError::Io(io) => Refusal::from_io(&io).describe(),
    })
}

fn millis(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.0)
}

fn log_start(report: &Report) {
    let (Some(response), Some(first), Some(format)) =
        (report.response, report.first_block, report.format)
    else {
        return;
    };
    eprintln!(
        "announce: first block {} after the command (cue {}, source response {}, decode {}), {} Hz {} ch",
        millis(first),
        millis(report.cue),
        millis(response),
        millis(first.saturating_sub(response)),
        format.rate,
        format.channels
    );
}

fn log_end(report: &Report) {
    let outcome = match &report.outcome {
        Outcome::Finished => "finished".to_string(),
        Outcome::Stopped => "stopped".to_string(),
        Outcome::Replaced => "replaced".to_string(),
        Outcome::Failed(reason) => format!("failed: {reason}"),
    };
    let seconds = report
        .format
        .map_or(0.0, |f| report.frames as f64 / f64::from(f.rate));
    eprintln!("announce: ended ({outcome}) after {seconds:.2} s of stream audio");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        http_source::tests::{Script, origin, quick, read_request, serve},
        wav::tests::{header, pcm},
    };
    use std::{
        io::Write,
        net::{SocketAddr, TcpListener},
        sync::mpsc,
    };

    #[derive(Default)]
    struct Record {
        formats: Vec<Format>,
        stream: Vec<u8>,
        cue_bytes: usize,
        largest_block: usize,
    }

    struct RecordingSink(Arc<Mutex<Record>>, mpsc::Sender<()>);

    impl Sink for RecordingSink {
        fn begin(&mut self, format: Format) {
            self.0.lock().unwrap().formats.push(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            let mut record = self.0.lock().unwrap();
            record.largest_block = record.largest_block.max(pcm.len());
            if record.formats.len() == 1 {
                record.cue_bytes += pcm.len();
            } else {
                if record.stream.is_empty() {
                    let _ = self.1.send(());
                }
                record.stream.extend_from_slice(pcm);
            }
            !cancel.load(Ordering::SeqCst)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            !cancel.load(Ordering::SeqCst)
        }
    }

    struct Harness {
        player: Player,
        record: Arc<Mutex<Record>>,
        first_block: mpsc::Receiver<()>,
    }

    fn harness(addr: SocketAddr) -> Harness {
        let record = Arc::new(Mutex::new(Record::default()));
        let (sender, first_block) = mpsc::channel();
        let shared = Arc::clone(&record);
        let sender = Mutex::new(sender);
        let player = Player::new(
            origin(addr),
            quick(),
            Arc::new(move || {
                *shared.lock().unwrap() = Record::default();
                Box::new(RecordingSink(
                    Arc::clone(&shared),
                    sender.lock().unwrap().clone(),
                ))
            }),
        );
        Harness {
            player,
            record,
            first_block,
        }
    }

    fn url(addr: SocketAddr) -> String {
        format!("http://{addr}/announce/x.wav?token=t")
    }

    fn settle(player: &Player) -> Report {
        let started = Instant::now();
        loop {
            let idle = player.shared.lock_current().is_none();
            if idle && player.shared.workers.load(Ordering::SeqCst) == 0 {
                let status = player.status();
                assert!(!status.playing);
                return status.last.expect("no report");
            }
            assert!(started.elapsed() < Duration::from_secs(3), "did not settle");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn chunked(stream: &mut std::net::TcpStream, bytes: &[u8]) {
        let _ = write!(stream, "{:x}\r\n", bytes.len());
        let _ = stream.write_all(bytes);
        let _ = stream.write_all(b"\r\n");
    }

    #[test]
    fn cue_is_short_and_local() {
        let cue = cue();
        let seconds = cue.len() as f64 / 2.0 / f64::from(CUE_FORMAT.rate);
        assert!((0.15..0.2).contains(&seconds), "{seconds}");
        let peak = cue
            .chunks(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert!(peak > 7000 && peak <= 8192, "{peak}");
        assert!(i16::from_le_bytes([cue[0], cue[1]]).unsigned_abs() < 100);
    }

    #[test]
    fn first_block_before_the_whole_file() {
        let audio = pcm(48_000);
        let (go, wait) = mpsc::channel::<()>();
        let sent = audio.clone();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            chunked(&mut s, &header(16_000, 1, None));
            chunked(&mut s, &sent[..BLOCK_BYTES]);
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            for piece in sent[BLOCK_BYTES..].chunks(1000) {
                chunked(&mut s, piece);
            }
            let _ = s.write_all(b"0\r\n\r\n");
        });
        let h = harness(script.addr);
        h.player
            .announce(&url(script.addr), Instant::now())
            .unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(h.player.status().playing);
        let started = Instant::now();
        while h.record.lock().unwrap().stream.len() < BLOCK_BYTES {
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(h.record.lock().unwrap().stream, audio[..BLOCK_BYTES]);
        assert!(h.player.status().last.is_none());
        go.send(()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 24_000);
        assert!(report.cue <= report.response.unwrap());
        assert!(report.response.unwrap() <= report.first_block.unwrap());
        let record = h.record.lock().unwrap();
        assert_eq!(record.stream, audio);
        assert_eq!(record.cue_bytes, cue().len());
        assert_eq!(
            record.formats,
            [
                CUE_FORMAT,
                Format {
                    rate: 16_000,
                    channels: 1
                }
            ]
        );
        assert!(record.largest_block <= BLOCK_BYTES);
        let request = script.handle.join().unwrap().unwrap();
        assert!(request.starts_with("GET /announce/x.wav?token=t HTTP/1.1"));
    }

    #[test]
    fn response_time_is_kept_apart_from_decoding() {
        let script = serve(|mut s| {
            thread::sleep(Duration::from_millis(250));
            let mut body = header(48_000, 1, Some(9600));
            body.extend_from_slice(&pcm(9600));
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(&body);
        });
        let h = harness(script.addr);
        h.player
            .announce(&url(script.addr), Instant::now())
            .unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        let response = report.response.unwrap();
        assert!(response >= Duration::from_millis(250), "{response:?}");
        assert!(report.cue < Duration::from_millis(50), "{:?}", report.cue);
        let decode = report.first_block.unwrap() - response;
        assert!(decode < Duration::from_millis(50), "{decode:?}");
    }

    #[test]
    fn stop_and_replace_interrupt_quickly() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(8000));
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(script.addr);
        h.player
            .announce(&url(script.addr), Instant::now())
            .unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        let version = h.player.version();
        let started = Instant::now();
        h.player.stop();
        assert!(!h.player.status().playing);
        assert!(h.player.version() > version);
        let report = loop {
            if let Some(report) = h.player.status().last {
                break report;
            }
            assert!(started.elapsed() < Duration::from_secs(2), "no report");
            thread::sleep(Duration::from_millis(2));
        };
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(report.outcome, Outcome::Stopped);
        drop(hold);

        let (hold, release) = mpsc::channel::<()>();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            read_request(&mut first);
            let _ = first.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = first.write_all(&header(48_000, 1, None));
            let _ = first.write_all(&pcm(8000));
            let (mut second, _) = listener.accept().unwrap();
            read_request(&mut second);
            let _ = second.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = second.write_all(&header(8_000, 2, None));
            let _ = second.write_all(&pcm(400));
            drop(second);
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(addr);
        h.player.announce(&url(addr), Instant::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.announce(&url(addr), Instant::now()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 100);
        drop(hold);
        server.join().unwrap();
    }

    #[test]
    fn errors_end_idle_and_the_next_announcement_plays() {
        let failures: [(&[u8], &str); 4] = [
            (b"HTTP/1.1 404 Not Found\r\n\r\n", "HTTP status 404"),
            (
                b"HTTP/1.1 302 Found\r\nLocation: /announce/y.wav\r\n\r\n",
                "redirect refused",
            ),
            (
                b"HTTP/1.1 200 OK\r\n\r\nID3\x04\0\0\0\0\0\0\0\0\0\0",
                "not a WAV stream",
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nRIFF",
                "WAV header truncated",
            ),
        ];
        for (response, reason) in failures {
            let script = serve(move |mut s| {
                let _ = s.write_all(response);
            });
            let h = harness(script.addr);
            h.player
                .announce(&url(script.addr), Instant::now())
                .unwrap();
            assert_eq!(settle(&h.player).outcome, Outcome::Failed(reason.into()));
            let script2: Script = serve(|mut s| {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                let _ = s.write_all(&header(48_000, 1, None));
                let _ = s.write_all(&pcm(960));
            });
            let h = Harness {
                player: Player::new(origin(script2.addr), quick(), h.player.sink),
                ..h
            };
            h.player
                .announce(&url(script2.addr), Instant::now())
                .unwrap();
            assert_eq!(settle(&h.player).outcome, Outcome::Finished);
        }
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2000\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
        });
        let h = harness(script.addr);
        h.player
            .announce(&url(script.addr), Instant::now())
            .unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Failed("stream ended early".into()));
        assert_eq!(report.frames, 480);
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(script.addr);
        h.player
            .announce(&url(script.addr), Instant::now())
            .unwrap();
        assert_eq!(
            settle(&h.player).outcome,
            Outcome::Failed("stream stalled".into())
        );
        drop(hold);
    }

    #[test]
    fn refused_sources_open_no_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let h = harness(addr);
        for bad in [
            format!("http://{addr}/elsewhere/x.wav"),
            format!("http://127.0.0.1:{}/announce/x.wav", addr.port() + 1),
            format!("http://{addr}/announce/../x.wav"),
            "https://example.com/announce/x.wav".to_string(),
        ] {
            assert_eq!(
                h.player.announce(&bad, Instant::now()),
                Err(Refusal::NotApproved)
            );
        }
        thread::sleep(Duration::from_millis(50));
        assert!(listener.accept().is_err());
        assert_eq!(h.player.version(), 0);
        assert!(h.player.status().last.is_none());
    }

    #[test]
    fn worker_count_is_bounded() {
        let (hold, release) = mpsc::channel::<()>();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let mut held = Vec::new();
            while let Ok((s, _)) = listener.accept() {
                held.push(s);
                if held.len() == 4 {
                    break;
                }
            }
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(addr);
        let mut accepted = 0;
        for _ in 0..10 {
            if h.player.announce(&url(addr), Instant::now()).is_ok() {
                accepted += 1;
            }
        }
        assert!((1..=MAX_WORKERS).contains(&accepted), "{accepted}");
        assert!(h.player.shared.workers.load(Ordering::SeqCst) <= MAX_WORKERS);
        h.player.stop();
        settle(&h.player);
        drop(hold);
    }

    #[test]
    fn software_sink_paces_to_the_stream_clock() {
        let mut sink = SoftwareSink::new(Duration::from_millis(50));
        let cancel = AtomicBool::new(false);
        sink.begin(Format {
            rate: 8_000,
            channels: 1,
        });
        let started = Instant::now();
        assert!(sink.write(&[0; 1600], &cancel));
        let first = started.elapsed();
        assert!(
            first >= Duration::from_millis(45) && first < Duration::from_millis(80),
            "{first:?}"
        );
        assert!(sink.write(&[0; 1600], &cancel));
        let lead = started.elapsed();
        assert!(
            lead >= Duration::from_millis(140) && lead < Duration::from_millis(200),
            "{lead:?}"
        );
        assert!(sink.drain(&cancel));
        let all = started.elapsed();
        assert!(
            all >= Duration::from_millis(200) && all < Duration::from_millis(260),
            "{all:?}"
        );
        cancel.store(true, Ordering::SeqCst);
        let started = Instant::now();
        assert!(!sink.write(&[0; 16_000], &cancel));
        assert!(started.elapsed() < Duration::from_millis(20));
    }
}
