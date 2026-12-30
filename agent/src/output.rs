#[cfg(feature = "announce-https")]
use crate::session_time::Clock;
#[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
use crate::{Console, console::Split};
use crate::{
    pcm,
    proto::{Fields, FrameError, Message, Value},
};
use std::{
    fmt,
    io::{self, ErrorKind, Write},
    os::unix::net::UnixStream,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::Instant,
};

#[cfg(any(
    test,
    feature = "announce-https",
    feature = "simulated-output",
    not(feature = "speaker-output")
))]
use std::sync::Arc;

pub const LIST_ENTITIES_RESPONSE: u32 = 63;
pub const STATE_RESPONSE: u32 = 64;
pub const COMMAND_REQUEST: u32 = 65;
pub const LIST_PROBLEM_RESPONSE: u32 = 12;
pub const PROBLEM_STATE_RESPONSE: u32 = 21;
pub const LIST_NOTICE_RESPONSE: u32 = 18;
pub const NOTICE_STATE_RESPONSE: u32 = 27;
pub const OBJECT_ID: &str = "announcer";
pub const PROBLEM_OBJECT_ID: &str = "output_problem";
pub const NOTICE_OBJECT_ID: &str = "announcement_notice";
pub const STEP: u8 = 5;

const FEATURE_PAUSE: u64 = 1;
const FEATURE_VOLUME_SET: u64 = 1 << 2;
const FEATURE_VOLUME_MUTE: u64 = 1 << 3;
const FEATURE_PLAY_MEDIA: u64 = 1 << 9;
const FEATURE_VOLUME_STEP: u64 = 1 << 10;
const FEATURE_STOP: u64 = 1 << 12;
const FEATURE_CLEAR_PLAYLIST: u64 = 1 << 13;
const FEATURE_PLAY: u64 = 1 << 14;
const FEATURE_BROWSE_MEDIA: u64 = 1 << 17;
const FEATURE_REPEAT_SET: u64 = 1 << 18;
const FEATURE_MEDIA_ANNOUNCE: u64 = 1 << 20;
const FEATURE_MEDIA_ENQUEUE: u64 = 1 << 21;
const PLAYER_FEATURES: u64 = FEATURE_PAUSE
    | FEATURE_PLAY_MEDIA
    | FEATURE_STOP
    | FEATURE_CLEAR_PLAYLIST
    | FEATURE_PLAY
    | FEATURE_BROWSE_MEDIA
    | FEATURE_REPEAT_SET
    | FEATURE_MEDIA_ANNOUNCE
    | FEATURE_MEDIA_ENQUEUE;
const SOURCE_RATE: u64 = 0;
const PURPOSE_DEFAULT: u64 = 0;
const PURPOSE_ANNOUNCEMENT: u64 = 1;
const PLAYED_FORMAT: pcm::Format = pcm::Format {
    rate: 48_000,
    channels: 1,
};
const STATE_IDLE: u64 = 1;
const STATE_PLAYING: u64 = 2;
const STATE_PAUSED: u64 = 3;
const COMMAND_PLAY: u64 = 0;
const COMMAND_PAUSE: u64 = 1;
const COMMAND_STOP: u64 = 2;
const COMMAND_MUTE: u64 = 3;
const COMMAND_UNMUTE: u64 = 4;
const COMMAND_TOGGLE: u64 = 5;
const COMMAND_VOLUME_UP: u64 = 6;
const COMMAND_VOLUME_DOWN: u64 = 7;
const COMMAND_ENQUEUE: u64 = 8;
const COMMAND_REPEAT_ONE: u64 = 9;
const COMMAND_REPEAT_OFF: u64 = 10;
const COMMAND_CLEAR_PLAYLIST: u64 = 11;
const CATEGORY_DIAGNOSTIC: u64 = 2;
const FIRST_PERCENT: u8 = 50;
#[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
const PREFIX: &str = "output";
#[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    Playing,
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub level: Level,
    pub activity: Activity,
}

#[derive(Clone)]
pub struct Order {
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    pub received: Instant,
    #[cfg(feature = "announce-https")]
    pub clock: Option<Arc<Clock>>,
}

impl Order {
    pub fn now() -> Self {
        Self {
            received: Instant::now(),
            #[cfg(feature = "announce-https")]
            clock: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Play,
    Pause,
    Toggle,
    RepeatOne,
    RepeatOff,
    ClearPlaylist,
}

impl Transport {
    fn of(command: u64) -> Option<Self> {
        Some(match command {
            COMMAND_PLAY => Self::Play,
            COMMAND_PAUSE => Self::Pause,
            COMMAND_TOGGLE => Self::Toggle,
            COMMAND_REPEAT_ONE => Self::RepeatOne,
            COMMAND_REPEAT_OFF => Self::RepeatOff,
            COMMAND_CLEAR_PLAYLIST => Self::ClearPlaylist,
            _ => return None,
        })
    }
}

pub trait Playback: Send + Sync {
    fn announce(&self, url: &str, order: Order) -> Result<(), String>;
    fn play(&self, url: &str, order: Order) -> Result<(), String>;
    fn enqueue(&self, url: &str, order: Order) -> Result<(), String>;
    fn transport(&self, transport: Transport);
    fn stop(&self);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(feature = "announce"), allow(dead_code))]
pub enum Notice {
    #[default]
    None,
    NoHttps,
    #[cfg(feature = "announce-https")]
    Checking,
    NotWav,
}

impl Notice {
    pub fn text(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::NoHttps => "Not played: Home Assistant has no working HTTPS address",
            #[cfg(feature = "announce-https")]
            Self::Checking => {
                "Not played: the HTTPS address of Home Assistant was still being checked, try again"
            }
            Self::NotWav => {
                "Not played: the announcement was not WAV audio, talk to the speaker once and try again"
            }
        }
    }
}

