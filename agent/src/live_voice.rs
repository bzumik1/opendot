#[cfg(feature = "ul9-improv")]
mod buttons;
#[cfg(feature = "ul9-ring")]
mod ring;

use crate::{
    api::{Config, Identity, Mac, Server},
    noise::NoiseKey,
    read_uptime,
    stop::{Closing, Signals},
    tap_voice,
    voice::{Mute, Voice},
    wake::Listener,
};
use micprobe::{
    evdev::{Syscalls, linux::Kernel},
    mute::Closed,
};
use std::{
    ffi::OsString,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, sync_channel},
    },
    thread,
    time::Instant,
};
use voice_input::{
    Reason, State,
    alsa::live::{Sku, Ul9},
};
use wake_word::{Detector, MAX_MODEL};

pub const USAGE: &str =
    "Usage: opendot-agent serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD
Encrypted Assist with local wake detection. SKU is tlv320adc5140 or ak5704, MIC is 0, 1 or 2.
EVENT is /dev/input/eventN and CPLD is /sys/bus/i2c/devices/N-0008.
Requires verified mute polarity and timing. No stdin controls.";

#[cfg(feature = "ul9-improv")]
const WORKERS: std::time::Duration = std::time::Duration::from_millis(3500);

#[cfg(feature = "ul9-improv")]
struct Worker {
    name: &'static str,
    done: Receiver<Result<(), String>>,
}

#[cfg(feature = "ul9-improv")]
impl Worker {
    fn new(name: &'static str, done: Receiver<Result<(), String>>) -> Self {
        Self { name, done }
    }

    fn joined(
        name: &'static str,
        handle: thread::JoinHandle<Result<(), String>>,
    ) -> Result<Self, String> {
        let (finished, done) = sync_channel(1);
        thread::Builder::new()
            .name(format!("{name} join"))
            .spawn(move || {
                let _ = finished.send(
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(format!("{name} failed"))),
                );
            })
            .map_err(|e| e.to_string())?;
        Ok(Self::new(name, done))
    }

    fn wait(&self, deadline: Instant) -> Result<(), String> {
        use std::sync::mpsc::RecvTimeoutError;

        match self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(format!("{} did not stop in time", self.name)),
            Err(RecvTimeoutError::Disconnected) => Err(format!("{} failed", self.name)),
        }
    }
}

#[cfg(feature = "ul9-improv")]
fn settle(workers: Vec<Result<Worker, String>>, deadline: Instant) -> Result<(), String> {
    let mut result = Ok(());
    for worker in workers {
        let outcome = worker.and_then(|worker| worker.wait(deadline));
        result = result.and(outcome);
    }
    result
}

fn index(text: &str) -> bool {
    text.parse::<u32>()
        .is_ok_and(|value| value.to_string() == text)
}

struct Stopped(Mutex<Receiver<bool>>);

impl Closing for Stopped {
    fn close(&self) {}

    fn wait_closed(&self, deadline: Instant) -> bool {
        self.0.lock().is_ok_and(|done| {
            done.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Ok(true)
        })
    }
}

