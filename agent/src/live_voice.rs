#[cfg(feature = "ul9-button")]
pub(crate) mod buttons;
#[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
mod demand;
#[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
use demand::Channel;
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
    ffi::{OsStr, OsString},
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
    alsa::live::{RouteProfile, Sku, Ul9},
};
use wake_word::{Detector, MAX_MODEL};

#[cfg(feature = "speaker-output")]
macro_rules! speaker_usage {
    () => {
        "\nAppend --output speaker [--speaker-ceiling-dbfs N] --announce-source URL... [--media-source URL...] [--announce-ca PATH] [--announce-address NAME=ADDRESS...] to play announcements and media on the speaker (ceiling -60..-12 dBFS, default -31). Not in dedicated button-only mode."
    };
}

#[cfg(not(feature = "speaker-output"))]
macro_rules! speaker_usage {
    () => {
        ""
    };
}

macro_rules! usage {
    ($($line:literal)*) => {
        concat!(
            "Usage: opendot-agent serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD
Encrypted Assist with local wake detection. SKU is tlv320adc5140 or ak5704, MIC is 0, 1 or 2.
EVENT is /dev/input/eventN and CPLD is /sys/bus/i2c/devices/N-0008.
Requires verified mute polarity and timing. No stdin controls."
            $(, "\n", $line)*,
            speaker_usage!()
        )
    };
}

#[cfg(feature = "ul9-improv")]
pub const USAGE: &str = usage!(
    "Pass --button-only in place of MODEL to load no wake model. Only the Action button starts Assist."
    "A long Action press opens the Improv window in this build."
);
#[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
pub const USAGE: &str = usage!(
    "Pass --button-only in place of MODEL to load no wake model. Only the Action button starts Assist."
    "A long Action press is cancelled in this build and opens no Improv window."
    "Dedicated button-only capture requires tlv320adc5140. Supervisor suffix --action-once-fd3 --name NAME."
);
#[cfg(not(feature = "ul9-button"))]
pub const USAGE: &str = usage!();

const BUTTON_ONLY: &str = "--button-only";

#[cfg(feature = "ul9-button")]
const WORKERS: std::time::Duration = std::time::Duration::from_millis(3500);

#[cfg(feature = "ul9-button")]
struct Worker {
    name: &'static str,
    done: Receiver<Result<(), String>>,
}

#[cfg(feature = "ul9-button")]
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

#[cfg(feature = "ul9-button")]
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

fn button_only_selected(model: &OsStr) -> Result<bool, String> {
    if model != BUTTON_ONLY {
        Ok(false)
    } else if cfg!(feature = "ul9-button") {
        Ok(true)
    } else {
        Err(USAGE.into())
    }
}

fn route_profile(sku: Sku, button_only: bool) -> RouteProfile {
    if cfg!(all(feature = "ul9-button", not(feature = "ul9-improv")))
        && button_only
        && sku == Sku::Tlv320adc5140
    {
        RouteProfile::TiCaptureOnly
    } else {
        RouteProfile::WithReferences(sku)
    }
}

struct Stopped(Mutex<Receiver<bool>>, std::sync::atomic::AtomicBool);

impl Closing for Stopped {
    fn close(&self) {
        self.1.store(true, std::sync::atomic::Ordering::Release);
    }

    fn wait_closed(&self, deadline: Instant) -> bool {
        self.0.lock().is_ok_and(|done| {
            done.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Ok(true)
        })
    }
}

