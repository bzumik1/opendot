use super::*;
use crate::api::{
    self,
    tests::{KEY, NoiseClient, noise_config, start},
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::UNIX_EPOCH,
};

const HELLO: u16 = 1;
const LIST_ENTITIES: u16 = 11;
const DONE: u32 = 19;
const SUBSCRIBE_STATES: u16 = 20;

const ZONE: &str = "sys/class/thermal/thermal_zone0";
const SIX: &str = "sys/class/thermal/thermal_zone0/opendot_temperatures";
const COOLING: &str = "sys/class/thermal/cooling_device0";
const WIRELESS: &str = "proc/net/wireless";

static NEXT: AtomicU32 = AtomicU32::new(0);

fn fast() -> Timing {
    let ms = Duration::from_millis;
    Timing {
        period: ms(5),
        max_age: ms(400),
        wifi_period: ms(5),
        wifi_max_age: ms(400),
        look: ms(5),
        report: ms(20),
        throttle_hold: ms(50),
        limits: Limits {
            enter_after: ms(30),
            leave_after: ms(30),
            max_gap: ms(400),
            ..Limits::default()
        },
    }
}

impl Telemetry {
    pub fn simulated() -> Arc<Self> {
        Arc::new(Self::new(Timing::default()))
    }

    pub fn simulate(&self, [soaked, throttled]: [Option<bool>; 2]) {
        let now = Instant::now();
        self.set(SOAK, now, soaked.map(Value::Binary));
        self.set(THROTTLING, now, throttled.map(Value::Binary));
    }
}

struct Bench(PathBuf);

impl Bench {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("opendot-telemetry-{}-{id}", std::process::id());
        let bench = Self(std::env::temp_dir().join(name));
        bench.put(&format!("{ZONE}/type"), "cpu-thermal");
        bench.put(SIX, "31000 32000 33789 33000 32500 31900");
        bench.put(&format!("{COOLING}/type"), "cpufreq-cpu0");
        bench.put(&format!("{COOLING}/cur_state"), "0");
        bench.put(
            "proc/meminfo",
            "MemTotal: 500000 kB\nMemFree: 200000 kB\nMemAvailable: 320000 kB",
        );
        bench.put(WIRELESS, "wlan0: 0000   58.  -52.  -256  0 0 0 0 0 0");
        bench
    }

    fn put(&self, path: &str, value: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let staged = path.with_extension("staged");
        fs::write(&staged, format!("{value}\n")).unwrap();
        fs::rename(staged, path).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        fs::rename(self.0.join(from), self.0.join(to)).unwrap();
    }

    fn start(&self) -> Arc<Telemetry> {
        self.start_with(fast())
    }

    fn start_with(&self, timing: Timing) -> Arc<Telemetry> {
        let sources = Sources {
            sys: self.0.join("sys"),
            proc: self.0.join("proc"),
            interface: Interface::new("wlan0").unwrap(),
            acoustic_report: Some(self.0.join("report")),
        };
        Telemetry::start(sources, timing).unwrap()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Values = [Option<Value>; COUNT];

const GOOD: Values = [
    Some(Value::Number(33.8)),
    Some(Value::Binary(false)),
    Some(Value::Binary(false)),
    Some(Value::Number(-52.0)),
    Some(Value::Number(64.0)),
    None,
];

fn but(index: usize, value: Option<Value>) -> Values {
    let mut values = GOOD;
    values[index] = value;
    values
}

fn until(telemetry: &Telemetry, wanted: Values) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let values = telemetry.values(Instant::now());
        if values == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "{values:?}, not {wanted:?}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn now_seconds() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_secs()
}

#[test]
fn nothing_is_known_before_the_first_look() {
    let telemetry = Telemetry::simulated();
    assert_eq!(telemetry.values(Instant::now()), [None; COUNT]);
    assert_eq!(telemetry.heat(Instant::now()), None);
}

