use crate::{
    Console,
    console::Split,
    pcm,
    proto::{Fields, FrameError, Message, Value},
};
use std::{
    fmt,
    io::{self, BufReader, ErrorKind, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

pub const LIST_ENTITIES_RESPONSE: u32 = 63;
pub const STATE_RESPONSE: u32 = 64;
pub const COMMAND_REQUEST: u32 = 65;
pub const OBJECT_ID: &str = "announcer";
pub const STEP: u8 = 5;

const FEATURE_VOLUME_SET: u64 = 1 << 2;
const FEATURE_VOLUME_MUTE: u64 = 1 << 3;
const FEATURE_VOLUME_STEP: u64 = 1 << 10;
const STATE_IDLE: u64 = 1;
const COMMAND_MUTE: u64 = 3;
const COMMAND_UNMUTE: u64 = 4;
const COMMAND_VOLUME_UP: u64 = 6;
const COMMAND_VOLUME_DOWN: u64 = 7;
const FIRST_PERCENT: u8 = 50;
const PREFIX: &str = "output";
const COMMANDS: &str =
    "output volume 0-100, output mute on|off|toggle, output measure, output status";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub percent: u8,
    pub muted: bool,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let muted = if self.muted { "on" } else { "off" };
        write!(f, "volume {} %, mute {muted}", self.percent)
    }
}

struct Inner {
    level: Level,
    revision: u64,
    next_id: u64,
    listeners: Vec<(u64, UnixStream)>,
}

type Observer = Box<dyn Fn() + Send + Sync>;

pub struct Output {
    inner: Mutex<Inner>,
    observer: OnceLock<Observer>,
}

impl Default for Output {
    fn default() -> Self {
        Output {
            inner: Mutex::new(Inner {
                level: Level {
                    percent: FIRST_PERCENT,
                    muted: false,
                },
                revision: 0,
                next_id: 0,
                listeners: Vec::new(),
            }),
            observer: OnceLock::new(),
        }
    }
}

impl Output {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(feature = "simulated-peripherals")]
    pub fn observe(&self, observer: impl Fn() + Send + Sync + 'static) -> bool {
        self.observer.set(Box::new(observer)).is_ok()
    }

    pub fn level(&self) -> Level {
        self.lock().level
    }

    pub fn snapshot(&self) -> (u64, Level) {
        let inner = self.lock();
        (inner.revision, inner.level)
    }

    pub fn change(&self, by: &str, change: impl FnOnce(Level) -> Level) -> Level {
        let mut inner = self.lock();
        let mut level = change(inner.level);
        level.percent = level.percent.min(100);
        if level == inner.level {
            return level;
        }
        inner.level = level;
        inner.revision += 1;
        eprintln!("output: {level}, by {by}");
        for (_, waker) in &inner.listeners {
            let _ = (&*waker).write(&[0]);
        }
        drop(inner);
        if let Some(observer) = self.observer.get() {
            observer();
        }
        level
    }

    pub fn set_percent(&self, percent: u8, by: &str) {
        self.change(by, |level| Level { percent, ..level });
    }

    pub fn set_muted(&self, muted: bool, by: &str) {
        self.change(by, |level| Level { muted, ..level });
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
            output: self,
            id,
            wake,
            subscribed: false,
            reported: None,
        })
    }
}

#[derive(Debug, PartialEq)]
enum Refused {
    Volume(f32),
    Command(u64),
    Playback,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Volume(volume) => write!(f, "volume {volume} is not within 0-1"),
            Self::Command(command) => write!(f, "command {command} is not supported"),
            Self::Playback => f.write_str("media and announcements are not supported"),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Request {
    key: u32,
    device: u64,
    command: Option<u64>,
    volume: Option<f32>,
    playback: bool,
}

impl Request {
    fn parse(payload: &[u8]) -> Result<Self, FrameError> {
        let mut request = Request::default();
        let (mut command, mut volume) = (0, 0.0);
        let (mut has_command, mut has_volume) = (false, false);
        let (mut has_media, mut has_announcement) = (false, false);
        for field in Fields::new(payload) {
            match field? {
                (1, Value::Fixed32(key)) => request.key = key,
                (2, Value::Varint(has)) => has_command = has != 0,
                (3, Value::Varint(value)) => command = value,
                (4, Value::Varint(has)) => has_volume = has != 0,
                (5, Value::Fixed32(bits)) => volume = f32::from_bits(bits),
                (6, Value::Varint(has)) => has_media = has != 0,
                (7, Value::Bytes(_)) | (9, Value::Varint(_)) => {}
                (8, Value::Varint(has)) => has_announcement = has != 0,
                (10, Value::Varint(device)) => request.device = device,
                (1..=10, _) => return Err(FrameError::WireType),
                _ => {}
            }
        }
        request.command = has_command.then_some(command);
        request.volume = has_volume.then_some(volume);
        request.playback = has_media || has_announcement;
        Ok(request)
    }

