#[cfg(feature = "simulated-ultrasound")]
mod room;

use crate::{api::ENTITY_CATEGORY_DIAGNOSTIC, proto::Message};
use opendot_peripherals::files::{self, Files, Tree};
use opendot_ultrasound_presence::{
    Block, Capture, Conditions, Mute, Speaker, Status, Variant, check,
};
#[cfg(feature = "simulated-ultrasound")]
use std::path::Path;
use std::{
    io::{self, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const LIST_BINARY_SENSOR: u32 = 12;
const LIST_TEXT_SENSOR: u32 = 18;
const BINARY_SENSOR_STATE: u32 = 21;
const TEXT_SENSOR_STATE: u32 = 27;

const PRESENCE: &str = "ultrasound_presence";
const AVAILABLE: &str = "ultrasound_presence_available";
const STATUS: &str = "ultrasound_presence_status";
const STATES: usize = 3;
const REPORT: Duration = Duration::from_secs(1);

const PLAYBACK_ENABLED: &str = "device-tree/sound/opendot,playback-enabled";
const CLIENTS: &str = "bus/i2c/devices";
const CONVERTERS: [&str; 4] = ["tlv320adc5140", "tlv320adc5120", "ak5704", "es7243l"];
const RINGS: [&str; 3] = ["lp5036", "lp5018", "is31fl3246"];
const KNOWN_CONVERTER: (&str, &str) = ("tlv320adc5140", "tlv320adcx140-codec");
const KNOWN_RING: (&str, &str) = ("lp5036", "lp50xx");

#[derive(Clone, Copy)]
pub struct Timing {
    pub look: Duration,
    pub age: Duration,
}

pub const TIMING: Timing = Timing {
    look: Duration::from_secs(1),
    age: Duration::from_secs(5),
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Hardware,
    #[cfg(feature = "simulated-ultrasound")]
    Simulated(PathBuf),
}

impl Mode {
    pub fn parse(value: &str) -> Result<Self, String> {
        #[cfg(feature = "simulated-ultrasound")]
        if let Some(path) = value.strip_prefix("simulated:").filter(|p| !p.is_empty()) {
            return Ok(Self::Simulated(path.into()));
        }
        if value == "hardware" {
            return Ok(Self::Hardware);
        }
        Err(format!(
            "unknown ultrasonic presence source {value:?}: use hardware"
        ))
    }
}

pub struct Sources {
    pub sys: PathBuf,
    pub proc: PathBuf,
    pub playback_disabled: bool,
}

fn playback_enabled(proc: &dyn Files) -> bool {
    proc.read(PLAYBACK_ENABLED)
        .is_ok_and(|data| data.is_empty())
}

fn variant(sys: &dyn Files) -> Variant {
    let Ok(clients) = sys.list(CLIENTS) else {
        return Variant::Unknown;
    };
    let (mut converters, mut rings) = (Vec::new(), Vec::new());
    for client in clients {
        let Ok(name) = files::optional(sys, &format!("{CLIENTS}/{client}/name")) else {
            return Variant::Unknown;
        };
        let Some(name) = name else { continue };
        let list = if CONVERTERS.contains(&name.as_str()) {
            &mut converters
        } else if RINGS.contains(&name.as_str()) {
            &mut rings
        } else {
            continue;
        };
        let driver = sys.resolve(&format!("{CLIENTS}/{client}/driver")).ok();
        let driver = driver.and_then(|path| Some(path.file_name()?.to_str()?.to_owned()));
        list.push((name, driver));
    }
    let only = |found: &[(String, Option<String>)], (name, driver): (&str, &str)| matches!(found, [(a, Some(b))] if a == name && b == driver);
    if only(&converters, KNOWN_CONVERTER) && only(&rings, KNOWN_RING) {
        Variant::Known
    } else {
        Variant::Unknown
    }
}

fn hardware(sys: &dyn Files, proc: &dyn Files, playback_disabled: bool) -> Conditions {
    Conditions {
        opt_in: true,
        playback_enabled: playback_enabled(proc),
        playback_disabled,
        variant: variant(sys),
        mute: Mute::Unknown,
        capture: Capture::Absent,
        speaker: Speaker::Fault,
        safe_mode: false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Binary(Option<bool>),
    Text(&'static str),
}

struct Inner {
    status: Status,
    taken: Option<Instant>,
    next_id: u64,
    listeners: Vec<(u64, UnixStream)>,
}

pub struct Presence {
    timing: Timing,
    inner: Mutex<Inner>,
}

impl Presence {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            inner: Mutex::new(Inner {
                status: Status::Blocked(Block::Stale),
                taken: None,
                next_id: 0,
                listeners: Vec::new(),
            }),
        }
    }

    pub fn start(mode: Mode, sources: Sources, timing: Timing) -> Result<Arc<Self>, String> {
        let presence = Arc::new(Self::new(timing));
        let shared = Arc::clone(&presence);
        thread::Builder::new()
            .name("ultrasound".into())
            .spawn(move || match mode {
                Mode::Hardware => shared.watch(&sources),
                #[cfg(feature = "simulated-ultrasound")]
                Mode::Simulated(path) => shared.simulate(&path, sources.playback_disabled),
            })
            .map_err(|e| format!("cannot start the ultrasonic presence: {e}"))?;
        Ok(presence)
    }

    fn watch(&self, sources: &Sources) {
        let sys = Tree::new(&sources.sys);
        let proc = Tree::new(&sources.proc);
        loop {
            let conditions = hardware(&sys, &proc, sources.playback_disabled);
            let block = check(&conditions).unwrap_or(Block::CaptureAbsent);
            self.store(Instant::now(), Status::Blocked(block));
            thread::sleep(self.timing.look);
        }
    }

    #[cfg(feature = "simulated-ultrasound")]
    fn simulate(&self, path: &Path, playback_disabled: bool) {
        let mut bench = room::Bench::new(path, playback_disabled);
        loop {
            let started = Instant::now();
            let status = bench.step();
            self.store(started, status);
            thread::sleep(room::STEP.saturating_sub(started.elapsed()));
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn store(&self, taken: Instant, status: Status) {
        let mut inner = self.lock();
        let first = inner.taken.replace(taken).is_none();
        if first || inner.status != status {
            if first || inner.status.text() != status.text() {
                eprintln!("ultrasonic presence: {}", status.text());
            }
            inner.status = status;
            for (_, waker) in &inner.listeners {
                let _ = (&*waker).write(&[0]);
            }
        }
    }

    fn values(&self, now: Instant) -> [(&'static str, Value); STATES] {
        let inner = self.lock();
        let fresh = inner
            .taken
            .is_some_and(|taken| now.saturating_duration_since(taken) <= self.timing.age);
        let status = if fresh {
            inner.status
        } else {
            Status::Blocked(Block::Stale)
        };
        let occupancy = status.occupancy();
        [
            (PRESENCE, Value::Binary(occupancy)),
            (AVAILABLE, Value::Binary(Some(occupancy.is_some()))),
            (STATUS, Value::Text(status.text())),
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
            presence: self,
            id,
            wake,
            subscribed: false,
            sent: [None; STATES],
        })
    }
}

pub struct Pending {
    index: usize,
    value: Value,
    pub kind: u32,
    pub payload: Vec<u8>,
}

pub struct Link<'a> {
    presence: &'a Presence,
    id: u64,
    pub wake: UnixStream,
    subscribed: bool,
    sent: [Option<Value>; STATES],
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.sent = [None; STATES];
    }

    pub fn pending(&self, now: Instant, key: fn(&str) -> u32) -> Option<Pending> {
        if !self.subscribed {
            return None;
        }
        let values = self.presence.values(now);
        let (index, (id, value)) = values
            .into_iter()
            .enumerate()
            .zip(self.sent)
            .find(|((_, (_, value)), sent)| *sent != Some(*value))
            .map(|(found, _)| found)?;
        let message = Message::default().fixed32(1, key(id));
        let (kind, message) = match value {
            Value::Binary(Some(state)) => (BINARY_SENSOR_STATE, message.bool(2, state)),
            Value::Binary(None) => (BINARY_SENSOR_STATE, message.bool(3, true)),
            Value::Text(text) => (TEXT_SENSOR_STATE, message.string(2, text)),
        };
        Some(Pending {
            index,
            value,
            kind,
            payload: message.into_bytes(),
        })
    }

    pub fn reported(&mut self, pending: &Pending) {
        if let Some(sent) = self.sent.get_mut(pending.index) {
            *sent = Some(pending.value);
        }
    }

    pub fn next_look(&self, now: Instant) -> Option<Instant> {
        self.subscribed.then(|| now + REPORT)
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.presence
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
    vec![
        (
            LIST_BINARY_SENSOR,
            named(PRESENCE, "Occupancy")
                .string(5, "occupancy")
                .into_bytes(),
        ),
        (
            LIST_BINARY_SENSOR,
            named(AVAILABLE, "Ultrasonic presence available")
                .string(8, "mdi:motion-sensor")
                .uint(9, ENTITY_CATEGORY_DIAGNOSTIC)
                .into_bytes(),
        ),
        (
            LIST_TEXT_SENSOR,
            named(STATUS, "Ultrasonic presence status")
                .string(5, "mdi:information-outline")
                .uint(7, ENTITY_CATEGORY_DIAGNOSTIC)
                .into_bytes(),
        ),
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
        sync::atomic::{AtomicU32, Ordering},
    };

    const HELLO: u16 = 1;
    const LIST_ENTITIES: u16 = 11;
    const DONE: u32 = 19;
    const SUBSCRIBE_STATES: u16 = 20;
    const FAST: Timing = Timing {
        look: Duration::from_millis(5),
        age: Duration::from_secs(2),
    };
    static NEXT: AtomicU32 = AtomicU32::new(0);

    struct Dot(PathBuf);

    impl Dot {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("opendot-presence-{}-{id}", std::process::id());
            let dot = Self(std::env::temp_dir().join(name));
            fs::create_dir_all(dot.0.join("sys")).unwrap();
            fs::create_dir_all(dot.0.join("proc/device-tree/sound")).unwrap();
            dot
        }

        fn known() -> Self {
            let dot = Self::new();
            dot.client("0-004c", KNOWN_CONVERTER);
            dot.client("0-0031", KNOWN_RING);
            dot.client("1-0038", ("max98396", "max98396"));
            dot
        }

        fn client(&self, address: &str, (name, driver): (&str, &str)) {
            let client = self.0.join("sys").join(CLIENTS).join(address);
            let target = self.0.join("sys/bus/i2c/drivers").join(driver);
            fs::create_dir_all(&client).unwrap();
            fs::create_dir_all(&target).unwrap();
            fs::write(client.join("name"), format!("{name}\n")).unwrap();
            std::os::unix::fs::symlink(target, client.join("driver")).unwrap();
        }

        fn enable(&self) {
            fs::write(self.0.join("proc").join(PLAYBACK_ENABLED), "").unwrap();
        }

        fn sources(&self, playback_disabled: bool) -> Sources {
            Sources {
                sys: self.0.join("sys"),
                proc: self.0.join("proc"),
                playback_disabled,
            }
        }

        fn block(&self, playback_disabled: bool) -> Option<Block> {
            let sources = self.sources(playback_disabled);
            let (sys, proc) = (Tree::new(sources.sys), Tree::new(sources.proc));
            check(&hardware(&sys, &proc, playback_disabled))
        }

        fn variant(&self) -> Variant {
            variant(&Tree::new(self.0.join("sys")))
        }
    }

    impl Drop for Dot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn states(status: Status) -> [(&'static str, Value); STATES] {
        [
            (PRESENCE, Value::Binary(status.occupancy())),
            (AVAILABLE, Value::Binary(Some(status.occupancy().is_some()))),
            (STATUS, Value::Text(status.text())),
        ]
    }

    #[test]
    fn hardware_is_always_blocked_and_names_the_first_reason() {
        let dot = Dot::known();
        assert_eq!(dot.block(false), Some(Block::PlaybackNotEnabled));
        dot.enable();
        assert_eq!(dot.block(false), Some(Block::MuteUnknown));
        assert_eq!(dot.block(true), Some(Block::PlaybackDisabled));
        fs::write(dot.0.join("proc").join(PLAYBACK_ENABLED), "\0").unwrap();
        assert_eq!(dot.block(false), Some(Block::PlaybackNotEnabled));
        let dot = Dot::new();
        dot.enable();
        assert_eq!(dot.block(false), Some(Block::UnknownBoard));
    }

    #[test]
    fn only_the_reference_board_is_known() {
        assert_eq!(Dot::known().variant(), Variant::Known);
        assert_eq!(Dot::new().variant(), Variant::Unknown);
        let extra = Dot::known();
        extra.client("0-0012", ("ak5704", "ak5704"));
        assert_eq!(extra.variant(), Variant::Unknown);
        let twice = Dot::known();
        twice.client("0-004d", KNOWN_CONVERTER);
        assert_eq!(twice.variant(), Variant::Unknown);
        for (converter, ring) in [
            (("ak5704", "ak5704"), KNOWN_RING),
            (("tlv320adc5140", "other"), KNOWN_RING),
            (KNOWN_CONVERTER, ("is31fl3246", "is31fl3246")),
        ] {
            let dot = Dot::new();
            dot.client("0-004c", converter);
            dot.client("0-0031", ring);
            assert_eq!(dot.variant(), Variant::Unknown);
        }
        let unbound = Dot::known();
        fs::remove_file(unbound.0.join("sys").join(CLIENTS).join("0-004c/driver")).unwrap();
        assert_eq!(unbound.variant(), Variant::Unknown);
    }

    #[test]
    fn an_old_or_missing_look_is_unknown() {
        let presence = Presence::new(FAST);
        let now = Instant::now();
        let stale = states(Status::Blocked(Block::Stale));
        assert_eq!(presence.values(now), stale);
        for status in [Status::Occupied, Status::Clear, Status::Learning] {
            presence.store(now, status);
            assert_eq!(presence.values(now), states(status));
            assert_eq!(presence.values(now + FAST.age), states(status));
            let late = now + FAST.age + Duration::from_millis(1);
            assert_eq!(presence.values(late), stale);
        }
    }

    #[test]
    fn only_changes_are_reported_and_only_after_subscribing() {
        let presence = Presence::new(FAST);
        let now = Instant::now();
        let mut link = presence.attach().unwrap();
        let drain = |link: &mut Link| {
            let mut kinds = Vec::new();
            while let Some(pending) = link.pending(now, api::fnv1_hash) {
                link.reported(&pending);
                kinds.push(pending.kind);
            }
            kinds
        };
        presence.store(now, Status::Clear);
        assert_eq!(drain(&mut link), []);
        assert_eq!(link.next_look(now), None);
        link.subscribe();
        assert_eq!(drain(&mut link), [21, 21, 27]);
        presence.store(now, Status::Clear);
        assert_eq!(drain(&mut link), []);
        presence.store(now, Status::Occupied);
        assert_eq!(drain(&mut link), [21]);
        presence.store(now, Status::Blocked(Block::Muted));
        assert_eq!(drain(&mut link), [21, 21, 27]);
        link.subscribe();
        assert_eq!(drain(&mut link), [21, 21, 27]);
        drop(link);
        assert!(presence.lock().listeners.is_empty());
    }

    #[test]
    fn a_client_gets_the_entities_and_the_reason() {
        let dot = Dot::known();
        let presence = Presence::start(Mode::Hardware, dot.sources(true), FAST).unwrap();
        let mut config = noise_config();
        config.presence = Some(presence);
        let mut client = NoiseClient::connect(start(config));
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
        for entity in entities(api::fnv1_hash) {
            assert!(listed.contains(&entity));
        }
        client.send(SUBSCRIBE_STATES, &[]);
        let wanted = (
            TEXT_SENSOR_STATE,
            Message::default()
                .fixed32(1, api::fnv1_hash(STATUS))
                .string(2, Block::PlaybackDisabled.text())
                .into_bytes(),
        );
        let unknown = (
            BINARY_SENSOR_STATE,
            Message::default()
                .fixed32(1, api::fnv1_hash(PRESENCE))
                .bool(3, true)
                .into_bytes(),
        );
        let mut seen = Vec::new();
        while !(seen.contains(&wanted) && seen.contains(&unknown)) {
            seen.push(client.receive().unwrap());
        }
    }

    #[test]
    fn no_other_source_is_accepted() {
        assert_eq!(Mode::parse("hardware"), Ok(Mode::Hardware));
        for value in ["", "on", "simulated", "simulated:", "Hardware", "ul9"] {
            assert!(Mode::parse(value).unwrap_err().contains("use hardware"));
        }
    }
}