pub fn serve(args: &[OsString]) -> Result<(), String> {
    let [listen, mac, key, model, sku, microphone, input, cpld] = args else {
        return Err(USAGE.into());
    };
    let listen: SocketAddr = listen.to_str().ok_or(USAGE)?.parse().map_err(|_| USAGE)?;
    let identity = Identity::new(None, Mac::parse(mac.to_str().ok_or(USAGE)?).ok_or(USAGE)?)?;
    let sku = match sku.to_str() {
        Some("tlv320adc5140") => Sku::Tlv320adc5140,
        Some("ak5704") => Sku::Ak5704,
        _ => return Err(USAGE.into()),
    };
    let microphone = match microphone.to_str() {
        Some("0") => 0,
        Some("1") => 1,
        Some("2") => 2,
        _ => return Err(USAGE.into()),
    };
    if !input
        .to_str()
        .and_then(|s| s.strip_prefix("/dev/input/event"))
        .is_some_and(index)
        || !cpld
            .to_str()
            .and_then(|s| s.strip_prefix("/sys/bus/i2c/devices/"))
            .and_then(|s| s.strip_suffix("-0008"))
            .is_some_and(index)
    {
        return Err(USAGE.into());
    }
    let mut config = Config::new(identity.clone(), Arc::new(read_uptime));
    config.encryption = Some(Arc::new(NoiseKey::load(Path::new(key), &identity.mac)?));
    let detector = Detector::load(&tap_voice::read(Path::new(model), MAX_MODEL)?)?;
    let signals = Signals::block().map_err(|e| format!("cannot block signals: {e}"))?;
    let (mut capture, tap) = Ul9::open(Path::new(input), Path::new(cpld), sku, microphone)
        .map_err(|e| format!("UL9 unavailable: {e:?}"))?;
    #[cfg(feature = "ul9-improv")]
    let keys = buttons::open(Path::new(input))?;
    #[cfg(feature = "ul9-ring")]
    let panel = ring::open()?;
    let voice = Arc::new(tap_voice::voice(tap.clone()));
    #[cfg(feature = "ul9-ring")]
    voice.set_ring(false);
    #[cfg(feature = "ul9-improv")]
    voice.set_switch(Mute::Unknown);
    if capture.suspended() {
        voice.set_mute(Mute::On);
    }
    let mut listener = Listener::new(Arc::clone(&voice), detector, tap);
    config.enable_voice(Arc::clone(&voice))?;
    let server = Server::bind(listen, config)?;
    let bound = server.local_addr().map_err(|e| e.to_string())?;
    let (done, stopped) = sync_channel(1);
    signals
        .watch(
            Some(Arc::clone(&voice)),
            Some(Arc::new(Stopped(Mutex::new(stopped)))),
        )
        .map_err(|e| format!("cannot watch signals: {e}"))?;
    thread::Builder::new()
        .name("api".into())
        .spawn(move || server.run())
        .map_err(|e| format!("cannot start encrypted API: {e}"))?;
    eprintln!(
        "serving encrypted Assist on {bound}, wake word {:?}",
        listener.phrase()
    );
    #[cfg(feature = "ul9-improv")]
    let worker = buttons::spawn(keys, Arc::clone(&voice))
        .and_then(|handle| Worker::joined("button reader", handle));
    #[cfg(feature = "ul9-ring")]
    let lights = ring::spawn(panel, Arc::clone(&voice));
    #[cfg(feature = "ul9-ring")]
    if lights.is_err() {
        voice.close();
    }
    #[cfg(feature = "ul9-improv")]
    let result = match &worker {
        Ok(_) => run(&voice, &mut listener, &mut capture),
        Err(_) => Err("cannot start button reader".into()),
    };
    #[cfg(not(feature = "ul9-improv"))]
    let result = run(&voice, &mut listener, &mut capture);
    #[cfg(feature = "ul9-improv")]
    let deadline = Instant::now() + WORKERS;
    listener.clear();
    voice.set_mute(Mute::Unknown);
    #[cfg(feature = "ul9-ring")]
    voice.set_ring(false);
    voice.close();
    let closed = capture
        .close()
        .map_err(|e| format!("UL9 shutdown failed: {e:?}"));
    #[cfg(feature = "ul9-improv")]
    let result = {
        let workers = vec![
            worker,
            #[cfg(feature = "ul9-ring")]
            lights,
        ];
        result.and(settle(workers, deadline))
    };
    let _ = done.send(result.is_ok() && closed.is_ok());
    if !voice.wait_closed() {
        return Err("Assist did not stop in time".into());
    }
    result.and(closed)
}

