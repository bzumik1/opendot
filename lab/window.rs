use super::*;
use crate::{
    alsa::{AlsaSink, Pcm, State as Pcms},
    ceiling::Ceiling,
    dl2::{self, Dl2},
    http_source::{Limits, tests::origin},
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::atomic::AtomicU64,
};

static MARKS: Mutex<Vec<(&'static str, Instant)>> = Mutex::new(Vec::new());
static TAKEN: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

pub(super) fn mark(name: &'static str) {
    MARKS.lock().unwrap().push((name, Instant::now()));
}

const BUFFER: u64 = 7_680;
const PERIOD: u64 = 960;
const RATE: u64 = 96_000;

struct Clock {
    state: Pcms,
    queued: u64,
    since: Instant,
    base: Instant,
}

impl Clock {
    fn advance(&mut self) {
        let now = Instant::now();
        if matches!(self.state, Pcms::Running | Pcms::Draining) {
            let played = (now.duration_since(self.since).as_nanos() * u128::from(RATE)
                / 1_000_000_000) as u64;
            if played >= self.queued {
                self.queued = 0;
                self.state = if self.state == Pcms::Draining {
                    Pcms::Setup
                } else {
                    Pcms::Xrun
                };
            } else {
                self.queued -= played;
            }
            if played > 0 {
                self.since += Duration::from_nanos(played * 1_000_000_000 / RATE);
            }
        }
    }
}

impl Pcm for Clock {
    fn prepare(&mut self) -> Result<(), i32> {
        self.state = Pcms::Prepared;
        self.queued = 0;
        Ok(())
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        self.advance();
        match self.state {
            Pcms::Xrun => return Err(32),
            Pcms::Prepared | Pcms::Running => {}
            _ => return Err(77),
        }
        let frames = (pcm.len() as u64 / 4).min(BUFFER - self.queued);
        if frames == 0 {
            return Err(11);
        }
        self.queued += frames;
        TAKEN.fetch_add(frames, Ordering::SeqCst);
        if self.state == Pcms::Prepared && self.queued >= BUFFER {
            self.state = Pcms::Running;
            self.since = Instant::now();
            RUNNING.store(true, Ordering::SeqCst);
            mark("running");
        }
        Ok(frames as usize)
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        self.advance();
        if self.state == Pcms::Xrun {
            return Err(32);
        }
        let space = BUFFER - self.queued;
        if space >= PERIOD {
            return Ok(true);
        }
        let need = Duration::from_nanos((PERIOD - space) * 1_000_000_000 / RATE);
        thread::sleep(if self.state == Pcms::Running { need.min(limit) } else { limit });
        Ok(true)
    }

    fn queued(&mut self) -> Result<u64, i32> {
        self.advance();
        Ok(self.queued)
    }

    fn state(&mut self) -> Pcms {
        self.advance();
        self.state
    }

    fn drain(&mut self) -> Result<(), i32> {
        self.advance();
        self.state = if self.queued > 0 {
            self.since = Instant::now();
            Pcms::Draining
        } else {
            Pcms::Setup
        };
        Ok(())
    }

    fn halt(&mut self) -> Result<(), i32> {
        self.state = Pcms::Setup;
        self.queued = 0;
        Ok(())
    }

    fn now(&mut self) -> Duration {
        self.base.elapsed()
    }

    fn sleep(&mut self, span: Duration) {
        thread::sleep(span);
    }
}

struct Probe<S> {
    inner: S,
    block: usize,
    chime: bool,
    report: bool,
}

impl<S: Sink> Sink for Probe<S> {
    fn begin(&mut self, format: Format) {
        self.chime = MARKS.lock().unwrap().iter().any(|mark| mark.0 == "pcm");
        if self.chime {
            self.block = 0;
            TAKEN.store(0, Ordering::SeqCst);
            RUNNING.store(false, Ordering::SeqCst);
        }
        self.inner.begin(format);
        if self.chime {
            mark("begin");
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let before = TAKEN.load(Ordering::SeqCst);
        let done = self.inner.write(pcm, cancel);
        if self.chime && done {
            self.block += 1;
            match self.block {
                1 => mark("w1"),
                5 => mark("w5"),
                _ => {}
            }
            if self.report && self.block <= 6 {
                let taken = TAKEN.load(Ordering::SeqCst);
                println!(
                    "SIM block {} ({} bytes in): device took {} frames, {} in all, running {}",
                    self.block,
                    pcm.len(),
                    taken - before,
                    taken,
                    RUNNING.load(Ordering::SeqCst)
                );
                if self.block == 6 {
                    self.report = false;
                }
            }
        }
        done
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.inner.drain(cancel)
    }

    fn discard(&mut self) {
        self.inner.discard();
    }
}

#[derive(Clone, Copy, Debug)]
enum Old {
    Nothing,
    AwaitingResponse,
    AwaitingAudio,
    Connecting,
    Playing,
}

fn server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut request = [0; 1024];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                if !request.contains("token=response") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                    let _ = stream.write_all(&header(48_000, 1, None));
                }
                if request.contains("token=playing") {
                    let block = 1000i16.to_le_bytes().repeat(4_800);
                    while stream.write_all(&block).is_ok() {}
                } else {
                    let _ = stream.read(&mut request.into_bytes()[..]);
                    thread::sleep(Duration::from_secs(40));
                }
            });
        }
    });
    addr
}