pub fn serve(args: &[OsString]) -> Result<(), String> {
    let [
        listen,
        mac,
        key,
        model,
        sku,
        microphone,
        input,
        cpld,
        tail @ ..,
    ] = args
    else {
        return Err(USAGE.into());
    };
    let button_only = button_only_selected(model)?;
    let dedicated = cfg!(all(feature = "ul9-button", not(feature = "ul9-improv"))) && button_only;
    let listen: SocketAddr = listen.to_str().ok_or(USAGE)?.parse().map_err(|_| USAGE)?;
    let mac = Mac::parse(mac.to_str().ok_or(USAGE)?).ok_or(USAGE)?;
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
    #[cfg(feature = "speaker-output")]
    let speaker = crate::speaker_cli::parse(tail)?;
    #[cfg(feature = "speaker-output")]
    if speaker.is_some() && dedicated {
        return Err("--output is not available in dedicated button-only mode".into());
    }
    #[cfg(feature = "speaker-output")]
    let tail: &[OsString] = if speaker.is_some() { &[] } else { tail };
    let name = match tail {
        [] => None,
        [flag, option, name]
            if dedicated
                && flag == "--action-once-fd3"
                && option == "--name"
                && sku == Sku::Tlv320adc5140
                && microphone == 0
                && key == "./api.key"
                && input == "/dev/input/event0"
                && cpld == "/sys/bus/i2c/devices/3-0008" =>
        {
            Some(name.to_str().ok_or(USAGE)?.to_owned())
        }
        _ => return Err(USAGE.into()),
    };
    if dedicated && sku != Sku::Tlv320adc5140 {
        return Err("AK5704 is unsupported in dedicated button-only mode".into());
    }
    let supervised = name.is_some();
    let identity = Identity::new(name, mac)?;
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
    let mut channel = supervised.then(Channel::inherited).transpose()?;
    let mut config = Config::new(identity.clone(), Arc::new(read_uptime));
    config.encryption = Some(Arc::new(NoiseKey::load(Path::new(key), &identity.mac)?));
    #[cfg(all(test, feature = "ul9-button", not(feature = "ul9-improv")))]
    if supervised && env!("CARGO_CRATE_NAME") == "assist_e2e" {
        return demand::tests::e2e(config, listen, channel.as_mut().unwrap());
    }
    let detector = if button_only {
        None
    } else {
        Some(Detector::load(&tap_voice::read(
            Path::new(model),
            MAX_MODEL,
        )?)?)
    };
    let signals = Signals::block().map_err(|e| format!("cannot block signals: {e}"))?;
    let open = if dedicated {
        Ul9::on_demand
    } else {
        Ul9::open_with_profile
    };
    let (mut capture, tap) = open(
        Path::new(input),
        Path::new(cpld),
        route_profile(sku, button_only),
        microphone,
    )
    .map_err(|e| format!("UL9 unavailable: {e:?}"))?;
    #[cfg(feature = "ul9-button")]
    let keys = buttons::open(Path::new(input), capture.mute_polarity())?;
    #[cfg(feature = "ul9-ring")]
    let panel = ring::open()?;
    let voice = Arc::new(tap_voice::voice(tap.clone()));
    #[cfg(feature = "ul9-ring")]
    voice.set_ring(false);
    #[cfg(feature = "ul9-button")]
    voice.set_switch(Mute::Unknown);
    if !dedicated && capture.suspended() {
        voice.set_mute(Mute::On);
    }
    let mut listener = detector.map(|detector| Listener::new(Arc::clone(&voice), detector, tap));
    config.enable_voice(Arc::clone(&voice))?;
    #[cfg(feature = "speaker-output")]
    let installed = speaker
        .map(|setup| crate::speaker_cli::install(setup, &voice))
        .transpose()?;
    #[cfg(feature = "speaker-output")]
    if let Some(installed) = &installed {
        config.output = Some(Arc::clone(&installed.output));
        config.player = Some(Arc::clone(&installed.playback));
    }
    let server = Server::bind(listen, config)?;
    let bound = server.local_addr().map_err(|e| e.to_string())?;
    let (done, stopped) = sync_channel(1);
    let stop = Arc::new(Stopped(Mutex::new(stopped), Default::default()));
    #[cfg(feature = "speaker-output")]
    let closing = crate::speaker_cli::closing(stop.clone(), installed.as_ref());
    #[cfg(not(feature = "speaker-output"))]
    let closing = stop.clone();
    signals
        .watch(Some(Arc::clone(&voice)), Some(closing))
        .map_err(|e| format!("cannot watch signals: {e}"))?;
    thread::Builder::new()
        .name("api".into())
        .spawn(move || server.run())
        .map_err(|e| format!("cannot start encrypted API: {e}"))?;
    match &listener {
        Some(listener) => eprintln!(
            "serving encrypted Assist on {bound}, wake word {:?}",
            listener.phrase()
        ),
        None => eprintln!("serving encrypted Assist on {bound}, Action button only"),
    }
    #[cfg(feature = "ul9-button")]
    let (worker, local) = if dedicated {
        (None, Some(keys))
    } else {
        (
            Some(
                buttons::spawn(keys, Arc::clone(&voice))
                    .and_then(|handle| Worker::joined("button reader", handle)),
            ),
            None,
        )
    };
    #[cfg(feature = "ul9-ring")]
    let lights = ring::spawn(panel, Arc::clone(&voice));
    #[cfg(feature = "ul9-ring")]
    if lights.is_err() {
        voice.close();
    }
    #[cfg(feature = "ul9-button")]
    let result = match (&worker, local) {
        #[cfg(not(feature = "ul9-improv"))]
        (None, Some(mut keys)) => demand::run(&voice, &mut capture, &mut keys, channel.as_mut()),
        (Some(Ok(_)), _) => run(&voice, &mut listener, &mut capture),
        _ => Err("cannot start button reader".into()),
    };
    #[cfg(not(feature = "ul9-button"))]
    let result = run(&voice, &mut listener, &mut capture);
    #[cfg(feature = "ul9-button")]
    let deadline = Instant::now() + WORKERS;
    if let Some(listener) = &mut listener {
        listener.clear();
    }
    voice.set_mute(Mute::Unknown);
    #[cfg(feature = "ul9-ring")]
    voice.set_ring(false);
    voice.close();
    let closed = capture
        .close()
        .map_err(|e| format!("UL9 shutdown failed: {e:?}"));
    #[cfg(feature = "ul9-button")]
    let result = {
        let workers = vec![
            worker,
            #[cfg(feature = "ul9-ring")]
            Some(lights),
        ];
        result.and(settle(workers.into_iter().flatten().collect(), deadline))
    };
    let _ = done.send(!supervised && result.is_ok() && closed.is_ok());
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
    if let Some(channel) = channel {
        let shutdown = voice.wait_supervised(|| {
            if stop.1.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Assist interrupted".into());
            }
            channel.check()
        });
        return result.and(closed).and(shutdown);
    }
    if !voice.wait_closed() {
        return Err("Assist did not stop in time".into());
    }
    result.and(closed)
}