fn run(voice: &Voice, listener: &mut Listener, capture: &mut Ul9) -> Result<(), String> {
    let mut last = State::Closed(Reason::Gate(Closed::NoReading));
    while voice.closing().is_none() {
        let mut bad_clock = false;
        let state = capture
            .period_with(|samples, end_ns| {
                listener.hear(samples, end_ns, || match Kernel.monotonic_ns() {
                    Ok(now) if now >= end_ns => now,
                    _ => {
                        bad_clock = true;
                        u64::MAX
                    }
                });
            })
            .map_err(|e| format!("UL9 capture failed: {e:?}"))?;
        if bad_clock {
            return Err("invalid wake listener clock".into());
        }
        tap_voice::update(voice, Some(listener), last, state);
        last = state;
        if capture.suspended() {
            continue;
        }
        match state {
            State::Open
            | State::Rearming
            | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified)) => {}
            State::Closed(reason) => return Err(format!("UL9 input closed: {reason}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_a_successful_shutdown_is_clean() {
        for result in [Some(true), Some(false), None] {
            let (done, stopped) = sync_channel(1);
            let stop = Stopped(Mutex::new(stopped));
            if let Some(value) = result {
                done.send(value).unwrap();
            }
            drop(done);
            assert_eq!(
                stop.wait_closed(Instant::now() + Duration::from_secs(1)),
                result == Some(true)
            );
        }
        let (_pending, stopped) = sync_channel(1);
        assert!(!Stopped(Mutex::new(stopped)).wait_closed(Instant::now()));
    }

    #[cfg(feature = "ul9-improv")]
    fn stuck(name: &'static str) -> (Result<Worker, String>, std::sync::mpsc::SyncSender<()>) {
        let (release, gate) = sync_channel::<()>(1);
        let handle = thread::spawn(move || {
            let _ = gate.recv();
            Ok(())
        });
        (Worker::joined(name, handle), release)
    }

    #[cfg(feature = "ul9-improv")]
    #[test]
    fn blocked_workers_share_one_deadline_and_the_timeout_is_an_error() {
        let (first, _hold_first) = stuck("first worker");
        let (second, _hold_second) = stuck("second worker");
        let start = Instant::now();
        let error = settle(vec![first, second], start + Duration::from_millis(300)).unwrap_err();
        assert_eq!(error, "first worker did not stop in time");
        assert!(start.elapsed() >= Duration::from_millis(300));
        assert!(start.elapsed() < Duration::from_millis(550));
        assert!(WORKERS <= Duration::from_millis(3500));
    }

    #[cfg(feature = "ul9-improv")]
    #[test]
    fn workers_that_stop_report_their_own_result() {
        let finish =
            |result: Result<(), String>| Worker::joined("worker", thread::spawn(move || result));
        let deadline = || Instant::now() + Duration::from_secs(5);
        assert_eq!(
            settle(vec![finish(Ok(())), finish(Ok(()))], deadline()),
            Ok(())
        );
        assert_eq!(
            settle(
                vec![finish(Ok(())), finish(Err("broken".into()))],
                deadline()
            ),
            Err("broken".into())
        );
        let (blocked, _hold) = stuck("blocked worker");
        assert_eq!(
            settle(
                vec![blocked, finish(Err("broken".into()))],
                Instant::now() + Duration::from_millis(100)
            ),
            Err("blocked worker did not stop in time".into())
        );
        let panicked = Worker::joined(
            "worker",
            thread::spawn(|| -> Result<(), String> { panic!() }),
        );
        assert_eq!(
            settle(vec![panicked], deadline()),
            Err("worker failed".into())
        );
        assert_eq!(
            settle(vec![Err("cannot start".into())], deadline()),
            Err("cannot start".into())
        );
    }

    #[test]
    fn no_extra_arguments_or_simulated_controls() {
        let args = [
            "127.0.0.1:0",
            "02:00:00:00:00:01",
            "",
            "",
            "ak5704",
            "2",
            "/dev/input/event0",
            "/sys/bus/i2c/devices/0-0008",
        ]
        .map(OsString::from);
        for n in 0..args.len() {
            assert_eq!(serve(&args[..n]).unwrap_err(), USAGE);
        }
        for extra in ["--voice", "--simulated-speech", "mute off", "start"] {
            let mut extended = args.to_vec();
            extended.push(extra.into());
            assert_eq!(serve(&extended).unwrap_err(), USAGE);
        }
    }
}