#[test]
fn each_source_changes_only_its_own_value() {
    let bench = Bench::new();
    let telemetry = bench.start();
    until(&telemetry, GOOD);
    bench.put(&format!("{COOLING}/cur_state"), "1");
    until(&telemetry, but(THROTTLING, Some(Value::Binary(true))));
    bench.put(&format!("{COOLING}/cur_state"), "0");
    until(&telemetry, GOOD);
    for (path, index) in [
        (WIRELESS, WIFI),
        ("proc/meminfo", MEMORY),
        (COOLING, THROTTLING),
    ] {
        bench.rename(path, "gone");
        until(&telemetry, but(index, None));
        bench.rename("gone", path);
        until(&telemetry, GOOD);
    }
    bench.put(SIX, "31000 32000 -274000 33000 32500 31900");
    let mut lost = but(TEMPERATURE, None);
    lost[SOAK] = None;
    until(&telemetry, lost);
    bench.put(SIX, "31000 32000 33789 33000 32500 31900");
    until(&telemetry, GOOD);
}

#[test]
fn lasting_heat_is_a_heat_soak() {
    let bench = Bench::new();
    let telemetry = bench.start();
    until(&telemetry, GOOD);
    assert_eq!(telemetry.heat(Instant::now()), Some(false));
    bench.put(SIX, "31000 32000 61000 33000 32500 31900");
    let mut hot = but(TEMPERATURE, Some(Value::Number(61.0)));
    hot[SOAK] = Some(Value::Binary(true));
    until(&telemetry, hot);
    assert_eq!(telemetry.heat(Instant::now()), Some(true));
    bench.put(SIX, "31000 32000 33789 33000 32500 31900");
    until(&telemetry, GOOD);
}