fn run(voice: &Voice, listener: &mut Option<Listener>, capture: &mut Ul9) -> Result<(), String> {
    let mut last = State::Closed(Reason::Gate(Closed::NoReading));
    while voice.closing().is_none() {
        let mut bad_clock = false;
        let state = capture
            .period_with(|samples, end_ns| {
                if let Some(listener) = listener.as_mut() {
                    listener.hear(samples, end_ns, || match Kernel.monotonic_ns() {
                        Ok(now) if now >= end_ns => now,
                        _ => {
                            bad_clock = true;
                            u64::MAX
                        }
                    });
                }
            })
            .map_err(|e| format!("UL9 capture failed: {e:?}"))?;
        if bad_clock {
            return Err("invalid wake listener clock".into());
        }
        tap_voice::update(voice, listener.as_mut(), last, state);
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
            let stop = Stopped(Mutex::new(stopped), Default::default());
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
        assert!(!Stopped(Mutex::new(stopped), Default::default()).wait_closed(Instant::now()));
    }

    #[cfg(feature = "ul9-button")]
    fn stuck(name: &'static str) -> (Result<Worker, String>, std::sync::mpsc::SyncSender<()>) {
        let (release, gate) = sync_channel::<()>(1);
        let handle = thread::spawn(move || {
            let _ = gate.recv();
            Ok(())
        });
        (Worker::joined(name, handle), release)
    }

    #[cfg(feature = "ul9-button")]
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

    #[cfg(feature = "ul9-button")]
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

    fn arguments(key: &str, model: &str) -> Vec<OsString> {
        [
            "127.0.0.1:0",
            "02:00:00:00:00:01",
            key,
            model,
            "ak5704",
            "2",
            "/dev/input/event999999",
            "/sys/bus/i2c/devices/999999-0008",
        ]
        .map(OsString::from)
        .to_vec()
    }

    #[test]
    fn capture_only_requires_the_dedicated_ti_action_mode() {
        for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
            assert_eq!(route_profile(sku, false), RouteProfile::WithReferences(sku));
        }
        assert_eq!(
            route_profile(Sku::Ak5704, true),
            RouteProfile::WithReferences(Sku::Ak5704)
        );
        let ti = route_profile(Sku::Tlv320adc5140, true);
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
        assert_eq!(ti, RouteProfile::TiCaptureOnly);
        #[cfg(any(not(feature = "ul9-button"), feature = "ul9-improv"))]
        assert_eq!(ti, RouteProfile::WithReferences(Sku::Tlv320adc5140));
    }

    #[test]
    fn only_the_exact_option_selects_button_only_and_only_in_the_button_build() {
        for model in [
            "",
            "model.tflite",
            "--button-only ",
            "--Button-only",
            "--button-only=1",
            "button-only",
        ] {
            assert_eq!(button_only_selected(OsStr::new(model)), Ok(false));
        }
        let exact = button_only_selected(OsStr::new(BUTTON_ONLY));
        if cfg!(feature = "ul9-button") {
            assert_eq!(exact, Ok(true));
        } else {
            assert_eq!(exact, Err(USAGE.into()));
        }
        assert_eq!(USAGE.contains(BUTTON_ONLY), cfg!(feature = "ul9-button"));
        assert_eq!(
            USAGE.contains("opens the Improv window"),
            cfg!(feature = "ul9-improv")
        );
        assert_eq!(
            USAGE.contains("opens no Improv window"),
            cfg!(all(feature = "ul9-button", not(feature = "ul9-improv")))
        );
        assert!(USAGE.starts_with(
            "Usage: opendot-agent serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD\n"
        ));
    }

    #[cfg(feature = "speaker-output")]
    #[test]
    fn the_speaker_options_are_checked_before_anything_is_opened() {
        let source = "http://127.0.0.1:8000/announce/";
        let with = |model: &str, tail: &[&str]| {
            let mut args = arguments("", model);
            args.extend(tail.iter().map(OsString::from));
            serve(&args).unwrap_err()
        };
        assert!(USAGE.contains("--output speaker"));
        assert_eq!(
            with("", &["--output", "speaker"]),
            "--output speaker needs --announce-source"
        );
        assert_eq!(
            with("", &["--output", "simulated", "--announce-source", source]),
            "unknown output \"simulated\": use speaker"
        );
        for bad in ["-11", "-61", "0", "x"] {
            assert_eq!(
                with(
                    "",
                    &[
                        "--output",
                        "speaker",
                        "--announce-source",
                        source,
                        "--speaker-ceiling-dbfs",
                        bad
                    ]
                ),
                "--speaker-ceiling-dbfs must be an integer from -60 to -12"
            );
        }
        assert_eq!(with("", &["--speaker-ceiling-dbfs", "-30"]), USAGE);
        assert_eq!(
            with(
                "",
                &[
                    "--output",
                    "speaker",
                    "--announce-source",
                    "http://example.com:80/x/"
                ]
            ),
            "the announcement source must be http://LOOPBACK-IP:PORT/PATH/"
        );
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv")))]
        assert_eq!(
            with(
                BUTTON_ONLY,
                &["--output", "speaker", "--announce-source", source]
            ),
            "--output is not available in dedicated button-only mode"
        );
    }

    #[cfg(not(feature = "speaker-output"))]
    #[test]
    fn the_speaker_options_do_not_exist_without_the_feature() {
        assert!(!USAGE.contains("speaker"));
        let mut args = arguments("", "");
        args.extend(["--output", "speaker"].map(OsString::from));
        assert_eq!(serve(&args).unwrap_err(), USAGE);
    }

    #[cfg(not(feature = "ul9-button"))]
    #[test]
    fn without_the_button_worker_the_option_is_a_usage_error_before_the_key_is_read() {
        assert_eq!(serve(&arguments("", BUTTON_ONLY)).unwrap_err(), USAGE);
    }

    #[cfg(feature = "ul9-button")]
    struct KeyFile(std::path::PathBuf);

    #[cfg(feature = "ul9-button")]
    impl KeyFile {
        fn create(name: &str) -> Self {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};

            let path = std::env::temp_dir().join(format!("opendot-{name}-{}", std::process::id()));
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            writeln!(file, "02:00:00:00:00:01 {}", crate::api::tests::KEY).unwrap();
            Self(path)
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    #[cfg(feature = "ul9-button")]
    impl Drop for KeyFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[cfg(feature = "ul9-button")]
    #[test]
    fn button_only_loads_no_model_and_stops_at_the_same_unverified_mute_gate() {
        let key = KeyFile::create("button-only-gate");
        for sku in ["tlv320adc5140", "ak5704"] {
            let mut args = arguments(key.path(), BUTTON_ONLY);
            args[4] = sku.into();
            let refused = serve(&args).unwrap_err();
            if !cfg!(feature = "ul9-improv") && sku == "ak5704" {
                assert!(refused.contains("unsupported"));
                continue;
            }
            assert!(
                refused.contains("unverified microphone mute switch"),
                "{refused}"
            );
        }
        let missing = serve(&arguments(key.path(), "/nonexistent/model.tflite")).unwrap_err();
        assert!(
            missing.starts_with("cannot read /nonexistent/model.tflite"),
            "{missing}"
        );
    }

    #[cfg(feature = "ul9-button")]
    #[test]
    fn button_only_keeps_the_fixed_arguments_and_adds_no_controls() {
        let full = arguments("", BUTTON_ONLY);
        for n in 0..full.len() {
            assert_eq!(serve(&full[..n]).unwrap_err(), USAGE);
        }
        for extra in [
            "--voice",
            "--simulated-speech",
            "mute off",
            "start",
            BUTTON_ONLY,
        ] {
            let mut extended = full.clone();
            extended.push(extra.into());
            assert_eq!(serve(&extended).unwrap_err(), USAGE);
        }
        let mut misplaced = arguments("", "model.tflite");
        misplaced[4] = BUTTON_ONLY.into();
        assert_eq!(serve(&misplaced).unwrap_err(), USAGE);
    }
    #[test]
    fn supervised_arguments_are_exact_and_preserve_name_validation() {
        let args = [
            "127.0.0.1:6053",
            "02:00:00:00:00:01",
            "./api.key",
            BUTTON_ONLY,
            "tlv320adc5140",
            "0",
            "/dev/input/event0",
            "/sys/bus/i2c/devices/3-0008",
            "--action-once-fd3",
            "--name",
            "bad name",
        ]
        .map(OsString::from);
        let error = serve(&args).unwrap_err();
        if cfg!(all(feature = "ul9-button", not(feature = "ul9-improv"))) {
            assert!(error.starts_with("invalid name"));
        } else {
            assert_eq!(error, USAGE);
        }
        for (index, other) in [
            (2, "api.key"),
            (3, "model"),
            (4, "ak5704"),
            (5, "1"),
            (6, "/dev/input/event1"),
            (7, "/sys/bus/i2c/devices/0-0008"),
            (8, "--action-once-fd4"),
            (9, "--Name"),
        ] {
            let mut bad = args.clone();
            bad[index] = other.into();
            assert_eq!(serve(&bad).unwrap_err(), USAGE);
        }
        for n in 9..11 {
            assert_eq!(serve(&args[..n]).unwrap_err(), USAGE);
        }
        let mut extra = args.to_vec();
        extra.push("extra".into());
        assert_eq!(serve(&extra).unwrap_err(), USAGE);
    }
}