fn run(old: Old, trials: usize, dropped: SocketAddr) {
    let addr = server();
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let clock = Clock {
        state: Pcms::Setup,
        queued: 0,
        since: Instant::now(),
        base: Instant::now(),
    };
    let chain = Dl2::new(
        Ceiling::new(AlsaSink::new(clock, dl2::FORMAT, BUFFER as u32)),
        Arc::clone(&output),
    );
    let player = Player::new(
        vec![origin(addr), origin(dropped)],
        Limits::speech(),
        Box::new(Probe {
            inner: chain,
            block: 0,
            chime: false,
            report: matches!(old, Old::Nothing),
        }),
        output,
        Box::new(|| false),
    );
    let idle = || {
        let started = Instant::now();
        while player.shared.workers.load(Ordering::SeqCst) > 0 {
            assert!(started.elapsed() < Duration::from_secs(20), "{old:?}: a worker stays");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let names = ["thread", "locked", "pcm", "begin", "w1", "running", "w5"];
    let mut seen: Vec<Vec<f64>> = vec![Vec::new(); names.len()];
    let mut call = Vec::new();
    for _ in 0..trials {
        MARKS.lock().unwrap().clear();
        let token = match old {
            Old::Nothing => None,
            Old::AwaitingResponse => Some((addr, "response")),
            Old::AwaitingAudio => Some((addr, "audio")),
            Old::Connecting => Some((dropped, "response")),
            Old::Playing => Some((addr, "playing")),
        };
        if let Some((at, token)) = token {
            let url = format!("http://{at}/announce/x.wav?token={token}");
            player
                .speak(&[&url], Order::now(), super::tests::ticket().completion())
                .unwrap();
            thread::sleep(Duration::from_millis(if matches!(old, Old::Playing) { 600 } else { 100 }));
        }
        MARKS.lock().unwrap().clear();
        let entered = Instant::now();
        let started = player
            .chime(Sound::Finished(0), true, false)
            .unwrap_or_else(|declined| panic!("{old:?}: {}", declined.reason));
        let accepted = Instant::now();
        call.push(accepted.duration_since(entered).as_secs_f64() * 1000.0);
        while !MARKS.lock().unwrap().iter().any(|mark| mark.0 == "w5") {
            assert!(accepted.elapsed() < Duration::from_secs(10), "{old:?}: no fifth block");
            thread::sleep(Duration::from_millis(1));
        }
        for (name, values) in names.iter().zip(&mut seen) {
            let at = MARKS.lock().unwrap().iter().find(|mark| mark.0 == *name).map(|mark| mark.1);
            if let Some(at) = at {
                values.push(match at.checked_duration_since(accepted) {
                    Some(later) => later.as_secs_f64() * 1000.0,
                    None => -(accepted.duration_since(at).as_secs_f64() * 1000.0),
                });
            }
        }
        player.silence(started.id);
        idle();
    }
    let line = |name: &str, values: &mut Vec<f64>| {
        values.sort_by(f64::total_cmp);
        if !values.is_empty() {
            let at = |part: f64| values[((values.len() - 1) as f64 * part) as usize];
            println!(
                "WINDOW {old:?} {name}: n {} p50 {:.2} p99 {:.2} max {:.2} ms",
                values.len(),
                at(0.5),
                at(0.99),
                at(1.0)
            );
        }
    };
    line("chime-call", &mut call);
    for (name, values) in names.iter().zip(&mut seen) {
        line(name, values);
    }
    player.close();
}

#[test]
#[ignore]
fn lab_window() {
    let dropped: SocketAddr = "127.0.0.2:9999".parse().unwrap();
    let blocked = TcpStream::connect_timeout(&dropped, Duration::from_millis(500))
        .map_err(|error| error.kind());
    println!("SIM a connection to {dropped}: {blocked:?}");
    run(Old::Nothing, 200, dropped);
    run(Old::AwaitingResponse, 100, dropped);
    run(Old::AwaitingAudio, 100, dropped);
    run(Old::Connecting, 30, dropped);
    run(Old::Playing, 100, dropped);
    for _ in 0..3 {
        let started = Instant::now();
        let pcm = chime::pcm(Sound::Finished(0));
        println!(
            "SIM chime::pcm alone: {:.2} ms for {} bytes",
            started.elapsed().as_secs_f64() * 1000.0,
            pcm.len()
        );
    }
}