    fn check(&self) -> Result<(), Refused> {
        if self.playback {
            return Err(Refused::Playback);
        }
        if let Some(command) = self.command
            && !matches!(
                command,
                COMMAND_MUTE | COMMAND_UNMUTE | COMMAND_VOLUME_UP | COMMAND_VOLUME_DOWN
            )
        {
            return Err(Refused::Command(command));
        }
        match self.volume {
            Some(volume) if !(0.0..=1.0).contains(&volume) => Err(Refused::Volume(volume)),
            _ => Ok(()),
        }
    }

    fn apply(&self, mut level: Level) -> Level {
        if let Some(volume) = self.volume {
            level.percent = (volume * 100.0).round() as u8;
        }
        match self.command {
            Some(COMMAND_MUTE) => level.muted = true,
            Some(COMMAND_UNMUTE) => level.muted = false,
            Some(COMMAND_VOLUME_UP) => level.percent = (level.percent + STEP).min(100),
            Some(COMMAND_VOLUME_DOWN) => level.percent = level.percent.saturating_sub(STEP),
            _ => {}
        }
        level
    }
}

pub struct Link<'a> {
    output: &'a Output,
    id: u64,
    pub wake: UnixStream,
    subscribed: bool,
    reported: Option<u64>,
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.reported = None;
    }

    pub fn pending(&self) -> Option<(u64, Level)> {
        let (revision, level) = self.output.snapshot();
        (self.subscribed && self.reported != Some(revision)).then_some((revision, level))
    }

    pub fn reported(&mut self, revision: u64) {
        self.reported = Some(revision);
    }

    pub fn receive(&mut self, key: u32, payload: &[u8]) -> io::Result<()> {
        let request = Request::parse(payload).map_err(|e| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("malformed media player command: {e:?}"),
            )
        })?;
        if (request.key, request.device) != (key, 0) {
            eprintln!("output: command for another entity ignored");
            return Ok(());
        }
        match request.check() {
            Ok(()) => {
                self.output.change("the API", |level| request.apply(level));
            }
            Err(refused) => eprintln!("output: refused, {refused}"),
        }
        self.reported = None;
        Ok(())
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.output
            .lock()
            .listeners
            .retain(|(id, _)| *id != self.id);
    }
}

