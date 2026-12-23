use super::{Command, MAX_SLOW_MS, Message, Profile, RETRY};
use opendot_peripherals::{
    indicator::{Change, Indicator, Leds, Outcome},
    ring::{MODULES, ModuleState},
    scene::{Mute, Order, State, Voice, Volume},
    simulate::{self, SimulatedLeds},
};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command as Process, ExitCode, Stdio},
    sync::mpsc::Sender,
    thread,
    time::Duration,
};

const RELEASE: u8 = 0;
const READY: u8 = 1;
const WAITING: u8 = 2;
const IDLE: u8 = 3;
const PROBE: u8 = 5;
const REFRESH: u8 = 6;
const FAIL: u8 = 7;
const TAKE: u8 = 8;
const GIVE: u8 = 9;
const SLOW: u8 = 10;
const SPEAKING: u8 = 11;
const ERROR: u8 = 12;
const COUNTDOWN: u8 = 13;
const RINGING: u8 = 14;

struct Linked {
    leds: SimulatedLeds,
    peer: Option<UnixStream>,
    delay: Duration,
}

impl Leds for Linked {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        self.leds.state(module)
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        if let Some(peer) = &self.peer {
            let mut fd = libc::pollfd {
                fd: peer.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut fd, 1, self.delay.as_millis() as i32) };
            if ready < 0 {
                return Err(io::Error::last_os_error());
            }
            if ready != 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        } else if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }
        self.leds.write(module, change)
    }
}

type Ring = Indicator<Linked>;

fn ring(profile: Profile) -> Ring {
    let ring = simulate::ring(profile.chip);
    let leds = Linked {
        leds: SimulatedLeds::new(&ring),
        peer: None,
        delay: Duration::ZERO,
    };
    Indicator::new(ring, leds, profile.ceiling, Order::Unknown)
}

#[derive(Clone, Copy)]
struct Request(u8, u8, u32);

impl Request {
    fn show(state: &State) -> Self {
        if state.mute != Mute::Off {
            return Self(RELEASE, 0, 0);
        }
        let dim = state.dim.into();
        let (op, value) = match state.voice {
            Voice::Idle => (IDLE, dim),
            Voice::Ready => (READY, dim),
            Voice::Waiting => (WAITING, dim),
            Voice::Speaking => (SPEAKING, dim),
            Voice::Error => (ERROR, dim),
            Voice::Countdown(left) => (COUNTDOWN, left.into()),
            Voice::Ringing(step) => (RINGING, step.into()),
        };
        Self(op, state.volume.map_or(255, Volume::percent), value)
    }