struct Inner {
    level: Level,
    revision: u64,
    activity: Activity,
    reports: u64,
    failed: bool,
    notice: Notice,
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
                activity: Activity::Idle,
                reports: 0,
                failed: false,
                notice: Notice::None,
                next_id: 0,
                listeners: Vec::new(),
            }),
            observer: OnceLock::new(),
        }
    }
}

impl Inner {
    fn report(&mut self) {
        self.reports += 1;
        self.wake();
    }

    fn wake(&self) {
        for (_, waker) in &self.listeners {
            let _ = (&*waker).write(&[0]);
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

    #[cfg(feature = "speaker-output")]
    pub fn failed(&self) -> bool {
        self.lock().failed
    }

    pub fn level(&self) -> Level {
        self.lock().level
    }

    #[cfg(any(test, feature = "simulated-peripherals"))]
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
        inner.report();
        drop(inner);
        if let Some(observer) = self.observer.get() {
            observer();
        }
        level
    }

    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn set_percent(&self, percent: u8, by: &str) {
        self.change(by, |level| Level { percent, ..level });
    }

    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn set_muted(&self, muted: bool, by: &str) {
        self.change(by, |level| Level { muted, ..level });
    }

    #[cfg(feature = "announce")]
    pub fn set_activity(&self, activity: Activity) {
        let mut inner = self.lock();
        if inner.activity != activity {
            inner.activity = activity;
            inner.report();
        }
    }

    #[cfg(any(test, feature = "announce"))]
    pub fn fail(&self) {
        let mut inner = self.lock();
        if !inner.failed {
            inner.failed = true;
            inner.wake();
            drop(inner);
            if let Some(observer) = self.observer.get() {
                observer();
            }
        }
    }

    #[cfg(feature = "announce")]
    pub fn set_notice(&self, notice: Notice) {
        let mut inner = self.lock();
        if inner.notice != notice {
            inner.notice = notice;
            inner.wake();
        }
    }

    #[cfg(all(test, feature = "announce"))]
    pub fn notice(&self) -> Notice {
        self.lock().notice
    }

    #[cfg(all(test, feature = "announce"))]
    pub fn playing(&self) -> bool {
        self.activity() == Activity::Playing
    }

    #[cfg(any(feature = "announce-https", all(test, feature = "announce")))]
    pub fn activity(&self) -> Activity {
        self.lock().activity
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
            #[cfg(feature = "announce-https")]
            clock: None,
            subscribed: false,
            reported: None,
            problem_reported: None,
            notice_reported: None,
        })
    }
}

#[derive(Debug, PartialEq)]
enum Refused {
    Volume(f32),
    Command(u64),
    Playback,
    Mixed,
    Url,
    Player(String),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Volume(volume) => write!(f, "volume {volume} is not within 0-1"),
            Self::Command(command) => write!(f, "command {command} is not supported"),
            Self::Playback => f.write_str("media and announcements are not supported"),
            Self::Mixed => f.write_str("media comes alone in its command"),
            Self::Url => f.write_str("the media address is not text"),
            Self::Player(reason) => f.write_str(reason),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Request {
    key: u32,
    device: u64,
    command: Option<u64>,
    volume: Option<f32>,
    media: Option<Vec<u8>>,
    announcement: Option<bool>,
}

impl Request {
    fn parse(payload: &[u8]) -> Result<Self, FrameError> {
        let mut request = Request::default();
        let (mut command, mut volume) = (0, 0.0);
        let (mut has_command, mut has_volume) = (false, false);
        let (mut has_media, mut has_announcement) = (false, false);
        let (mut media, mut announcement) = (Vec::new(), false);
        for field in Fields::new(payload) {
            match field? {
                (1, Value::Fixed32(key)) => request.key = key,
                (2, Value::Varint(has)) => has_command = has != 0,
                (3, Value::Varint(value)) => command = value,
                (4, Value::Varint(has)) => has_volume = has != 0,
                (5, Value::Fixed32(bits)) => volume = f32::from_bits(bits),
                (6, Value::Varint(has)) => has_media = has != 0,
                (7, Value::Bytes(url)) => media = url.to_vec(),
                (8, Value::Varint(has)) => has_announcement = has != 0,
                (9, Value::Varint(value)) => announcement = value != 0,
                (10, Value::Varint(device)) => request.device = device,
                (1..=10, _) => return Err(FrameError::WireType),
                _ => {}
            }
        }
        request.command = has_command.then_some(command);
        request.volume = has_volume.then_some(volume);
        request.media = has_media.then_some(media);
        request.announcement = has_announcement.then_some(announcement);
        Ok(request)
    }

    fn enqueues(&self) -> bool {
        self.command == Some(COMMAND_ENQUEUE) && self.media.is_some()
    }

    fn transport(&self) -> Option<Transport> {
        self.command.and_then(Transport::of)
    }

