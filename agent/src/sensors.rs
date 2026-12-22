use crate::{
    api::{ENTITY_CATEGORY_DIAGNOSTIC, STATE_CLASS_MEASUREMENT, fnv1_hash},
    proto::Message,
};
use opendot_peripherals::{
    Error, Result as Reading,
    files::{Files, Tree},
    light, thermal,
};
use std::{
    mem::{Discriminant, discriminant},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const CPU: usize = 0;
const LIGHT: usize = 1;
const COUNT: usize = 3;

struct Entity {
    object_id: &'static str,
    name: &'static str,
    icon: &'static str,
    unit: &'static str,
    device_class: &'static str,
    decimals: u64,
}

const ENTITIES: [Entity; COUNT] = [
    Entity {
        object_id: "cpu_temperature",
        name: "CPU temperature",
        icon: "",
        unit: "°C",
        device_class: "temperature",
        decimals: 1,
    },
    Entity {
        object_id: "light_channel_0_raw",
        name: "Light channel 0 raw",
        icon: "mdi:brightness-5",
        unit: "",
        device_class: "",
        decimals: 0,
    },
    Entity {
        object_id: "light_channel_1_raw",
        name: "Light channel 1 raw",
        icon: "mdi:brightness-5",
        unit: "",
        device_class: "",
        decimals: 0,
    },
];

#[derive(Clone, Copy)]
pub struct Timing {
    pub period: Duration,
    pub max_age: Duration,
    pub look: Duration,
}

pub const TIMING: Timing = Timing {
    period: Duration::from_secs(10),
    max_age: Duration::from_secs(30),
    look: Duration::from_secs(1),
};

#[derive(Clone, Copy)]
struct Sample {
    taken: Instant,
    value: f32,
}

pub struct Sensors {
    timing: Timing,
    latest: Mutex<[Option<Sample>; COUNT]>,
}

impl Sensors {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            latest: Mutex::new([None; COUNT]),
        }
    }

    pub fn start(root: PathBuf, timing: Timing) -> Result<Arc<Self>, String> {
        let sensors = Arc::new(Self::new(timing));
        let mut temperatures = thermal::Reader::default();
        sensors.sample("CPU temperature", CPU, root.clone(), move |files| {
            let temperature = temperatures.read(files)?;
            Ok([Some(temperature.millidegrees as f32 / 1000.0)])
        })?;
        let mut settings = None;
        sensors.sample("light sensor", LIGHT, root, move |files| {
            light(files, &mut settings)
        })?;
        Ok(sensors)
    }

    fn sample<const N: usize>(
        self: &Arc<Self>,
        what: &'static str,
        first: usize,
        root: PathBuf,
        mut read: impl FnMut(&dyn Files) -> Reading<[Option<f32>; N]> + Send + 'static,
    ) -> Result<(), String> {
        let sensors = Arc::clone(self);
        let run = move || {
            let files = Tree::new(root);
            let mut log = Log::default();
            loop {
                let taken = Instant::now();
                let reading = read(&files);
                if let Some(line) = log.line(&reading) {
                    eprintln!("sensors: {what}: {line}");
                }
                sensors.store(first, taken, reading.unwrap_or([None; N]));
                thread::sleep(sensors.timing.period.saturating_sub(taken.elapsed()));
            }
        };
        thread::Builder::new()
            .name(what.into())
            .spawn(run)
            .map_err(|e| format!("cannot start reading the {what}: {e}"))?;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, [Option<Sample>; COUNT]> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn store<const N: usize>(&self, first: usize, taken: Instant, values: [Option<f32>; N]) {
        let samples = values.map(|value| value.map(|value| Sample { taken, value }));
        self.lock()[first..first + N].copy_from_slice(&samples);
    }

    fn values(&self, now: Instant) -> [Option<f32>; COUNT] {
        self.lock().map(|sample| {
            sample
                .filter(|s| now.saturating_duration_since(s.taken) <= self.timing.max_age)
                .map(|s| s.value)
        })
    }

    pub fn attach(&self) -> Link<'_> {
        Link {
            sensors: self,
            due: None,
            sent: [None; COUNT],
        }
    }
}