#[test]
fn heat_soak_and_the_throttle_hold_keep_their_configured_times() {
    let bench = Bench::new();
    let mut timing = fast();
    timing.limits.enter_after = Duration::from_secs(600);
    timing.throttle_hold = Duration::from_secs(600);
    let telemetry = bench.start_with(timing);
    until(&telemetry, GOOD);
    bench.put(&format!("{COOLING}/cur_state"), "1");
    until(&telemetry, but(THROTTLING, Some(Value::Binary(true))));
    bench.put(&format!("{COOLING}/cur_state"), "0");
    bench.put(SIX, "31000 32000 61000 33000 32500 31900");
    let mut hot = but(TEMPERATURE, Some(Value::Number(61.0)));
    hot[THROTTLING] = Some(Value::Binary(true));
    until(&telemetry, hot);
    let end = Instant::now() + Duration::from_millis(200);
    while Instant::now() < end {
        assert_eq!(telemetry.values(Instant::now()), hot);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_noise_floor_needs_a_present_and_recent_report() {
    let bench = Bench::new();
    let telemetry = bench.start();
    until(&telemetry, GOOD);
    let report = |at| format!("noise_floor_dbfs = -72.34\nmeasured_at = {at}");
    bench.put("report", &report(now_seconds()));
    let known = but(NOISE, Some(Value::Number(-72.3)));
    until(&telemetry, known);
    bench.put("report", &report(now_seconds() - 90_000));
    until(&telemetry, GOOD);
    bench.put("report", &report(now_seconds()));
    until(&telemetry, known);
    bench.rename("report", "gone");
    until(&telemetry, GOOD);
}

#[test]
fn heat_is_clear_only_when_neither_part_is_on_or_unknown() {
    let telemetry = Telemetry::simulated();
    for (soaked, throttled, heat) in [
        (Some(false), Some(false), Some(false)),
        (Some(false), None, None),
        (Some(true), None, Some(true)),
        (Some(false), Some(true), Some(true)),
        (Some(true), Some(false), Some(true)),
        (None, Some(true), Some(true)),
        (None, Some(false), None),
        (None, None, None),
    ] {
        telemetry.simulate([soaked, throttled]);
        assert_eq!(telemetry.heat(Instant::now()), heat);
    }
    telemetry.simulate([Some(false), Some(false)]);
    let late = Instant::now() + telemetry.timing.max_age + Duration::from_secs(1);
    assert_eq!(telemetry.heat(late), None);
}

fn sent(link: &mut Link, now: Instant) -> Vec<(usize, Option<Value>)> {
    let mut sent = Vec::new();
    while let Some(pending) = link.pending(now, api::fnv1_hash) {
        link.reported(now, &pending);
        sent.push((pending.index, pending.value));
    }
    link.next_look(now);
    sent
}

#[test]
fn only_real_changes_are_sent_and_numbers_at_most_once_a_minute() {
    let telemetry = Telemetry::simulated();
    let mut link = telemetry.attach();
    let start = Instant::now();
    assert!(link.pending(start, api::fnv1_hash).is_none());
    link.subscribe();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let warm = |seconds, degrees| {
        telemetry.store(TEMPERATURE, at(seconds), Value::Number(degrees));
    };
    let number = |value| Some(Value::Number(value));
    warm(0, 40.0);
    assert_eq!(sent(&mut link, at(0)).len(), COUNT);
    warm(1, 45.0);
    assert!(link.pending(at(1), api::fnv1_hash).is_none());
    assert_eq!(sent(&mut link, at(5)), []);
    warm(59, 45.0);
    assert_eq!(sent(&mut link, at(59)), []);
    warm(65, 40.4);
    assert_eq!(sent(&mut link, at(65)), []);
    warm(70, 40.6);
    assert_eq!(sent(&mut link, at(70)), [(TEMPERATURE, number(40.6))]);
    assert_eq!(sent(&mut link, at(115)), []);
    assert_eq!(sent(&mut link, at(120)), [(TEMPERATURE, None)]);
    warm(125, 40.6);
    assert_eq!(sent(&mut link, at(125)), [(TEMPERATURE, number(40.6))]);
    telemetry.store(THROTTLING, at(130), Value::Binary(true));
    let on = Some(Value::Binary(true));
    assert_eq!(sent(&mut link, at(130)), [(THROTTLING, on)]);
}

#[test]
fn an_hour_of_jitter_stays_quiet() {
    let telemetry = Telemetry::simulated();
    let mut link = telemetry.attach();
    link.subscribe();
    let start = Instant::now();
    let mut count = 0;
    for step in 0..720u32 {
        let now = start + Duration::from_secs(5) * step;
        let wobble = (step % 5) as f32;
        telemetry.store(TEMPERATURE, now, Value::Number(40.0 + wobble * 0.1));
        telemetry.store(WIFI, now, Value::Number(-60.0 + wobble / 2.0));
        telemetry.store(MEMORY, now, Value::Number(60.0 + wobble / 4.0));
        count += sent(&mut link, now).len();
    }
    assert_eq!(count, COUNT);
    let mut loud = 0;
    for step in 720..1440u32 {
        let now = start + Duration::from_secs(5) * step;
        let degrees = 40.0 + (step % 13) as f32;
        telemetry.store(TEMPERATURE, now, Value::Number(degrees));
        loud += sent(&mut link, now)
            .iter()
            .filter(|(index, _)| *index == TEMPERATURE)
            .count();
    }
    assert!((30..=61).contains(&loud), "{loud}");
}

#[test]
fn a_lasting_fault_is_logged_once_and_without_content() {
    use opendot_peripherals::telemetry::Fault;
    let mut log = Log::new("memory");
    let absent: Result<(), _> = Err(Fault::Absent);
    let line = log.line(&absent).unwrap();
    assert_eq!(line, "diagnostics: memory: no value: absent");
    assert_eq!(log.line(&absent), None);
    assert_eq!(log.line(&Ok(())).unwrap(), "diagnostics: memory: reading");
    assert_eq!(log.line(&Ok(())), None);
}

fn session(telemetry: Option<Arc<Telemetry>>) -> NoiseClient {
    let mut config = noise_config();
    config.telemetry = telemetry;
    let mut client = NoiseClient::connect(start(config));
    client.handshake(KEY).unwrap();
    client.send(HELLO, &[]);
    client.expect(2);
    client
}

#[test]
fn the_entities_use_the_field_numbers_of_the_protocol() {
    let text = |field: u8, value: &str| {
        let mut bytes = vec![field << 3 | 2, value.len() as u8];
        bytes.extend(value.as_bytes());
        bytes
    };
    let key = |id| {
        let mut bytes = vec![0x15];
        bytes.extend(api::fnv1_hash(id).to_le_bytes());
        bytes
    };
    let sensor = [
        text(1, "memory_available"),
        key("memory_available"),
        text(3, "Memory available"),
        text(5, "mdi:memory"),
        text(6, "%"),
        vec![10 << 3, 1, 13 << 3, 2],
    ];
    let warm = [
        text(1, "soc_temperature"),
        key("soc_temperature"),
        text(3, "SoC temperature"),
        text(6, "°C"),
        vec![7 << 3, 1],
        text(9, "temperature"),
        vec![10 << 3, 1, 13 << 3, 2],
    ];
    let binary = [
        text(1, "thermal_throttling"),
        key("thermal_throttling"),
        text(3, "Thermal throttling"),
        text(5, "problem"),
        vec![9 << 3, 2],
    ];
    let all: Vec<_> = entities(api::fnv1_hash).collect();
    assert_eq!(all[MEMORY], (16, sensor.concat()));
    assert_eq!(all[TEMPERATURE], (16, warm.concat()));
    assert_eq!(all[THROTTLING], (12, binary.concat()));
}

#[test]
fn a_client_gets_the_entities_and_their_states() {
    let telemetry = Telemetry::simulated();
    let later = Instant::now() + Duration::from_secs(60);
    telemetry.store(TEMPERATURE, later, Value::Number(33.789));
    telemetry.store(SOAK, later, Value::Binary(false));
    let mut client = session(Some(telemetry));
    client.send(LIST_ENTITIES, &[]);
    client.expect(LIST_SENSOR);
    for (kind, entity) in entities(api::fnv1_hash) {
        assert_eq!(client.expect(kind), entity);
    }
    client.expect(DONE);
    client.send(SUBSCRIBE_STATES, &[]);
    client.expect(SENSOR_STATE);
    let state = |id| Message::default().fixed32(1, api::fnv1_hash(id));
    assert_eq!(
        client.expect(SENSOR_STATE),
        state("soc_temperature").float(2, 33.8).into_bytes()
    );
    assert_eq!(
        client.expect(BINARY_SENSOR_STATE),
        state("thermal_throttling").bool(3, true).into_bytes()
    );
    assert_eq!(
        client.expect(BINARY_SENSOR_STATE),
        state("heat_soak").into_bytes()
    );
    for id in ["wifi_signal", "memory_available", "noise_floor"] {
        assert_eq!(
            client.expect(SENSOR_STATE),
            state(id).bool(3, true).into_bytes()
        );
    }
}

#[test]
fn without_the_diagnostics_a_client_sees_only_the_uptime() {
    let mut client = session(None);
    client.send(LIST_ENTITIES, &[]);
    client.expect(LIST_SENSOR);
    client.expect(DONE);
}

#[test]
fn reading_changes_no_file() {
    let bench = Bench::new();
    let look = || {
        let mut found = Vec::new();
        walk(&bench.0, &mut found);
        found.sort();
        found
    };
    let before = look();
    let telemetry = bench.start();
    until(&telemetry, GOOD);
    assert_eq!(look(), before);
}

fn walk(directory: &Path, found: &mut Vec<(PathBuf, Vec<u8>, SystemTime)>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, found);
        } else {
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            found.push((path.clone(), fs::read(&path).unwrap(), modified));
        }
    }
}