pub fn entity(key: u32) -> Vec<u8> {
    Message::default()
        .string(1, OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Announcer")
        .uint(
            11,
            FEATURE_VOLUME_SET | FEATURE_VOLUME_MUTE | FEATURE_VOLUME_STEP,
        )
        .into_bytes()
}

pub fn state(key: u32, level: Level) -> Vec<u8> {
    Message::default()
        .fixed32(1, key)
        .uint(2, STATE_IDLE)
        .float(3, f32::from(level.percent) / 100.0)
        .bool(4, level.muted)
        .into_bytes()
}

fn command(output: &Arc<Output>, words: &[&str]) {
    let by = "the console";
    match *words {
        ["volume", percent] if let Ok(percent @ 0..=100) = percent.parse() => {
            output.set_percent(percent, by);
        }
        ["mute", "on"] => output.set_muted(true, by),
        ["mute", "off"] => output.set_muted(false, by),
        ["mute", "toggle"] => {
            output.change(by, |level| Level {
                muted: !level.muted,
                ..level
            });
        }
        ["measure"] => match pcm::measure(output) {
            Some(meter) => eprintln!(
                "output: measured {} samples between {} and {}",
                meter.samples, meter.lowest, meter.highest
            ),
            None => eprintln!("output: nothing measured"),
        },
        ["status"] => {}
        _ => {
            eprintln!("output: refused, use {COMMANDS}");
            return;
        }
    }
    eprintln!("output: status {}", output.level());
}

pub fn console(output: Arc<Output>, next: Console) -> Console {
    Box::new(move |input| {
        eprintln!("output: simulated software output, no sound; commands on stdin: {COMMANDS}");
        next(&mut BufReader::new(Split::new(input, PREFIX, |words| {
            command(&output, words);
            true
        })));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        fnv1_hash,
        tests::{KEY, NoiseClient, noise_config, start},
    };
    use std::net::SocketAddr;

    const HELLO: u16 = 1;
    const PING: u16 = 7;
    const PONG: u32 = 8;
    const LIST: u16 = 11;
    const SENSOR: u32 = 16;
    const DONE: u32 = 19;
    const SUBSCRIBE: u16 = 20;
    const UPTIME: u32 = 25;

    fn key() -> u32 {
        fnv1_hash(OBJECT_ID)
    }

    fn level(percent: u8, muted: bool) -> Level {
        Level { percent, muted }
    }

    fn volume(value: f32) -> Vec<u8> {
        Message::default()
            .fixed32(1, key())
            .bool(4, true)
            .float(5, value)
            .into_bytes()
    }

    fn order(command: u64) -> Vec<u8> {
        Message::default()
            .fixed32(1, key())
            .bool(2, true)
            .uint(3, command)
            .into_bytes()
    }

    fn serve() -> (Arc<Output>, SocketAddr) {
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.output = Some(Arc::clone(&output));
        (output, start(config))
    }

    fn connect(addr: SocketAddr) -> NoiseClient {
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO, &[]);
        client.expect(2);
        client
    }

    fn subscribed(addr: SocketAddr, expected: Level) -> NoiseClient {
        let mut client = connect(addr);
        client.send(SUBSCRIBE, &[]);
        let mut kinds = [client.receive().unwrap(), client.receive().unwrap()];
        kinds.sort();
        assert_eq!(kinds[0].0, UPTIME);
        assert_eq!(kinds[1], (STATE_RESPONSE, state(key(), expected)));
        client
    }

    fn sync(client: &mut NoiseClient) {
        client.send(PING, &[]);
        client.expect(PONG);
    }

    #[test]
    fn messages_are_those_of_esphome() {
        assert_eq!(key(), 0x1ddc_4c7a);
        assert_eq!(
            state(0x0403_0201, level(100, true)),
            [0x0d, 1, 2, 3, 4, 0x10, 1, 0x1d, 0, 0, 0x80, 0x3f, 0x20, 1]
        );
        assert_eq!(
            state(0x0403_0201, level(0, false)),
            [0x0d, 1, 2, 3, 4, 0x10, 1]
        );
        let entity = entity(key());
        let fields: Result<Vec<_>, _> = Fields::new(&entity).collect();
        assert_eq!(
            fields.unwrap(),
            [
                (1, Value::Bytes(b"announcer")),
                (2, Value::Fixed32(key())),
                (3, Value::Bytes(b"Announcer")),
                (11, Value::Varint(4 | 8 | 1024)),
            ]
        );
    }

    #[test]
    fn the_player_is_announced_once_and_only_with_an_output() {
        let (_, addr) = serve();
        let mut client = connect(addr);
        client.send(LIST, &[]);
        client.expect(SENSOR);
        assert_eq!(client.expect(LIST_ENTITIES_RESPONSE), entity(key()));
        client.expect(DONE);

        let mut client = connect(start(noise_config()));
        client.send(LIST, &[]);
        client.expect(SENSOR);
        client.expect(DONE);
        client.send(COMMAND_REQUEST as u16, &order(COMMAND_MUTE));
        sync(&mut client);
    }

    #[test]
    fn every_subscriber_gets_every_change() {
        let (output, addr) = serve();
        let mut clients: Vec<_> = (0..3).map(|_| subscribed(addr, level(50, false))).collect();
        let mut silent = connect(addr);
        for (by, payload, expected) in [
            (0, volume(0.3), level(30, false)),
            (1, order(COMMAND_MUTE), level(30, true)),
            (2, volume(0.0), level(0, true)),
            (0, order(COMMAND_VOLUME_UP), level(5, true)),
            (1, order(COMMAND_UNMUTE), level(5, false)),
            (2, volume(1.0), level(100, false)),
            (0, order(COMMAND_VOLUME_DOWN), level(95, false)),
        ] {
            clients[by].send(COMMAND_REQUEST as u16, &payload);
            for client in &mut clients {
                assert_eq!(client.expect(STATE_RESPONSE), state(key(), expected));
            }
            assert_eq!(output.level(), expected);
        }
        output.set_percent(12, "test");
        for client in &mut clients {
            assert_eq!(
                client.expect(STATE_RESPONSE),
                state(key(), level(12, false))
            );
            sync(client);
        }
        sync(&mut silent);
    }

    #[test]
    fn a_new_connection_gets_what_changed_while_it_was_away() {
        let (output, addr) = serve();
        let client = subscribed(addr, level(50, false));
        drop(client);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !output.lock().listeners.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        output.set_muted(true, "test");
        output.set_percent(15, "test");
        let mut client = subscribed(addr, level(15, true));
        client.send(COMMAND_REQUEST as u16, &order(COMMAND_UNMUTE));
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state(key(), level(15, false))
        );
    }

    #[test]
    fn refused_commands_change_nothing_and_the_sender_gets_the_state() {
        let (output, addr) = serve();
        let mut client = subscribed(addr, level(50, false));
        let mut other = subscribed(addr, level(50, false));
        let media = Message::default()
            .fixed32(1, key())
            .bool(4, true)
            .float(5, 0.9)
            .bool(6, true)
            .string(7, "http://media.invalid/a.wav")
            .into_bytes();
        let announcement = Message::default()
            .fixed32(1, key())
            .bool(8, true)
            .into_bytes();
        let mixed = Message::default()
            .fixed32(1, key())
            .bool(2, true)
            .uint(3, COMMAND_MUTE)
            .bool(4, true)
            .float(5, f32::NAN)
            .into_bytes();
        let mut refused = vec![media, announcement, mixed];
        refused.extend([0, 1, 2, 5, 8, 11, 12, 13, 14, u64::MAX].map(order));
        refused.extend(
            [
                f32::NAN,
                -f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                -0.01,
                1.000_001,
                50.0,
            ]
            .map(volume),
        );
        for payload in refused {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(
                client.expect(STATE_RESPONSE),
                state(key(), level(50, false)),
                "{payload:?}"
            );
        }
        assert_eq!(output.level(), level(50, false));
        sync(&mut other);
    }

    #[test]
    fn numbers_at_the_edges() {
        for (value, percent) in [
            (0.0, 0),
            (-0.0, 0),
            (f32::MIN_POSITIVE, 0),
            (f32::from_bits(1), 0),
            (0.004, 0),
            (0.006, 1),
            (0.29, 29),
            (0.994, 99),
            (0.996, 100),
            (1.0, 100),
        ] {
            let request = Request::parse(&volume(value)).unwrap();
            assert_eq!(request.check(), Ok(()));
            assert_eq!(request.apply(level(50, true)), level(percent, true));
        }
        for percent in 0..=100u8 {
            let request = Request::parse(&volume(f32::from(percent) / 100.0)).unwrap();
            assert_eq!(request.apply(level(50, false)).percent, percent);
        }
    }

    #[test]
    fn commands_for_others_are_ignored_and_malformed_ones_close() {
        let (output, addr) = serve();
        let mut client = subscribed(addr, level(50, false));
        let foreign = Message::default().fixed32(1, 1).bool(2, true).uint(3, 3);
        client.send(COMMAND_REQUEST as u16, &foreign.into_bytes());
        let device = Message::default()
            .fixed32(1, key())
            .bool(2, true)
            .uint(3, 3)
            .uint(10, 7);
        client.send(COMMAND_REQUEST as u16, &device.into_bytes());
        sync(&mut client);
        for payload in [&[0x0d, 1][..], &[0x2d, 0, 0], &[0x28, 1], &[0x08, 1]] {
            let mut client = subscribed(addr, level(50, false));
            client.send(COMMAND_REQUEST as u16, payload);
            assert!(client.receive().is_none(), "{payload:?}");
        }
        assert_eq!(output.level(), level(50, false));
        sync(&mut client);
    }

    #[test]
    fn simultaneous_steps_are_all_counted() {
        let output = Arc::new(Output::default());
        output.set_percent(0, "test");
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let output = Arc::clone(&output);
                std::thread::spawn(move || {
                    for _ in 0..5 {
                        output.change("test", |level| Level {
                            percent: level.percent + STEP,
                            ..level
                        });
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(output.level(), level(100, false));
        assert_eq!(output.snapshot().0, 21);
    }

    #[test]
    fn the_console_controls_the_shared_state_and_passes_the_rest_on() {
        let output = Arc::new(Output::default());
        let (sender, rest) = std::sync::mpsc::channel();
        let next: Console = Box::new(move |input| {
            let mut text = String::new();
            input.read_to_string(&mut text).unwrap();
            sender.send(text).unwrap();
        });
        let mut input: &[u8] = b"start\noutput volume 20\noutput volume 101\noutput volume -1\noutput mute toggle\noutput measure\noutput\nstatus\n";
        console(Arc::clone(&output), next)(&mut input);
        assert_eq!(rest.recv().unwrap(), "start\nstatus\n");
        assert_eq!(output.level(), level(20, true));
    }
}