    fn apply(self, ring: &mut Ring, profile: Profile) -> io::Result<Reply> {
        let Self(op, index, value) = self;
        let module = || format!("{}:ledmod_{index}", profile.chip.name());
        let done = Ok(Outcome::Released);
        let result = match (op, index, value) {
            (RELEASE, 0, 0) => ring.release().map(|()| Outcome::Released),
            (REFRESH, 0, 0) => ring.refresh().map(|()| Outcome::Shown),
            (PROBE, 0, 0) => ring.probe().map(|()| Outcome::Released),
            (IDLE | READY | WAITING | SPEAKING | ERROR, 0..=100 | 255, 0..=1) => {
                ring.show(&State {
                    mute: Mute::Off,
                    voice: match op {
                        READY => Voice::Ready,
                        IDLE => Voice::Idle,
                        SPEAKING => Voice::Speaking,
                        ERROR => Voice::Error,
                        _ => Voice::Waiting,
                    },
                    volume: Volume::new(index),
                    dim: value == 1,
                })
            }
            (COUNTDOWN | RINGING, 0..=100 | 255, 0..=255) => ring.show(&State {
                mute: Mute::Off,
                voice: if op == COUNTDOWN {
                    Voice::Countdown(value as u8)
                } else {
                    Voice::Ringing(value as u8)
                },
                volume: Volume::new(index),
                dim: false,
            }),
            (FAIL, _, _) if usize::from(index) < MODULES => {
                ring.leds_mut().leds.fail_writes(&module(), value);
                done
            }
            (TAKE | GIVE, _, 0) if usize::from(index) < MODULES => {
                ring.leds_mut().leds.set(
                    &module(),
                    ModuleState {
                        brightness: 255,
                        intensity: [if op == TAKE { 7 } else { 0 }; 3],
                    },
                );
                done
            }
            (SLOW, 0, _) if u64::from(value) <= MAX_SLOW_MS => {
                ring.leds_mut().delay = Duration::from_millis(value.into());
                done
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let writes = ring.leds_mut().leds.take_writes().len();
        let peak = ring.leds().leds.peak();
        let (code, text) = match result {
            Ok(outcome) => (
                u8::from(outcome == Outcome::Shown),
                if writes == 0 && op != RELEASE {
                    String::new()
                } else {
                    modules(ring, profile).0
                },
            ),
            Err(error) => (2, error.to_string()),
        };
        Ok(Reply {
            code,
            writes,
            peak,
            text,
        })
    }
}

struct Reply {
    code: u8,
    writes: usize,
    peak: u32,
    text: String,
}

impl Reply {
    fn send(self, socket: &mut UnixStream) -> io::Result<()> {
        let [a, b] = u16::try_from(self.text.len())
            .map_err(io::Error::other)?
            .to_be_bytes();
        let writes = u8::try_from(self.writes).map_err(io::Error::other)?;
        let peak = u8::try_from(self.peak).map_err(io::Error::other)?;
        socket.write_all(&[self.code, writes, peak, a, b])?;
        socket.write_all(self.text.as_bytes())
    }

    fn exchange(socket: &mut UnixStream, request: Request) -> io::Result<Self> {
        let [a, b, c, d] = request.2.to_be_bytes();
        socket.write_all(&[request.0, request.1, a, b, c, d])?;
        let mut header = [0; 5];
        socket.read_exact(&mut header)?;
        let [code, writes, peak, high, low] = header;
        let shown = matches!(
            request.0,
            READY | WAITING | SPEAKING | ERROR | COUNTDOWN | RINGING | REFRESH
        ) || (request.0 == IDLE && request.1 != 255);
        if code != 2 && code != u8::from(shown) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut text = vec![0; usize::from(u16::from_be_bytes([high, low]))];
        socket.read_exact(&mut text)?;
        Ok(Self {
            code,
            writes: writes.into(),
            peak: peak.into(),
            text: String::from_utf8(text).map_err(|_| io::ErrorKind::InvalidData)?,
        })
    }
}

enum Backend {
    Local(Box<Ring>),
    Remote(UnixStream),
}

pub(super) struct Owner {
    backend: Backend,
    profile: Profile,
    pub(super) peak: u32,
    pub(super) modules: String,
    writes: usize,
}

impl Owner {
    pub(super) fn new(profile: Profile) -> Self {
        Self {
            backend: Backend::Local(Box::new(ring(profile))),
            profile,
            peak: 0,
            modules: String::new(),
            writes: 0,
        }
    }

    pub(super) fn start(&mut self, lock: File, events: Sender<Message>) -> io::Result<()> {
        let (socket, worker) = UnixStream::pair()?;
        let timeout = Some(Duration::from_secs(3));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let executable = env::current_exe()?;
        let mut command = match env::var_os("OPENDOT_SIMULATED_RING_RUNNER") {
            Some(runner) => {
                let mut command = Process::new(runner);
                command.arg(executable);
                command
            }
            None => Process::new(executable),
        };
        let mut child = command
            .env_clear()
            .arg("simulated-ring-owner")
            .arg(format!(
                "simulated-{}:{}",
                self.profile.chip.name(),
                self.profile.ceiling
            ))
            .stdin(Stdio::from(OwnedFd::from(worker)))
            .stdout(lock)
            .process_group(0)
            .spawn()?;
        thread::Builder::new()
            .name("ring-watch".into())
            .spawn(move || {
                let _ = child.wait();
                let _ = events.send(Message::RingLost);
            })?;
        self.backend = Backend::Remote(socket);
        Ok(())
    }

    fn call(&mut self, request: Request) -> Result<Outcome, String> {
        let reply = match &mut self.backend {
            Backend::Local(ring) => request.apply(ring, self.profile),
            Backend::Remote(socket) => Reply::exchange(socket, request).inspect_err(|_| {
                let _ = socket.shutdown(Shutdown::Both);
            }),
        }
        .map_err(|e| format!("ring owner: {e}"))?;
        self.peak = reply.peak;
        self.writes += reply.writes;
        if reply.code == 2 {
            return Err(reply.text);
        }
        if !reply.text.is_empty() {
            self.modules = reply.text;
        }
        match reply.code {
            0 => Ok(Outcome::Released),
            1 => Ok(Outcome::Shown),
            _ => Err("invalid ring owner reply".into()),
        }
    }

    pub(super) fn show(&mut self, state: &State) -> Result<Outcome, String> {
        self.call(Request::show(state))
    }

    pub(super) fn probe(&mut self) -> Result<(), String> {
        self.call(Request(PROBE, 0, 0)).map(drop)
    }

    pub(super) fn refresh(&mut self) -> Result<(), String> {
        self.call(Request(REFRESH, 0, 0)).map(drop)
    }

    pub(super) fn release(&mut self) -> Result<(), String> {
        self.call(Request(RELEASE, 0, 0)).map(drop)
    }

    pub(super) fn control(&mut self, command: Command) -> Result<(), String> {
        let request = match command {
            Command::Fail(i, n) => Request(FAIL, i as u8, n),
            Command::Take(i) => Request(TAKE, i as u8, 0),
            Command::Give(i) => Request(GIVE, i as u8, 0),
            Command::Slow(delay) => Request(SLOW, 0, delay.as_millis() as u32),
            _ => unreachable!(),
        };
        self.call(request).map(drop)
    }

    pub(super) fn take_writes(&mut self) -> usize {
        std::mem::take(&mut self.writes)
    }

    #[cfg(test)]
    pub(super) fn leds(&self) -> &SimulatedLeds {
        let Backend::Local(ring) = &self.backend else {
            unreachable!()
        };
        &ring.leds().leds
    }

    #[cfg(test)]
    pub(super) fn leds_mut(&mut self) -> &mut SimulatedLeds {
        let Backend::Local(ring) = &mut self.backend else {
            unreachable!()
        };
        &mut ring.leds_mut().leds
    }
}

fn modules(ring: &Ring, profile: Profile) -> (String, usize) {
    let mut groups: Vec<(String, usize)> = Vec::new();
    let mut dark = 0;
    for i in 0..MODULES {
        let name = format!("{}:ledmod_{i}", profile.chip.name());
        let state = ring.leds().state(&name).map_or_else(
            |e| e.to_string(),
            |s| {
                dark += usize::from(s.dark());
                s.to_string()
            },
        );
        match groups.last_mut() {
            Some((last, count)) if *last == state => *count += 1,
            _ => groups.push((state, 1)),
        }
    }
    let text = groups
        .iter()
        .map(|(s, n)| format!("{n} modules {s}"))
        .collect::<Vec<_>>()
        .join(", ");
    (text, dark)
}

fn serve(socket: &mut UnixStream, ring: &mut Ring, profile: Profile) -> io::Result<()> {
    loop {
        let mut request = [0; 6];
        socket.read_exact(&mut request)?;
        let [op, index, a, b, c, d] = request;
        Request(op, index, u32::from_be_bytes([a, b, c, d]))
            .apply(ring, profile)?
            .send(socket)?;
    }
}

pub(crate) fn worker(profile: Profile) -> ExitCode {
    let Ok(input) = io::stdin().as_fd().try_clone_to_owned() else {
        return ExitCode::FAILURE;
    };
    session(UnixStream::from(input), profile, &mut ring(profile))
}

fn session(mut socket: UnixStream, profile: Profile, ring: &mut Ring) -> ExitCode {
    if socket.peer_addr().is_err() {
        return ExitCode::FAILURE;
    }
    let Ok(peer) = socket.try_clone() else {
        return ExitCode::FAILURE;
    };
    ring.leds_mut().peer = Some(peer);
    let _ = serve(&mut socket, ring, profile);
    ring.leds_mut().peer = None;
    ring.leds_mut().delay = Duration::ZERO;
    let mut attempts = 0;
    let mut writes = 0;
    loop {
        attempts += 1;
        let restored = ring.release();
        writes += ring.leds_mut().leds.take_writes().len();
        if restored.is_ok() {
            let dark = modules(ring, profile).1;
            eprintln!(
                "ring owner: disconnected, attempts={attempts}, dark={dark}/12, writes={writes}"
            );
            return ExitCode::SUCCESS;
        }
        if attempts == 10 {
            eprintln!("ring owner: release failed after {attempts} attempts");
            return ExitCode::FAILURE;
        }
        thread::sleep(RETRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::profile;

    fn run(send: impl FnOnce(&mut UnixStream)) -> (ExitCode, Ring) {
        let profile = profile("simulated-lp5036:20").unwrap();
        let (mut client, worker) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let task = thread::spawn(move || {
            let mut ring = ring(profile);
            let result = session(worker, profile, &mut ring);
            (result, ring)
        });
        let lit = Reply::exchange(&mut client, Request(READY, 255, 0)).unwrap();
        assert_eq!((lit.code, lit.writes, lit.peak), (1, 24, 20));
        send(&mut client);
        drop(client);
        task.join().unwrap()
    }

    fn dark(ring: &Ring) -> usize {
        modules(ring, profile("simulated-lp5036:20").unwrap()).1
    }

    #[test]
    fn malformed_or_incomplete_request_releases_the_ring() {
        for input in [
            &[IDLE, 1][..],
            &[IDLE, 101, 0, 0, 0, 0],
            &[FAIL, 12, 0, 0, 0, 1],
        ] {
            let (result, ring) = run(|client| client.write_all(input).unwrap());
            assert_eq!(result, ExitCode::SUCCESS);
            assert_eq!(dark(&ring), MODULES);
        }
    }

    #[test]
    fn disconnect_leaves_a_foreign_module_alone() {
        let (result, ring) = run(|client| {
            assert_eq!(
                Reply::exchange(client, Request(TAKE, 4, 0)).unwrap().code,
                0
            );
        });
        assert_eq!(result, ExitCode::SUCCESS);
        assert_eq!(dark(&ring), MODULES - 1);
        assert_eq!(
            ring.leds().state("lp5036:ledmod_4").unwrap().intensity,
            [7; 3]
        );
    }

    #[test]
    fn lost_client_prevents_another_write_even_in_a_started_frame() {
        let profile = profile("simulated-lp5036:20").unwrap();
        let (client, worker) = UnixStream::pair().unwrap();
        let mut ring = ring(profile);
        ring.leds_mut().peer = Some(worker);
        drop(client);
        let reply = Request(READY, 255, 0).apply(&mut ring, profile).unwrap();
        assert_eq!((reply.code, reply.writes, reply.peak), (2, 0, 0));
        assert_eq!(dark(&ring), MODULES);
    }

    #[test]
    fn a_permanent_fault_fails_cleanup_but_releases_the_other_modules() {
        let (result, ring) = run(|client| {
            assert_eq!(
                Reply::exchange(client, Request(FAIL, 4, u32::MAX))
                    .unwrap()
                    .code,
                0
            );
        });
        assert_eq!(result, ExitCode::FAILURE);
        assert_eq!(dark(&ring), MODULES - 1);
    }
}