fn light(files: &dyn Files, known: &mut Option<light::Settings>) -> Reading<[Option<f32>; 2]> {
    let light = light::read(files)?;
    if known.replace(light.settings) != Some(light.settings) {
        eprintln!(
            "sensors: light sensor: calibscale {}, integration time {} us",
            light.settings.calibscale, light.settings.integration_us
        );
    }
    Ok([light.visible_raw, light.infrared_raw]
        .map(|raw| (raw != u16::MAX).then_some(f32::from(raw))))
}

#[derive(Default)]
pub(crate) struct Log(Option<Option<Discriminant<Error>>>);

impl Log {
    pub(crate) fn line<T>(&mut self, reading: &Reading<T>) -> Option<String> {
        let outcome = reading.as_ref().err().map(discriminant);
        if self.0.replace(outcome) == Some(outcome) {
            return None;
        }
        Some(match reading {
            Ok(_) => "reading".into(),
            Err(e) => format!("no value: {e}"),
        })
    }
}

pub struct Link<'a> {
    sensors: &'a Sensors,
    due: Option<Instant>,
    sent: [Option<Option<f32>>; COUNT],
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.due = Some(Instant::now());
        self.sent = [None; COUNT];
    }

    pub fn pending(&self, now: Instant) -> Option<(usize, Option<f32>)> {
        self.due.filter(|due| *due <= now)?;
        let values = self.sensors.values(now);
        (0..COUNT)
            .find(|&index| self.sent[index] != Some(values[index]))
            .map(|index| (index, values[index]))
    }

    pub fn reported(&mut self, index: usize, value: Option<f32>) {
        self.sent[index] = Some(value);
    }

    pub fn next_look(&mut self, now: Instant) -> Option<Instant> {
        let due = self.due?;
        if due <= now {
            self.due = Some(now + self.sensors.timing.look);
        }
        self.due
    }
}

pub fn entities() -> impl Iterator<Item = Vec<u8>> {
    ENTITIES.iter().map(|entity| {
        Message::default()
            .string(1, entity.object_id)
            .fixed32(2, fnv1_hash(entity.object_id))
            .string(3, entity.name)
            .string(5, entity.icon)
            .string(6, entity.unit)
            .uint(7, entity.decimals)
            .string(9, entity.device_class)
            .uint(10, STATE_CLASS_MEASUREMENT)
            .uint(13, ENTITY_CATEGORY_DIAGNOSTIC)
            .into_bytes()
    })
}