    fn check(&self, plays: bool) -> Result<(), Refused> {
        let stops = plays && self.command == Some(COMMAND_STOP);
        let enqueues = plays && self.enqueues();
        match (&self.media, self.announcement) {
            (None, None) => {}
            _ if !plays => return Err(Refused::Playback),
            (None, Some(_)) if stops => {}
            (Some(_), _) if (self.command.is_none() || enqueues) && self.volume.is_none() => {}
            _ => return Err(Refused::Mixed),
        }
        if let Some(command) = self.command
            && !stops
            && !enqueues
            && !(plays && self.transport().is_some())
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

#[cfg(feature = "announce-https")]
pub fn commanded_url(key: u32, payload: &[u8]) -> Option<String> {
    let request = Request::parse(payload).ok()?;
    let ours = (request.key, request.device) == (key, 0);
    String::from_utf8(request.media.filter(|_| ours)?).ok()
}

pub struct Link<'a> {
    output: &'a Output,
    id: u64,
    pub wake: UnixStream,
    #[cfg(feature = "announce-https")]
    pub clock: Option<Arc<Clock>>,
    subscribed: bool,
    reported: Option<u64>,
    problem_reported: Option<bool>,
    notice_reported: Option<Notice>,
}

impl Link<'_> {
    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.reported = None;
        self.problem_reported = None;
        self.notice_reported = None;
    }

    pub fn pending_notice(&self) -> Option<Notice> {
        let notice = self.output.lock().notice;
        (self.subscribed && self.notice_reported != Some(notice)).then_some(notice)
    }

    pub fn notice_reported(&mut self, notice: Notice) {
        self.notice_reported = Some(notice);
    }

    pub fn pending_problem(&self) -> Option<bool> {
        let failed = self.output.lock().failed;
        (self.subscribed && self.problem_reported != Some(failed)).then_some(failed)
    }

    pub fn problem_reported(&mut self, failed: bool) {
        self.problem_reported = Some(failed);
    }

    pub fn pending(&self) -> Option<(u64, Report)> {
        let inner = self.output.lock();
        let report = Report {
            level: inner.level,
            activity: inner.activity,
        };
        (self.subscribed && self.reported != Some(inner.reports)).then_some((inner.reports, report))
    }

    pub fn reported(&mut self, reports: u64) {
        self.reported = Some(reports);
    }

    pub fn receive(
        &mut self,
        key: u32,
        payload: &[u8],
        player: Option<&dyn Playback>,
    ) -> io::Result<()> {
        let order = Order {
            #[cfg(feature = "announce-https")]
            clock: self.clock.clone(),
            ..Order::now()
        };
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
        if let Err(refused) = self.perform(&request, player, order) {
            eprintln!("output: refused, {refused}");
        }
        self.reported = None;
        Ok(())
    }

