use crate::{
    api::{ENTITY_CATEGORY_DIAGNOSTIC, STATE_CLASS_MEASUREMENT},
    proto::Message,
    sensors::Log,
    telemetry::Telemetry,
    uptime_secs,
};
use opendot_peripherals::{
    Result as Reading,
    accel::Sensor,
    files::{Files, Tree},
    load,
    room::{Calibration, Estimator, Input, Snapshot, State},
    tap::{Detector, Tap},
};
use std::{
    collections::VecDeque,
    io::{self, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const LIST_BINARY_SENSOR: u32 = 12;
const LIST_SENSOR: u32 = 16;
const BINARY_SENSOR_STATE: u32 = 21;
const SENSOR_STATE: u32 = 25;
const LIST_EVENT: u32 = 107;
const EVENT: u32 = 108;

const ROOM: &str = "room_temperature";
const TRUSTWORTHY: &str = "room_temperature_trustworthy";
const AVAILABLE: &str = "accelerometer_available";
const MOVEMENT: &str = "movement";
const TAP: &str = "tap";
const STATES: usize = 4;
const BACKLOG: usize = 8;
const MEASURED: u32 = 100;

#[derive(Clone, Copy)]
pub struct Timing {
    pub look: Duration,
    pub estimate: Duration,
    pub room_age: Duration,
    pub sample: Duration,
    pub check: Duration,
    pub retry: Duration,
    pub motion_age: Duration,
    pub tap_age: Duration,
    pub report: Duration,
}

pub const TIMING: Timing = Timing {
    look: Duration::from_secs(10),
    estimate: Duration::from_secs(60),
    room_age: Duration::from_secs(150),
    sample: Duration::from_millis(20),
    check: Duration::from_secs(10),
    retry: Duration::from_secs(10),
    motion_age: Duration::from_secs(5),
    tap_age: Duration::from_secs(2),
    report: Duration::from_secs(1),
};

pub struct Sources {
    pub sys: PathBuf,
    pub proc: PathBuf,
    pub calibration: Option<Calibration>,
    pub telemetry: Option<Arc<Telemetry>>,
}

pub fn calibration(path: &std::path::Path) -> Option<Calibration> {
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| Calibration::parse(&text).map_err(|e| e.to_string()));
    match parsed {
        Ok(calibration) if calibration.calibrated => return Some(calibration),
        Ok(_) => eprintln!("room temperature: uncalibrated, the file sets no offset"),
        Err(e) => eprintln!("room temperature: uncalibrated: {}: {e}", path.display()),
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Number(Option<f32>),
    Binary(Option<bool>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Motion {
    moving: bool,
}

#[derive(Default)]
struct Inner {
    room: Option<(Instant, f32)>,
    motion: Option<(Instant, Option<Motion>)>,
    taps: VecDeque<(u64, Instant, Tap)>,
    next_tap: u64,
    next_id: u64,
    listeners: Vec<(u64, UnixStream)>,
}

impl Inner {
    fn wake(&self) {
        for (_, waker) in &self.listeners {
            let _ = (&*waker).write(&[0]);
        }
    }
}

pub struct Ambient {
    timing: Timing,
    inner: Mutex<Inner>,
}

impl Ambient {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            inner: Mutex::default(),
        }
    }

    pub fn start(sources: Sources, timing: Timing) -> Result<Arc<Self>, String> {
        let ambient = Arc::new(Self::new(timing));
        let Sources {
            sys,
            proc,
            calibration,
            telemetry,
        } = sources;
        if let Some(calibration) = calibration {
            let sys = sys.clone();
            ambient.spawn("room temperature", move |ambient| {
                ambient.follow_room(&Tree::new(sys), &Tree::new(proc), calibration, telemetry)
            })?;
        }
        ambient.spawn("accelerometer", move |ambient| {
            ambient.follow_motion(&Tree::new(sys))
        })?;
        Ok(ambient)
    }

    fn spawn(
        self: &Arc<Self>,
        what: &str,
        run: impl FnOnce(&Self) + Send + 'static,
    ) -> Result<(), String> {
        let ambient = Arc::clone(self);
        thread::Builder::new()
            .name(what.into())
            .spawn(move || run(&ambient))
            .map(|_| ())
            .map_err(|e| format!("cannot start reading the {what}: {e}"))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn follow_room(
        &self,
        sys: &Tree,
        proc: &Tree,
        calibration: Calibration,
        telemetry: Option<Arc<Telemetry>>,
    ) {
        let sensors: Vec<_> = calibration.terms.iter().map(|t| t.sensor).collect();
        let mut estimator = Estimator::new(calibration);
        let mut history = load::History::default();
        let mut previous: Option<Instant> = None;
        let mut log = Log::default();
        let mut logged: Option<State> = None;
        loop {
            let now = Instant::now();
            let playing = load::playback(proc);
            let loaded = match &telemetry {
                Some(telemetry) => load::worse(playing, telemetry.heat(now)),
                None => playing,
            };
            history.look(now, loaded, load::ring_output(sys));
            if previous.is_none_or(|at| now.saturating_duration_since(at) >= self.timing.estimate) {
                let uptime = proc.read("uptime").ok().and_then(|t| uptime_secs(&t));
                let estimate = estimator.update(&Input {
                    snapshot: &Snapshot::take(sys, sensors.iter().copied()),
                    elapsed: previous.map_or(Duration::ZERO, |at| now - at),
                    uptime: Duration::from_secs(uptime.unwrap_or_default()),
                    loaded: history.take(),
                });
                previous = Some(now);
                if let Some(line) = log.line(&estimate) {
                    eprintln!("room temperature: {line}");
                }
                let state = estimate.as_ref().ok().map(|e| e.state);
                if let Some(state) = state.filter(|_| logged != state) {
                    eprintln!("room temperature: {}", state.name());
                }
                logged = state;
                let room = estimate.ok().filter(|e| e.trustworthy());
                self.store_room(now, room.map(|e| e.room as f32));
            }
            thread::sleep(self.timing.look.saturating_sub(now.elapsed()));
        }
    }

    fn follow_motion(&self, sys: &Tree) {
        let mut log = Log::default();
        loop {
            let ended: Reading<()> = match Sensor::open(sys) {
                Ok(sensor) => self.sample(sys, &sensor, &mut log),
                Err(e) => Err(e),
            };
            if let Some(line) = log.line(&ended) {
                eprintln!("accelerometer: {line}");
            }
            self.store_motion(Instant::now(), None, None);
            thread::sleep(self.timing.retry);
        }
    }

    fn sample(&self, sys: &Tree, sensor: &Sensor, log: &mut Log) -> Reading<()> {
        let mut detector = Detector::default();
        let started = Instant::now();
        let mut checked = started;
        let mut samples = 0;
        let mut moving = false;
        loop {
            let taken = Instant::now();
            let acceleration = sensor.read(sys)?;
            if checked.elapsed() >= self.timing.check {
                sensor.check(sys)?;
                checked = Instant::now();
            }
            let tap = detector.update(taken - started, acceleration);
            if detector.ready() || detector.moving() {
                moving = detector.moving();
            }
            self.store_motion(taken, Some(Motion { moving }), tap);
            if samples < MEASURED {
                samples += 1;
                if samples == MEASURED
                    && let Some(line) = log.line(&Ok(()))
                {
                    eprintln!(
                        "accelerometer: {}: {line}, one sample every {} ms",
                        sensor.found.name,
                        (started.elapsed() / MEASURED).as_millis()
                    );
                }
            }
            thread::sleep(self.timing.sample.saturating_sub(taken.elapsed()));
        }
    }

    fn store_room(&self, taken: Instant, room: Option<f32>) {
        let mut inner = self.lock();
        inner.room = room.map(|room| (taken, room));
        inner.wake();
    }

    fn store_motion(&self, taken: Instant, motion: Option<Motion>, tap: Option<Tap>) {
        let mut inner = self.lock();
        let before = inner.motion.replace((taken, motion));
        if let Some(tap) = tap {
            let sequence = inner.next_tap;
            inner.next_tap += 1;
            inner.taps.push_back((sequence, taken, tap));
            while inner.taps.len() > BACKLOG {
                inner.taps.pop_front();
            }
        }
        if tap.is_some() || before.map(|(_, motion)| motion) != Some(motion) {
            inner.wake();
        }
    }

    fn values(&self, now: Instant) -> [(&'static str, Value); STATES] {
        let inner = self.lock();
        let fresh = |taken, age| now.saturating_duration_since(taken) <= age;
        let room = inner
            .room
            .filter(|(taken, _)| fresh(*taken, self.timing.room_age))
            .map(|(_, room)| room);
        let motion = inner
            .motion
            .map(|(taken, motion)| motion.filter(|_| fresh(taken, self.timing.motion_age)));
        [
            (ROOM, Value::Number(room)),
            (TRUSTWORTHY, Value::Binary(room.map(|_| true))),
            (AVAILABLE, Value::Binary(motion.map(|m| m.is_some()))),
            (MOVEMENT, Value::Binary(motion.flatten().map(|m| m.moving))),
        ]
    }

    pub fn attach(&self) -> io::Result<Link<'_>> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let mut inner = self.lock();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.listeners.push((id, waker));
        Ok(Link {
            ambient: self,
            id,
            wake,
            subscribed: false,
            sent: [None; STATES],
            next_tap: 0,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    State(usize, Value),
    Tap(u64),
}

pub struct Pending {
    change: Change,
    pub kind: u32,
    pub payload: Vec<u8>,
}

pub struct Link<'a> {
    ambient: &'a Ambient,
    id: u64,
    pub wake: UnixStream,
    subscribed: bool,
    sent: [Option<Value>; STATES],
    next_tap: u64,
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.sent = [None; STATES];
        self.next_tap = self.ambient.lock().next_tap;
    }

    fn tap(&self, now: Instant) -> Option<(u64, Tap)> {
        let inner = self.ambient.lock();
        let age = self.ambient.timing.tap_age;
        inner
            .taps
            .iter()
            .find(|(sequence, taken, _)| {
                *sequence >= self.next_tap && now.saturating_duration_since(*taken) <= age
            })
            .map(|(sequence, _, tap)| (*sequence, *tap))
    }

    pub fn pending(&self, now: Instant, key: fn(&str) -> u32) -> Option<Pending> {
        if !self.subscribed {
            return None;
        }
        if let Some((sequence, tap)) = self.tap(now) {
            let message = Message::default().fixed32(1, key(TAP));
            return Some(Pending {
                change: Change::Tap(sequence),
                kind: EVENT,
                payload: message.string(2, tap.name()).into_bytes(),
            });
        }
        let values = self.ambient.values(now);
        let (index, (id, value)) = values
            .into_iter()
            .enumerate()
            .zip(self.sent)
            .find(|((_, (_, value)), sent)| *sent != Some(*value))
            .map(|(found, _)| found)?;
        let message = Message::default().fixed32(1, key(id));
        let (kind, message) = match value {
            Value::Number(Some(number)) => (SENSOR_STATE, message.float(2, number)),
            Value::Number(None) => (SENSOR_STATE, message.bool(3, true)),
            Value::Binary(Some(state)) => (BINARY_SENSOR_STATE, message.bool(2, state)),
            Value::Binary(None) => (BINARY_SENSOR_STATE, message.bool(3, true)),
        };
        Some(Pending {
            change: Change::State(index, value),
            kind,
            payload: message.into_bytes(),
        })
    }

    pub fn reported(&mut self, pending: &Pending) {
        match pending.change {
            Change::Tap(sequence) => self.next_tap = sequence + 1,
            Change::State(index, value) => {
                if let Some(sent) = self.sent.get_mut(index) {
                    *sent = Some(value);
                }
            }
        }
    }

    pub fn next_look(&self, now: Instant) -> Option<Instant> {
        self.subscribed.then(|| now + self.ambient.timing.report)
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.ambient
            .lock()
            .listeners
            .retain(|(id, _)| *id != self.id);
    }
}

pub fn entities(key: fn(&str) -> u32) -> Vec<(u32, Vec<u8>)> {
    let named = |id, name| {
        Message::default()
            .string(1, id)
            .fixed32(2, key(id))
            .string(3, name)
    };
    let events = Tap::ALL
        .iter()
        .fold(named(TAP, "Tap").string(5, "mdi:gesture-tap"), |m, tap| {
            m.string(9, tap.name())
        });
    vec![
        (
            LIST_SENSOR,
            named(ROOM, "Room temperature")
                .string(6, "°C")
                .uint(7, 1)
                .string(9, "temperature")
                .uint(10, STATE_CLASS_MEASUREMENT)
                .into_bytes(),
        ),
        (
            LIST_BINARY_SENSOR,
            named(TRUSTWORTHY, "Room temperature trustworthy")
                .string(8, "mdi:thermometer-check")
                .uint(9, ENTITY_CATEGORY_DIAGNOSTIC)
                .into_bytes(),
        ),
        (
            LIST_BINARY_SENSOR,
            named(AVAILABLE, "Accelerometer available")
                .string(8, "mdi:axis-arrow")
                .uint(9, ENTITY_CATEGORY_DIAGNOSTIC)
                .into_bytes(),
        ),
        (
            LIST_BINARY_SENSOR,
            named(MOVEMENT, "Movement").string(5, "moving").into_bytes(),
        ),
        (LIST_EVENT, events.into_bytes()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        self,
        tests::{KEY, NoiseClient, noise_config, start},
    };
    use std::{
        fs,
        path::Path,
        sync::atomic::{AtomicU32, Ordering},
    };

    const HELLO: u16 = 1;
    const LIST_ENTITIES: u16 = 11;
    const DONE: u32 = 19;
    const SUBSCRIBE_STATES: u16 = 20;

    const NTC: &str = "sys/class/thermal/thermal_zone5";
    const IIO: &str = "sys/bus/iio/devices/iio:device2";
    const PLAYBACK: &str = "proc/asound/card0/pcm0p/sub0/status";
    const CALIBRATION: &str = "offset = 5.5\nwarm_up = 0\nload_settle = 0\n";
    const FAST: Timing = Timing {
        look: Duration::from_millis(5),
        estimate: Duration::from_millis(10),
        room_age: Duration::from_millis(500),
        sample: Duration::from_millis(2),
        check: Duration::from_millis(10),
        retry: Duration::from_millis(10),
        motion_age: Duration::from_millis(500),
        tap_age: Duration::from_millis(500),
        report: Duration::from_millis(10),
    };
    const NOTHING: [(&str, Value); STATES] = states(None, Some(false), None);

    static NEXT: AtomicU32 = AtomicU32::new(0);

    const fn states(
        room: Option<f32>,
        available: Option<bool>,
        moving: Option<bool>,
    ) -> [(&'static str, Value); STATES] {
        let trustworthy = if room.is_some() { Some(true) } else { None };
        [
            (ROOM, Value::Number(room)),
            (TRUSTWORTHY, Value::Binary(trustworthy)),
            (AVAILABLE, Value::Binary(available)),
            (MOVEMENT, Value::Binary(moving)),
        ]
    }

    struct Bench(PathBuf);

    impl Bench {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("opendot-ambient-{}-{id}", std::process::id());
            let bench = Self(std::env::temp_dir().join(name));
            for directory in ["sys", "proc"] {
                fs::create_dir_all(bench.0.join(directory)).unwrap();
            }
            bench
        }

        fn quiet() -> Self {
            let bench = Self::new();
            bench.put("proc/uptime", "90000.12 340000.50");
            bench.put(PLAYBACK, "closed");
            bench.put(&format!("{NTC}/type"), "ap-ntc0-thermal");
            bench.put(&format!("{NTC}/temp"), "27000");
            bench.link(
                "sys/devices/i2c/0-0031/driver",
                "sys/bus/i2c/drivers/lp50xx",
            );
            for number in 0..12 {
                let led = format!("sys/class/leds/lp5036:ledmod_{number}");
                bench.put(&format!("{led}/multi_index"), "green red blue");
                bench.put(&format!("{led}/multi_intensity"), "0 0 0");
                bench.put(&format!("{led}/max_brightness"), "255");
                bench.put(&format!("{led}/brightness"), "0");
                bench.link(&format!("{led}/device"), "sys/devices/i2c/0-0031");
            }
            bench
        }

        fn accelerometer(&self) {
            for (attribute, value) in [
                ("name", "lis2dh12_accel"),
                ("in_accel_x_raw", "0"),
                ("in_accel_y_raw", "0"),
                ("in_accel_z_raw", "1000"),
                ("in_accel_x_scale", "0.009806"),
                ("in_accel_y_scale", "0.009806"),
                ("in_accel_z_scale", "0.009806"),
                (
                    "in_accel_scale_available",
                    "0.009806 0.019613 0.039226 0.117679",
                ),
                ("sampling_frequency", "1"),
                ("sampling_frequency_available", "1 10 25 50 100 200 400"),
                ("mount_matrix", "1, 0, 0; 0, 1, 0; 0, 0, 1"),
            ] {
                self.put(&format!("{IIO}/{attribute}"), value);
            }
        }

        fn put(&self, path: &str, value: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let staged = path.with_extension("staged");
            fs::write(&staged, format!("{value}\n")).unwrap();
            fs::rename(staged, path).unwrap();
        }

        fn link(&self, path: &str, target: &str) {
            let (path, target) = (self.0.join(path), self.0.join(target));
            fs::create_dir_all(&target).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target, path).unwrap();
        }

        fn rename(&self, from: &str, to: &str) {
            fs::rename(self.0.join(from), self.0.join(to)).unwrap();
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            self.put(name, text);
            self.0.join(name)
        }

        fn start(&self, calibration: Option<&str>) -> Arc<Ambient> {
            self.start_with(calibration, None)
        }

        fn start_with(
            &self,
            calibration: Option<&str>,
            telemetry: Option<Arc<Telemetry>>,
        ) -> Arc<Ambient> {
            let calibration =
                calibration.and_then(|text| super::calibration(&self.file("room.conf", text)));
            let sources = Sources {
                sys: self.0.join("sys"),
                proc: self.0.join("proc"),
                calibration,
                telemetry,
            };
            Ambient::start(sources, FAST).unwrap()
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn until(ambient: &Ambient, wanted: [(&str, Value); STATES]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let values = ambient.values(Instant::now());
            if values == wanted {
                return;
            }
            assert!(Instant::now() < deadline, "{values:?}, not {wanted:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn holds(ambient: &Ambient, wanted: [(&str, Value); STATES]) {
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {
            assert_eq!(ambient.values(Instant::now()), wanted);
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn drain(link: &mut Link, now: Instant) -> Vec<(u32, Vec<u8>)> {
        let mut sent = Vec::new();
        while let Some(pending) = link.pending(now, api::fnv1_hash) {
            link.reported(&pending);
            sent.push((pending.kind, pending.payload));
        }
        sent
    }

    fn event(kind: &str) -> (u32, Vec<u8>) {
        let message = Message::default().fixed32(1, api::fnv1_hash(TAP));
        (EVENT, message.string(2, kind).into_bytes())
    }

    fn missing(kind: u32, id: &str) -> (u32, Vec<u8>) {
        let message = Message::default().fixed32(1, api::fnv1_hash(id));
        (kind, message.bool(3, true).into_bytes())
    }

    fn state(id: &str, on: bool) -> (u32, Vec<u8>) {
        let message = Message::default().fixed32(1, api::fnv1_hash(id));
        (BINARY_SENSOR_STATE, message.bool(2, on).into_bytes())
    }

    #[test]
    fn nothing_is_known_before_the_first_look() {
        let ambient = Ambient::new(FAST);
        assert_eq!(ambient.values(Instant::now()), states(None, None, None));
    }

    #[test]
    fn a_calibrated_quiet_dot_has_a_trustworthy_room_temperature() {
        let bench = Bench::quiet();
        let ambient = bench.start(Some(CALIBRATION));
        until(&ambient, states(Some(21.5), Some(false), None));
    }

    #[test]
    fn without_an_offset_the_room_temperature_stays_unknown() {
        let bench = Bench::quiet();
        for text in [None, Some("warm_up = 0\nload_settle = 0\n"), Some("junk")] {
            let ambient = bench.start(text);
            until(&ambient, NOTHING);
            holds(&ambient, NOTHING);
        }
    }

    #[test]
    fn only_a_readable_file_with_an_offset_is_a_calibration() {
        let bench = Bench::new();
        assert!(super::calibration(Path::new("/nonexistent/room.conf")).is_none());
        assert!(super::calibration(&bench.file("a", "")).is_none());
        assert!(super::calibration(&bench.file("b", "warm_up = 0")).is_none());
        assert!(super::calibration(&bench.file("c", "offset = warm")).is_none());
        assert!(super::calibration(&bench.file("d", CALIBRATION)).is_some());
    }

    #[test]
    fn a_missing_thermistor_or_an_unknown_load_takes_the_room_temperature_away() {
        let bench = Bench::quiet();
        let ambient = bench.start(Some(CALIBRATION));
        let good = states(Some(21.5), Some(false), None);
        until(&ambient, good);
        for path in [NTC, "proc/asound", "sys/class/leds"] {
            bench.rename(path, "gone");
            until(&ambient, NOTHING);
            holds(&ambient, NOTHING);
            bench.rename("gone", path);
            until(&ambient, good);
        }
    }

    #[test]
    fn playback_takes_the_room_temperature_away() {
        let bench = Bench::quiet();
        let ambient = bench.start(Some(CALIBRATION));
        until(&ambient, states(Some(21.5), Some(false), None));
        bench.put(PLAYBACK, "state: RUNNING");
        until(&ambient, NOTHING);
        holds(&ambient, NOTHING);
        bench.put(PLAYBACK, "closed");
        until(&ambient, states(Some(21.5), Some(false), None));
    }

    #[test]
    fn heat_takes_the_room_temperature_away_only_with_the_diagnostics() {
        let bench = Bench::quiet();
        let good = states(Some(21.5), Some(false), None);
        let telemetry = Telemetry::simulated();
        let ambient = bench.start_with(Some(CALIBRATION), Some(Arc::clone(&telemetry)));
        let without = bench.start(Some(CALIBRATION));
        until(&without, good);
        until(&ambient, NOTHING);
        holds(&ambient, NOTHING);
        for hot in [
            [Some(true), Some(false)],
            [Some(false), Some(true)],
            [None, Some(false)],
            [Some(false), None],
        ] {
            telemetry.simulate([Some(false), Some(false)]);
            until(&ambient, good);
            telemetry.simulate(hot);
            until(&ambient, NOTHING);
            holds(&ambient, NOTHING);
        }
        until(&without, good);
    }

    #[test]
    fn a_long_hold_off_shows_no_room_temperature() {
        let bench = Bench::quiet();
        let ambient = bench.start(Some("offset = 5.5\nwarm_up = 0\nload_settle = 6000\n"));
        until(&ambient, NOTHING);
        holds(&ambient, NOTHING);
    }

    #[test]
    fn an_old_room_temperature_is_unknown() {
        let ambient = Ambient::new(FAST);
        let taken = Instant::now();
        ambient.store_room(taken, Some(21.5));
        let room = |at| ambient.values(at)[..2].to_vec();
        assert_eq!(
            room(taken + FAST.room_age),
            states(Some(21.5), None, None)[..2]
        );
        let late = taken + FAST.room_age + Duration::from_millis(1);
        assert_eq!(room(late), states(None, None, None)[..2]);
    }

    #[test]
    fn a_hung_accelerometer_is_not_available() {
        let ambient = Ambient::new(FAST);
        let taken = Instant::now();
        ambient.store_motion(taken, Some(Motion { moving: true }), None);
        assert_eq!(
            ambient.values(taken + FAST.motion_age),
            states(None, Some(true), Some(true))
        );
        let late = taken + FAST.motion_age + Duration::from_millis(1);
        assert_eq!(ambient.values(late), NOTHING);
    }

    #[test]
    fn the_accelerometer_comes_and_goes() {
        let bench = Bench::new();
        let ambient = bench.start(None);
        until(&ambient, NOTHING);
        let resting = states(None, Some(true), Some(false));
        bench.accelerometer();
        until(&ambient, resting);
        let frequency = bench.0.join(IIO).join("sampling_frequency");
        assert_eq!(fs::read_to_string(frequency).unwrap().trim(), "100");
        bench.rename(IIO, "gone");
        until(&ambient, NOTHING);
        bench.rename("gone", IIO);
        until(&ambient, resting);
        bench.put(&format!("{IIO}/name"), "other");
        until(&ambient, NOTHING);
    }

    #[test]
    fn a_tilt_is_movement_and_no_tap() {
        let bench = Bench::new();
        bench.accelerometer();
        let ambient = bench.start(None);
        until(&ambient, states(None, Some(true), Some(false)));
        thread::sleep(Duration::from_millis(700));
        bench.put(&format!("{IIO}/in_accel_x_raw"), "866");
        until(&ambient, states(None, Some(true), Some(true)));
        assert!(ambient.lock().taps.is_empty());
    }

    #[test]
    fn a_tap_reaches_each_subscriber_once() {
        let ambient = Ambient::new(FAST);
        let now = Instant::now();
        let resting = Some(Motion { moving: false });
        ambient.store_motion(now, resting, Some(Tap::Single));
        let mut first = ambient.attach().unwrap();
        let mut second = ambient.attach().unwrap();
        assert!(first.pending(now, api::fnv1_hash).is_none());
        first.subscribe();
        second.subscribe();
        for link in [&mut first, &mut second] {
            assert_eq!(
                drain(link, now),
                [
                    missing(SENSOR_STATE, ROOM),
                    missing(BINARY_SENSOR_STATE, TRUSTWORTHY),
                    state(AVAILABLE, true),
                    state(MOVEMENT, false),
                ]
            );
        }
        ambient.store_motion(now, resting, Some(Tap::Double));
        ambient.store_motion(now, resting, Some(Tap::Single));
        for link in [&mut first, &mut second] {
            assert_eq!(drain(link, now), [event("double"), event("single")]);
            assert!(drain(link, now).is_empty());
        }
    }

    #[test]
    fn a_tap_that_waited_too_long_is_dropped() {
        let ambient = Ambient::new(FAST);
        let now = Instant::now();
        let resting = Some(Motion { moving: false });
        ambient.store_motion(now, resting, None);
        let mut link = ambient.attach().unwrap();
        link.subscribe();
        drain(&mut link, now);
        ambient.store_motion(now, resting, Some(Tap::Single));
        let late = now + FAST.tap_age + Duration::from_millis(1);
        ambient.store_motion(late, resting, None);
        assert!(drain(&mut link, late).is_empty());
        ambient.store_motion(late, resting, Some(Tap::Double));
        assert_eq!(drain(&mut link, late), [event("double")]);
    }

    #[test]
    fn the_backlog_of_taps_is_bounded() {
        let ambient = Ambient::new(FAST);
        let now = Instant::now();
        for _ in 0..3 * BACKLOG {
            ambient.store_motion(now, None, Some(Tap::Single));
        }
        assert_eq!(ambient.lock().taps.len(), BACKLOG);
    }

    #[test]
    fn a_dropped_link_is_no_longer_woken() {
        let ambient = Ambient::new(FAST);
        let link = ambient.attach().unwrap();
        assert_eq!(ambient.lock().listeners.len(), 1);
        drop(link);
        assert!(ambient.lock().listeners.is_empty());
    }

    #[test]
    fn a_client_gets_the_entities_their_states_and_a_new_tap() {
        let ambient = Arc::new(Ambient::new(TIMING));
        let resting = Some(Motion { moving: false });
        ambient.store_motion(Instant::now(), resting, Some(Tap::Single));
        let mut config = noise_config();
        config.ambient = Some(Arc::clone(&ambient));
        let addr = start(config);
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO, &[]);
        client.receive().unwrap();
        client.send(LIST_ENTITIES, &[]);
        let mut listed = Vec::new();
        loop {
            let (kind, payload) = client.receive().unwrap();
            if kind == DONE {
                break;
            }
            listed.push((kind, payload));
        }
        let wanted = entities(api::fnv1_hash);
        assert_eq!(wanted.len(), 5);
        assert_eq!(listed[listed.len() - 5..], wanted);
        client.send(SUBSCRIBE_STATES, &[]);
        let room = missing(SENSOR_STATE, ROOM).1;
        while client.expect(SENSOR_STATE) != room {}
        assert_eq!(
            client.expect(BINARY_SENSOR_STATE),
            missing(BINARY_SENSOR_STATE, TRUSTWORTHY).1
        );
        assert_eq!(client.expect(BINARY_SENSOR_STATE), state(AVAILABLE, true).1);
        assert_eq!(client.expect(BINARY_SENSOR_STATE), state(MOVEMENT, false).1);
        ambient.store_motion(Instant::now(), resting, Some(Tap::Double));
        assert_eq!(client.expect(EVENT), event("double").1);
    }

    #[test]
    fn no_two_entities_share_a_key() {
        let mut keys = [
            ROOM,
            TRUSTWORTHY,
            AVAILABLE,
            MOVEMENT,
            TAP,
            "uptime",
            "cpu_temperature",
        ]
        .map(api::fnv1_hash);
        keys.sort_unstable();
        assert!(keys.windows(2).all(|pair| pair[0] != pair[1]));
    }
}