pub fn state(index: usize, value: Option<f32>) -> Vec<u8> {
    let message = Message::default().fixed32(1, fnv1_hash(ENTITIES[index].object_id));
    match value {
        Some(value) => message.float(2, value),
        None => message.bool(3, true),
    }
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{KEY, NoiseClient, noise_config, start};
    use std::{
        ffi::CString,
        fs,
        os::unix::ffi::OsStrExt,
        path::Path,
        sync::atomic::{AtomicU32, Ordering},
    };

    const HELLO: u16 = 1;
    const LIST_ENTITIES: u16 = 11;
    const ENTITY: u32 = 16;
    const DONE: u32 = 19;
    const SUBSCRIBE_STATES: u16 = 20;
    const STATE: u32 = 25;

    const ZONE: &str = "class/thermal/thermal_zone0";
    const IIO: &str = "bus/iio/devices/iio:device1";
    const FAST: Timing = Timing {
        period: Duration::from_millis(10),
        max_age: Duration::from_millis(400),
        look: Duration::from_millis(10),
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    struct Sysfs(PathBuf);

    impl Sysfs {
        fn bench() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("opendot-sensors-{}-{id}", std::process::id());
            let sysfs = Self(std::env::temp_dir().join(name));
            sysfs.put(&format!("{ZONE}/type"), "cpu-thermal");
            sysfs.put(&format!("{ZONE}/temp"), "33120");
            sysfs.put("bus/iio/devices/iio:device0/name", "11001000.adc");
            for (attribute, value) in [
                ("name", "tsl2540"),
                ("in_intensity0_raw", "0"),
                ("in_intensity1_raw", "0"),
                ("in_intensity_calibscale", "256"),
                ("in_intensity_calibscale_available", "1 2 8 32 128 256"),
                ("in_intensity_integration_time", "0.721000"),
                (
                    "in_intensity_integration_time_available",
                    "[0.003000 0.001000 0.721000]",
                ),
            ] {
                sysfs.put(&format!("{IIO}/{attribute}"), value);
            }
            sysfs
        }

        fn put(&self, path: &str, value: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let staged = path.with_extension("staged");
            fs::write(&staged, format!("{value}\n")).unwrap();
            fs::rename(staged, path).unwrap();
        }

        fn hang(&self, path: &str) {
            let staged = self.0.join("fifo");
            let name = CString::new(staged.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            fs::rename(staged, self.0.join(path)).unwrap();
        }

        fn rename(&self, from: &str, to: &str) {
            fs::rename(self.0.join(from), self.0.join(to)).unwrap();
        }

        fn sensors(&self) -> Arc<Sensors> {
            Sensors::start(self.0.clone(), FAST).unwrap()
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Sysfs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn until(sensors: &Sensors, wanted: [Option<f32>; COUNT]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let values = sensors.values(Instant::now());
            if values == wanted {
                return;
            }
            assert!(Instant::now() < deadline, "{values:?}, not {wanted:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn nothing_is_known_before_the_first_sample() {
        assert_eq!(
            Sensors::new(FAST).values(Instant::now()),
            [None, None, None]
        );
    }

    #[test]
    fn reads_the_bench_values_again_and_again() {
        let sysfs = Sysfs::bench();
        let sensors = sysfs.sensors();
        until(&sensors, [Some(33.12), Some(0.0), Some(0.0)]);
        sysfs.put(&format!("{ZONE}/temp"), "32984");
        until(&sensors, [Some(32.984), Some(0.0), Some(0.0)]);
        sysfs.put(&format!("{IIO}/in_intensity0_raw"), "321");
        sysfs.put(&format!("{IIO}/in_intensity1_raw"), "45");
        until(&sensors, [Some(32.984), Some(321.0), Some(45.0)]);
    }

    #[test]
    fn a_fault_takes_away_only_its_own_values_until_it_is_over() {
        let sysfs = Sysfs::bench();
        let sensors = sysfs.sensors();
        let all = [Some(33.12), Some(0.0), Some(0.0)];
        let no_cpu = [None, Some(0.0), Some(0.0)];
        let no_light = [Some(33.12), None, None];
        until(&sensors, all);
        for (path, bad, good, left) in [
            (format!("{ZONE}/temp"), "-274000", "33120", no_cpu),
            (format!("{ZONE}/type"), "battery", "cpu-thermal", no_cpu),
            (format!("{IIO}/name"), "tsl2583", "tsl2540", no_light),
            (format!("{IIO}/in_intensity0_raw"), "", "0", no_light),
            (
                format!("{IIO}/in_intensity0_raw"),
                "65535",
                "0",
                [Some(33.12), None, Some(0.0)],
            ),
            (
                format!("{IIO}/in_intensity1_raw"),
                "65535",
                "0",
                [Some(33.12), Some(0.0), None],
            ),
        ] {
            sysfs.put(&path, bad);
            until(&sensors, left);
            sysfs.put(&path, good);
            until(&sensors, all);
        }
    }

    #[test]
    fn a_partial_scan_cannot_disappear_behind_a_legacy_maximum() {
        let sysfs = Sysfs::bench();
        let sensors = sysfs.sensors();
        let path = format!("{ZONE}/opendot_temperatures");
        let all = [Some(49.5), Some(0.0), Some(0.0)];
        let missing = [None, Some(0.0), Some(0.0)];
        until(&sensors, [Some(33.12), Some(0.0), Some(0.0)]);
        sysfs.put(&path, "31000 32000 49500 33000 34000 35000");
        until(&sensors, all);
        sysfs.rename(&path, "gone");
        until(&sensors, missing);
        sysfs.rename("gone", &path);
        until(&sensors, all);
        sysfs.put(&path, "31000 32000 49500 -274000 34000 35000");
        until(&sensors, missing);
        sysfs.put(&path, "31000 32000 49500 33000 34000 35000");
        until(&sensors, all);
    }

    #[test]
    fn a_device_that_comes_back_under_another_number_is_found() {
        let sysfs = Sysfs::bench();
        let sensors = sysfs.sensors();
        let all = [Some(33.12), Some(0.0), Some(0.0)];
        until(&sensors, all);
        sysfs.rename(IIO, "gone");
        sysfs.rename(ZONE, "gone-zone");
        until(&sensors, [None; COUNT]);
        sysfs.rename("gone", "bus/iio/devices/iio:device7");
        sysfs.rename("gone-zone", "class/thermal/thermal_zone4");
        until(&sensors, all);
    }

    #[test]
    fn a_read_that_hangs_goes_stale_and_stops_nothing_else() {
        let sysfs = Sysfs::bench();
        let sensors = sysfs.sensors();
        until(&sensors, [Some(33.12), Some(0.0), Some(0.0)]);
        let path = format!("{IIO}/in_intensity0_raw");
        sysfs.hang(&path);
        until(&sensors, [Some(33.12), None, None]);
        sysfs.put(&format!("{ZONE}/temp"), "32984");
        until(&sensors, [Some(32.984), None, None]);
        let hung = sysfs.root().join("hung");
        sysfs.rename(&path, "hung");
        sysfs.put(&path, "7");
        drop(fs::OpenOptions::new().write(true).open(hung).unwrap());
        until(&sensors, [Some(32.984), Some(7.0), Some(0.0)]);
    }

    #[test]
    fn age_counts_from_the_start_of_the_read() {
        let sensors = Sensors::new(FAST);
        let taken = Instant::now();
        sensors.store(CPU, taken, [Some(33.12)]);
        assert_eq!(sensors.values(taken + FAST.max_age)[CPU], Some(33.12));
        let late = taken + FAST.max_age + Duration::from_millis(1);
        assert_eq!(sensors.values(late)[CPU], None);
    }

    #[test]
    fn a_lasting_fault_is_logged_once() {
        let mut log = Log::default();
        let absent = || Reading::<()>::Err(Error::Absent("sensor"));
        assert_eq!(log.line(&absent()).unwrap(), "no value: no sensor found");
        assert_eq!(log.line(&absent()), None);
        assert_eq!(log.line(&Ok(())).unwrap(), "reading");
        assert_eq!(log.line(&Ok(())), None);
        assert!(log.line(&absent()).is_some());
    }

    #[test]
    fn a_zero_is_a_state_and_a_missing_value_is_not() {
        let key = fnv1_hash("light_channel_0_raw").to_le_bytes();
        let zero = state(LIGHT, Some(0.0));
        let missing = state(LIGHT, None);
        assert_eq!(zero[1..5], key);
        assert_eq!(missing[1..5], key);
        assert_eq!(missing[5..], [0x18, 1]);
        assert!(!zero[5..].contains(&0x18));
    }

    fn session(sensors: &Arc<Sensors>) -> NoiseClient {
        let mut config = noise_config();
        config.sensors = Some(Arc::clone(sensors));
        let mut client = NoiseClient::connect(start(config));
        client.handshake(KEY).unwrap();
        client.send(HELLO, &[]);
        client.expect(2);
        client
    }

    #[test]
    fn clients_get_the_present_state_and_then_only_changes() {
        let sensors = Arc::new(Sensors::new(FAST));
        sensors.store(CPU, Instant::now() + Duration::from_secs(60), [Some(33.12)]);
        let mut client = session(&sensors);
        client.send(LIST_ENTITIES, &[]);
        client.expect(ENTITY);
        for entity in entities() {
            assert_eq!(client.expect(ENTITY), entity);
        }
        client.expect(DONE);

        client.send(SUBSCRIBE_STATES, &[]);
        client.expect(STATE);
        assert_eq!(client.expect(STATE), state(CPU, Some(33.12)));
        assert_eq!(client.expect(STATE), state(LIGHT, None));
        assert_eq!(client.expect(STATE), state(LIGHT + 1, None));
        let later = Instant::now() + Duration::from_secs(60);
        sensors.store(CPU, later, [Some(33.12)]);
        sensors.store(LIGHT, later, [Some(0.0), Some(4.0)]);
        assert_eq!(client.expect(STATE), state(LIGHT, Some(0.0)));
        assert_eq!(client.expect(STATE), state(LIGHT + 1, Some(4.0)));

        let mut other = session(&sensors);
        other.send(SUBSCRIBE_STATES, &[]);
        other.expect(STATE);
        for (index, value) in [33.12, 0.0, 4.0].into_iter().enumerate() {
            assert_eq!(other.expect(STATE), state(index, Some(value)));
        }
    }
}