    fn perform(
        &self,
        request: &Request,
        player: Option<&dyn Playback>,
        order: Order,
    ) -> Result<(), Refused> {
        request.check(player.is_some())?;
        if let (Some(player), Some(url)) = (player, &request.media) {
            let url = std::str::from_utf8(url).map_err(|_| Refused::Url)?;
            let started = if request.announcement == Some(true) {
                player.announce(url, order)
            } else if request.enqueues() {
                player.enqueue(url, order)
            } else {
                player.play(url, order)
            };
            return started.map_err(Refused::Player);
        }
        if let Some(player) = player {
            if request.command == Some(COMMAND_STOP) {
                player.stop();
            }
            if let Some(transport) = request.transport() {
                player.transport(transport);
            }
        }
        self.output.change("the API", |level| request.apply(level));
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

pub fn entity(key: u32, plays: bool) -> Vec<u8> {
    let mut features = FEATURE_VOLUME_SET | FEATURE_VOLUME_MUTE | FEATURE_VOLUME_STEP;
    let mut message = Message::default()
        .string(1, OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Announcer");
    if plays {
        features |= PLAYER_FEATURES;
        message = message.bool(8, true);
        for (purpose, rate) in [
            (PURPOSE_DEFAULT, PLAYED_FORMAT.rate.into()),
            (PURPOSE_ANNOUNCEMENT, SOURCE_RATE),
        ] {
            let format = Message::default()
                .string(1, "wav")
                .uint(2, rate)
                .uint(3, PLAYED_FORMAT.channels.into())
                .uint(4, purpose)
                .uint(5, pcm::SAMPLE_BYTES as u64);
            message = message.bytes(9, &format.into_bytes());
        }
    }
    message.uint(11, features).into_bytes()
}

pub fn state(key: u32, Report { level, activity }: Report) -> Vec<u8> {
    let state = match activity {
        Activity::Idle => STATE_IDLE,
        Activity::Playing => STATE_PLAYING,
        Activity::Paused => STATE_PAUSED,
    };
    Message::default()
        .fixed32(1, key)
        .uint(2, state)
        .float(3, f32::from(level.percent) / 100.0)
        .bool(4, level.muted)
        .into_bytes()
}

pub fn problem_entity(key: u32) -> Vec<u8> {
    Message::default()
        .string(1, PROBLEM_OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Output problem")
        .string(5, "problem")
        .uint(9, CATEGORY_DIAGNOSTIC)
        .into_bytes()
}

pub fn notice_entity(key: u32) -> Vec<u8> {
    Message::default()
        .string(1, NOTICE_OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Announcement notice")
        .uint(7, CATEGORY_DIAGNOSTIC)
        .into_bytes()
}

pub fn notice_state(key: u32, notice: Notice) -> Vec<u8> {
    Message::default()
        .fixed32(1, key)
        .string(2, notice.text())
        .into_bytes()
}

pub fn problem_state(key: u32, failed: bool) -> Vec<u8> {
    Message::default()
        .fixed32(1, key)
        .bool(2, failed)
        .into_bytes()
}

#[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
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

#[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
pub fn console(output: Arc<Output>, next: Console) -> Console {
    use std::io::BufReader;
    Box::new(move |input| {
        eprintln!("output: simulated software output, no sound; commands on stdin: {COMMANDS}");
        next(&mut BufReader::new(Split::new(input, PREFIX, |words| {
            command(&output, words);
            true
        })));
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        api::{
            fnv1_hash,
            tests::{KEY, NoiseClient, noise_config, start, start_counted, wait_for_free_slots},
        },
        voice::Voice,
    };
    #[cfg(feature = "announce")]
    use std::sync::atomic::AtomicBool;
    use std::{net::SocketAddr, sync::atomic::AtomicUsize};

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

    fn state(key: u32, level: Level) -> Vec<u8> {
        super::state(
            key,
            Report {
                level,
                activity: Activity::Idle,
            },
        )
    }

    fn state_of(level: Level, activity: Activity) -> Vec<u8> {
        super::state(key(), Report { level, activity })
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

    fn serve_player() -> (Arc<Output>, SocketAddr, Arc<AtomicUsize>) {
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::new(Calls::default()));
        let (addr, clients) = start_counted(config);
        (output, addr, clients)
    }

    fn problem(failed: bool) -> (u32, Vec<u8>) {
        let state = problem_state(fnv1_hash(PROBLEM_OBJECT_ID), failed);
        (PROBLEM_STATE_RESPONSE, state)
    }

    fn subscribed_player(addr: SocketAddr, failed: bool) -> NoiseClient {
        subscribed_device(addr, failed, false)
    }

    fn subscribed_device(addr: SocketAddr, failed: bool, voice: bool) -> NoiseClient {
        let mut client = connect(addr);
        client.send(SUBSCRIBE, &[]);
        client.expect(UPTIME);
        assert_eq!(client.receive().unwrap(), problem(failed));
        if voice {
            assert_eq!(
                client.expect(NOTICE_STATE_RESPONSE),
                notice_state(fnv1_hash(NOTICE_OBJECT_ID), Notice::None)
            );
        }
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state(key(), level(50, false))
        );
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
        let entity = entity(key(), false);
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
        assert_eq!(client.expect(LIST_ENTITIES_RESPONSE), entity(key(), false));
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
            assert_eq!(request.check(false), Ok(()));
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

    #[cfg(any(feature = "simulated-output", not(feature = "speaker-output")))]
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

    #[derive(Default)]
    struct Calls(Mutex<Vec<String>>);

    impl Calls {
        fn record(&self, kind: &str, url: &str) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("{kind} {url}"));
            if url.ends_with("busy") {
                return Err("busy".into());
            }
            Ok(())
        }
    }

    impl Playback for Calls {
        fn announce(&self, url: &str, _: Order) -> Result<(), String> {
            self.record("announce", url)
        }

        fn play(&self, url: &str, _: Order) -> Result<(), String> {
            self.record("play", url)
        }

        fn enqueue(&self, url: &str, _: Order) -> Result<(), String> {
            self.record("enqueue", url)
        }

        fn transport(&self, transport: Transport) {
            self.0
                .lock()
                .unwrap()
                .push(format!("transport {transport:?}"));
        }

        fn stop(&self) {
            self.0.lock().unwrap().push("stop".into());
        }
    }

    fn media(url: &[u8], announcement: bool) -> Message {
        Message::default()
            .fixed32(1, key())
            .bool(6, true)
            .bytes(7, url)
            .bool(8, announcement)
            .bool(9, announcement)
    }

    fn plain(url: &[u8]) -> Message {
        Message::default()
            .fixed32(1, key())
            .bool(6, true)
            .bytes(7, url)
    }

    #[test]
    fn a_player_adds_playing_to_the_entity() {
        assert_eq!(key(), 0x1ddc_4c7a);
        let flags = |payload: &[u8]| {
            Fields::new(payload)
                .filter_map(|field| match field.unwrap() {
                    (11, Value::Varint(flags)) => Some(flags),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(flags(&entity(key(), false)), [0x40c]);
        assert_eq!(flags(&entity(key(), true)), [0x36_760d]);
        let formats: Vec<_> = Fields::new(&entity(key(), true))
            .filter_map(|field| match field.unwrap() {
                (9, Value::Bytes(format)) => Some(format.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(
            formats,
            [
                b"\x0a\x03wav\x10\x80\xf7\x02\x18\x01\x28\x02".to_vec(),
                b"\x0a\x03wav\x18\x01\x20\x01\x28\x02".to_vec(),
            ]
        );
    }

    #[test]
    fn the_problem_messages_are_those_of_esphome() {
        assert_eq!(problem_state(0x0403_0201, false), [0x0d, 1, 2, 3, 4]);
        assert_eq!(
            problem_state(0x0403_0201, true),
            [0x0d, 1, 2, 3, 4, 0x10, 1]
        );
        let entity = problem_entity(0x0403_0201);
        let fields: Result<Vec<_>, _> = Fields::new(&entity).collect();
        assert_eq!(
            fields.unwrap(),
            [
                (1, Value::Bytes(b"output_problem")),
                (2, Value::Fixed32(0x0403_0201)),
                (3, Value::Bytes(b"Output problem")),
                (5, Value::Bytes(b"problem")),
                (9, Value::Varint(2)),
            ]
        );
    }

    #[test]
    fn the_problem_is_listed_once_next_to_a_player() {
        let (_, addr, _) = serve_player();
        let mut client = connect(addr);
        client.send(LIST, &[]);
        client.expect(SENSOR);
        assert_eq!(client.expect(LIST_ENTITIES_RESPONSE), entity(key(), true));
        assert_eq!(
            client.expect(LIST_PROBLEM_RESPONSE),
            problem_entity(fnv1_hash(PROBLEM_OBJECT_ID))
        );
        client.expect(DONE);
    }

    #[test]
    fn only_a_voice_satellite_with_a_player_has_the_announcement_notice() {
        for (voice, plays) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut config = noise_config();
            config.output = Some(Arc::new(Output::default()));
            if plays {
                config.player = Some(Arc::new(Calls::default()));
            }
            if voice {
                config.enable_voice(Arc::new(Voice::synthetic())).unwrap();
            }
            let mut client = connect(start(config));
            let listed = notice_entity(fnv1_hash(NOTICE_OBJECT_ID));
            let reported = notice_state(fnv1_hash(NOTICE_OBJECT_ID), Notice::None);
            for (request, last, notice) in [
                (LIST, DONE, (LIST_NOTICE_RESPONSE, listed)),
                (SUBSCRIBE, STATE_RESPONSE, (NOTICE_STATE_RESPONSE, reported)),
            ] {
                client.send(request, &[]);
                let messages = std::iter::from_fn(|| client.receive().filter(|m| m.0 != last));
                let count = messages.filter(|message| *message == notice).count();
                assert_eq!(count, usize::from(voice && plays));
            }
        }
    }

    #[test]
    fn an_output_without_a_player_never_reports_a_problem() {
        let (output, addr) = serve();
        let mut client = subscribed(addr, level(50, false));
        output.fail();
        sync(&mut client);
        output.set_percent(20, "test");
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state(key(), level(20, false))
        );
        sync(&mut client);
        let mut client = subscribed(addr, level(20, false));
        sync(&mut client);
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn the_panel_is_woken_once_even_if_the_volume_does_not_change() {
        let output = Output::default();
        let before = output.snapshot();
        let (sender, receiver) = std::sync::mpsc::channel();
        assert!(output.observe(move || sender.send(()).unwrap()));
        output.fail();
        output.fail();
        assert_eq!(receiver.try_recv(), Ok(()));
        assert!(receiver.try_recv().is_err());
        assert_eq!(output.snapshot(), before);
    }

    #[test]
    fn a_failure_reaches_every_subscriber_once_and_stays() {
        let (output, addr, slots) = serve_player();
        let mut clients: Vec<_> = (0..3).map(|_| subscribed_player(addr, false)).collect();
        let mut silent = connect(addr);
        output.fail();
        for client in &mut clients {
            assert_eq!(client.receive().unwrap(), problem(true));
        }
        output.fail();
        for client in clients.iter_mut().chain([&mut silent]) {
            sync(client);
        }
        output.set_percent(20, "test");
        for client in &mut clients {
            assert_eq!(
                client.expect(STATE_RESPONSE),
                state(key(), level(20, false))
            );
            sync(client);
        }
        output.set_percent(50, "test");
        drop((clients, silent));
        wait_for_free_slots(&slots);
        let mut client = subscribed_player(addr, true);
        client.send(SUBSCRIBE, &[]);
        client.expect(UPTIME);
        assert_eq!(client.receive().unwrap(), problem(true));
        client.expect(STATE_RESPONSE);
        sync(&mut client);
    }

    #[test]
    fn announcements_and_stop_reach_the_player() {
        let calls = Arc::new(Calls::default());
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::clone(&calls) as Arc<dyn Playback>);
        let mut client = subscribed_player(start(config), false);
        let idle = state(key(), level(50, false));
        let encoded_by_aioesphomeapi = [
            13, 122, 76, 220, 29, 48, 1, 58, 36, 104, 116, 116, 112, 58, 47, 47, 49, 50, 55, 46,
            48, 46, 48, 46, 49, 58, 56, 49, 50, 51, 47, 97, 110, 110, 111, 117, 110, 99, 101, 47,
            120, 46, 119, 97, 118, 64, 1, 72, 1,
        ];
        for payload in [
            encoded_by_aioesphomeapi.to_vec(),
            [13, 122, 76, 220, 29, 16, 1, 24, 2].to_vec(),
            media(b"busy", true).into_bytes(),
            media(b"music", false).into_bytes(),
            plain(b"plain").into_bytes(),
            plain(b"plain-busy").into_bytes(),
            media(b"\xff", true).into_bytes(),
            plain(b"\xff").into_bytes(),
            media(b"loud", true)
                .bool(4, true)
                .float(5, 1.0)
                .into_bytes(),
            media(b"mixed", true).bool(2, true).uint(3, 2).into_bytes(),
            plain(b"loud").bool(4, true).float(5, 1.0).into_bytes(),
            plain(b"mixed").bool(2, true).uint(3, 3).into_bytes(),
            media(b"mixed", false).bool(2, true).uint(3, 2).into_bytes(),
            Message::default()
                .fixed32(1, key())
                .bool(8, true)
                .bool(9, false)
                .into_bytes(),
        ] {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{payload:?}");
        }
        assert_eq!(
            *calls.0.lock().unwrap(),
            [
                "announce http://127.0.0.1:8123/announce/x.wav",
                "stop",
                "announce busy",
                "play music",
                "play plain",
                "play plain-busy",
            ]
        );
        assert_eq!(output.level(), level(50, false));
    }

    const TURN_ON: u64 = 12;
    const TURN_OFF: u64 = 13;

    fn serve_calls() -> (Arc<Output>, Arc<Calls>, NoiseClient) {
        let calls = Arc::new(Calls::default());
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::clone(&calls) as Arc<dyn Playback>);
        let client = subscribed_player(start(config), false);
        (output, calls, client)
    }

    fn with_command(message: Message, command: u64) -> Vec<u8> {
        message.bool(2, true).uint(3, command).into_bytes()
    }

    fn recorded(calls: &Calls) -> Vec<String> {
        calls.0.lock().unwrap().clone()
    }

    #[test]
    fn transport_commands_reach_the_player_as_the_right_transport() {
        let (output, calls, mut client) = serve_calls();
        let idle = state(key(), level(50, false));
        for command in [
            0,
            COMMAND_PAUSE,
            COMMAND_TOGGLE,
            COMMAND_REPEAT_ONE,
            COMMAND_REPEAT_OFF,
            COMMAND_CLEAR_PLAYLIST,
        ] {
            client.send(COMMAND_REQUEST as u16, &order(command));
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{command}");
        }
        assert_eq!(
            recorded(&calls),
            [
                "transport Play",
                "transport Pause",
                "transport Toggle",
                "transport RepeatOne",
                "transport RepeatOff",
                "transport ClearPlaylist",
            ]
        );
        assert_eq!(output.level(), level(50, false));
        for (command, transport) in [
            (COMMAND_PLAY, Transport::Play),
            (COMMAND_PAUSE, Transport::Pause),
            (COMMAND_TOGGLE, Transport::Toggle),
            (COMMAND_REPEAT_ONE, Transport::RepeatOne),
            (COMMAND_REPEAT_OFF, Transport::RepeatOff),
            (COMMAND_CLEAR_PLAYLIST, Transport::ClearPlaylist),
        ] {
            assert_eq!(Transport::of(command), Some(transport));
        }
        for command in [COMMAND_STOP, COMMAND_MUTE, COMMAND_ENQUEUE, TURN_ON, 14] {
            assert_eq!(Transport::of(command), None);
        }
    }

    #[test]
    fn a_url_with_the_enqueue_command_is_queued_and_not_played() {
        let (_, calls, mut client) = serve_calls();
        let idle = state(key(), level(50, false));
        for payload in [
            with_command(plain(b"first"), COMMAND_ENQUEUE),
            with_command(plain(b"second-busy"), COMMAND_ENQUEUE),
            plain(b"third").into_bytes(),
        ] {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(client.expect(STATE_RESPONSE), idle);
        }
        assert_eq!(
            recorded(&calls),
            ["enqueue first", "enqueue second-busy", "play third"]
        );
    }

    #[test]
    fn enqueue_without_a_url_and_enqueue_with_more_is_refused() {
        let (output, calls, mut client) = serve_calls();
        let idle = state(key(), level(50, false));
        let refused = [
            order(COMMAND_ENQUEUE),
            with_command(
                Message::default().fixed32(1, key()).bool(6, false),
                COMMAND_ENQUEUE,
            ),
            with_command(plain(b"loud"), COMMAND_ENQUEUE)
                .into_iter()
                .chain(Message::default().bool(4, true).float(5, 1.0).into_bytes())
                .collect(),
        ];
        for payload in refused {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{payload:?}");
        }
        assert_eq!(recorded(&calls), Vec::<String>::new());
        assert_eq!(output.level(), level(50, false));
        let request = Request::parse(&order(COMMAND_ENQUEUE)).unwrap();
        assert_eq!(request.check(true), Err(Refused::Command(COMMAND_ENQUEUE)));
    }

    #[test]
    fn turning_on_off_and_unknown_numbers_are_refused() {
        let (output, calls, mut client) = serve_calls();
        let idle = state(key(), level(50, false));
        for command in [TURN_ON, TURN_OFF, 14, 15, 255, u64::MAX] {
            client.send(COMMAND_REQUEST as u16, &order(command));
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{command}");
            let request = Request::parse(&order(command)).unwrap();
            assert_eq!(request.check(true), Err(Refused::Command(command)));
        }
        assert_eq!(recorded(&calls), Vec::<String>::new());
        assert_eq!(output.level(), level(50, false));
    }

    #[test]
    fn a_url_with_another_command_or_with_a_volume_is_refused() {
        let (output, calls, mut client) = serve_calls();
        let idle = state(key(), level(50, false));
        let loud = || Message::default().bool(4, true).float(5, 0.8).into_bytes();
        let mut refused = Vec::new();
        for command in [
            COMMAND_PLAY,
            COMMAND_PAUSE,
            COMMAND_STOP,
            COMMAND_MUTE,
            COMMAND_UNMUTE,
            COMMAND_TOGGLE,
            COMMAND_VOLUME_UP,
            COMMAND_VOLUME_DOWN,
            COMMAND_REPEAT_ONE,
            COMMAND_REPEAT_OFF,
            COMMAND_CLEAR_PLAYLIST,
            TURN_ON,
        ] {
            refused.push(with_command(plain(b"url"), command));
            refused.push(with_command(media(b"url", true), command));
        }
        let enqueue = with_command(plain(b"url"), COMMAND_ENQUEUE);
        refused.push([enqueue.clone(), loud()].concat());
        refused.push([plain(b"url").into_bytes(), loud()].concat());
        refused.push([media(b"url", true).into_bytes(), loud()].concat());
        for payload in refused {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{payload:?}");
        }
        assert_eq!(recorded(&calls), Vec::<String>::new());
        assert_eq!(output.level(), level(50, false));
    }

    #[test]
    fn a_volume_with_a_transport_command_applies_both() {
        let (output, calls, mut client) = serve_calls();
        let payload = with_command(
            Message::default()
                .fixed32(1, key())
                .bool(4, true)
                .float(5, 0.8),
            COMMAND_PAUSE,
        );
        client.send(COMMAND_REQUEST as u16, &payload);
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state(key(), level(80, false))
        );
        assert_eq!(recorded(&calls), ["transport Pause"]);
        assert_eq!(output.level(), level(80, false));
    }

    #[test]
    fn every_transport_is_refused_without_a_player() {
        let (output, addr) = serve();
        let mut client = subscribed(addr, level(50, false));
        let idle = state(key(), level(50, false));
        for command in [
            COMMAND_PLAY,
            COMMAND_PAUSE,
            COMMAND_STOP,
            COMMAND_TOGGLE,
            COMMAND_ENQUEUE,
            COMMAND_REPEAT_ONE,
            COMMAND_REPEAT_OFF,
            COMMAND_CLEAR_PLAYLIST,
        ] {
            let request = Request::parse(&order(command)).unwrap();
            assert_eq!(request.check(false), Err(Refused::Command(command)));
            client.send(COMMAND_REQUEST as u16, &order(command));
            assert_eq!(client.expect(STATE_RESPONSE), idle, "{command}");
        }
        assert_eq!(output.level(), level(50, false));
        let enqueue = with_command(plain(b"url"), COMMAND_ENQUEUE);
        assert_eq!(
            Request::parse(&enqueue).unwrap().check(false),
            Err(Refused::Playback)
        );
        client.send(COMMAND_REQUEST as u16, &enqueue);
        assert_eq!(client.expect(STATE_RESPONSE), idle);
        sync(&mut client);
    }

    #[test]
    fn the_three_activities_are_encoded_as_idle_playing_and_paused() {
        let encoded = |activity| {
            let message = state_of(level(50, false), activity);
            Fields::new(&message)
                .filter_map(|field| match field.unwrap() {
                    (2, Value::Varint(value)) => Some(value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(encoded(Activity::Idle), [1]);
        assert_eq!(encoded(Activity::Playing), [2]);
        assert_eq!(encoded(Activity::Paused), [3]);
        assert_eq!(
            state_of(level(0, false), Activity::Paused),
            [
                0x0d,
                key().to_le_bytes()[0],
                key().to_le_bytes()[1],
                key().to_le_bytes()[2],
                key().to_le_bytes()[3],
                0x10,
                3
            ]
        );
        assert_eq!(
            Report {
                level: level(1, false),
                activity: Activity::default()
            }
            .activity,
            Activity::Idle
        );
    }

    #[cfg(feature = "announce")]
    #[test]
    fn volume_and_mute_work_during_media_and_do_not_reach_the_player() {
        let (output, calls, mut client) = serve_calls();
        output.set_activity(Activity::Playing);
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state_of(level(50, false), Activity::Playing)
        );
        for (payload, expected) in [
            (volume(0.3), level(30, false)),
            (order(COMMAND_MUTE), level(30, true)),
            (order(COMMAND_VOLUME_UP), level(35, true)),
            (order(COMMAND_UNMUTE), level(35, false)),
            (order(COMMAND_VOLUME_DOWN), level(30, false)),
        ] {
            client.send(COMMAND_REQUEST as u16, &payload);
            assert_eq!(
                client.expect(STATE_RESPONSE),
                state_of(expected, Activity::Playing)
            );
            assert_eq!(output.level(), expected);
        }
        output.set_activity(Activity::Paused);
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state_of(level(30, false), Activity::Paused)
        );
        client.send(COMMAND_REQUEST as u16, &order(COMMAND_MUTE));
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state_of(level(30, true), Activity::Paused)
        );
        assert_eq!(recorded(&calls), Vec::<String>::new());
    }

    #[cfg(feature = "announce")]
    #[test]
    fn playing_is_reported_and_survives_a_reconnect() {
        let (output, addr) = serve();
        let mut client = subscribed(addr, level(50, false));
        let playing = |level| state_of(level, Activity::Playing);
        output.set_activity(Activity::Playing);
        assert_eq!(client.expect(STATE_RESPONSE), playing(level(50, false)));
        output.set_activity(Activity::Playing);
        output.set_percent(20, "test");
        assert_eq!(client.expect(STATE_RESPONSE), playing(level(20, false)));
        assert_eq!(output.snapshot().0, 1);
        drop(client);
        let mut client = connect(addr);
        client.send(SUBSCRIBE, &[]);
        let first = [client.receive().unwrap(), client.receive().unwrap()];
        assert!(first.contains(&(STATE_RESPONSE, playing(level(20, false)))));
        output.set_activity(Activity::Idle);
        assert_eq!(
            client.expect(STATE_RESPONSE),
            state(key(), level(20, false))
        );
    }

    #[cfg(all(feature = "announce", opendot_aloop))]
    pub(crate) fn set_live(client: &mut NoiseClient, percent: u8, muted: bool) {
        let request = Message::default()
            .fixed32(1, key())
            .bool(2, true)
            .uint(3, if muted { COMMAND_MUTE } else { COMMAND_UNMUTE })
            .bool(4, true)
            .float(5, f32::from(percent) / 100.0)
            .into_bytes();
        client.send(COMMAND_REQUEST as u16, &request);
        assert_eq!(
            client.expect(STATE_RESPONSE),
            super::state(
                key(),
                Report {
                    level: level(percent, muted),
                    activity: Activity::Playing,
                }
            )
        );
    }

    #[cfg(feature = "announce")]
    fn expect_notice(client: &mut NoiseClient, value: &str) {
        let expected = crate::proto::Message::default()
            .fixed32(1, fnv1_hash("voice_notice"))
            .string(2, value)
            .into_bytes();
        assert_eq!(client.expect(27), expected);
    }

    #[cfg(feature = "announce")]
    pub(crate) fn play_clip(
        addr: SocketAddr,
        source: SocketAddr,
        voice_handoff: bool,
        on_playing: impl FnOnce(&mut NoiseClient),
    ) -> NoiseClient {
        let mut client = subscribed_device(addr, false, voice_handoff);
        if voice_handoff {
            expect_notice(&mut client, "none");
        }

        let full = level(100, false);
        let idle = state(key(), full);
        let playing = super::state(
            key(),
            Report {
                level: full,
                activity: Activity::Playing,
            },
        );
        client.send(COMMAND_REQUEST as u16, &volume(1.0));
        assert_eq!(client.expect(STATE_RESPONSE), idle);

        let url = format!("http://{source}/announce/x.wav");
        let command = if voice_handoff {
            media(url.as_bytes(), true)
        } else {
            plain(url.as_bytes())
        }
        .into_bytes();
        client.send(COMMAND_REQUEST as u16, &command);
        let mut reported = client.expect(STATE_RESPONSE);
        if reported == idle {
            reported = client.expect(STATE_RESPONSE);
        }
        assert_eq!(reported, playing);
        on_playing(&mut client);
        while reported == playing {
            reported = client.expect(STATE_RESPONSE);
        }
        assert_eq!(reported, idle);
        if voice_handoff {
            expect_notice(
                &mut client,
                "The last request was cancelled, check its result",
            );
            expect_notice(&mut client, "none");
        }
        client
    }

    #[cfg(feature = "announce")]
    pub(crate) fn encrypted_playback(
        sink: crate::announce::Device,
        pcm: &[u8],
        on_playing: impl FnOnce(&mut NoiseClient),
    ) {
        use crate::{
            api::tests::start_once,
            http_source::tests::{origin, serve},
            wav::tests::header,
        };
        use std::time::Duration;

        let size = u32::try_from(pcm.len()).unwrap();
        let mut wav = header(PLAYED_FORMAT.rate, PLAYED_FORMAT.channels, Some(size));
        wav.extend_from_slice(pcm);
        let source = serve(move |mut stream| {
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            stream.write_all(&wav).unwrap();
        });
        let output = Arc::new(Output::default());
        let sources = vec![origin(source.addr)];
        let player =
            crate::player_with_sink(sources, Vec::new(), sink, Arc::clone(&output), None, true)
                .unwrap();
        let mut config = noise_config();
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::clone(&player) as Arc<dyn Playback>);
        let (addr, server) = start_once(config);
        let mut client = play_clip(addr, source.addr, false, on_playing);
        let full = level(100, false);
        assert_eq!(output.level(), full);

        player.close();
        assert!(player.wait_closed(Instant::now() + Duration::from_secs(5)));
        sync(&mut client);
        let request = source.handle.join().unwrap().unwrap();
        assert!(request.starts_with("GET /announce/x.wav HTTP/1.1\r\n"));
        drop(client);
        server.join().unwrap();
        assert_eq!(Arc::strong_count(&player), 1);
    }

    #[cfg(feature = "announce")]
    #[derive(Default)]
    struct Played {
        formats: Vec<pcm::Format>,
        bytes: Vec<u8>,
        drains: usize,
        discards: usize,
    }

    #[cfg(feature = "announce")]
    struct FakeSink(Arc<Mutex<Played>>, Option<std::sync::mpsc::Receiver<()>>);

    #[cfg(feature = "announce")]
    impl pcm::Sink for FakeSink {
        fn begin(&mut self, format: pcm::Format) {
            self.0.lock().unwrap().formats.push(format);
        }

        fn write(&mut self, pcm: &[u8], _: &AtomicBool) -> bool {
            self.0.lock().unwrap().bytes.extend_from_slice(pcm);
            true
        }

        fn drain(&mut self, _: &AtomicBool) -> bool {
            if let Some(release) = self.1.take() {
                release
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            }
            self.0.lock().unwrap().drains += 1;
            true
        }

        fn discard(&mut self) {
            self.0.lock().unwrap().discards += 1;
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn an_encrypted_play_command_reaches_the_dl2_output_at_full_level() {
        use crate::{dl2, pcm::Sink};
        use std::f64::consts::TAU;

        let tone = |frame: usize, rate: u32| {
            20_000.0 * (TAU * 1_000.0 * frame as f64 / f64::from(rate)).sin()
        };
        let source: Vec<u8> = (0..48_000)
            .flat_map(|frame| (tone(frame, 48_000).round() as i16).to_le_bytes())
            .collect();
        let played = Arc::new(Mutex::new(Played::default()));
        let (release, gate) = std::sync::mpsc::channel();
        let sink = FakeSink(Arc::clone(&played), Some(gate));
        encrypted_playback(Box::new(sink), &source, |_| release.send(()).unwrap());

        let expected = Arc::new(Mutex::new(Played::default()));
        let sink = FakeSink(Arc::clone(&expected), None);
        let mut direct = dl2::Dl2::new(sink, Arc::new(Output::default()));
        let cancel = AtomicBool::new(false);
        direct.begin(PLAYED_FORMAT);
        assert!(direct.write(&source, &cancel) && direct.drain(&cancel));

        let played = played.lock().unwrap();
        assert_eq!(played.formats, [dl2::FORMAT]);
        assert_eq!((played.drains, played.discards), (1, 0));
        assert_eq!(played.bytes.len(), 4 * source.len());
        assert!(played.bytes == expected.lock().unwrap().bytes);
        for (frame, bytes) in played.bytes.as_chunks::<4>().0.iter().enumerate() {
            let [left, right] = [[bytes[0], bytes[1]], [bytes[2], bytes[3]]];
            assert_eq!(left, right);
            if (1_000..95_000).contains(&frame) {
                let sample = f64::from(i16::from_le_bytes(left));
                let wanted = tone(frame, 96_000);
                assert!(
                    (sample - wanted).abs() <= 20.0,
                    "{frame}: {sample} {wanted}"
                );
            }
        }
    }
}
