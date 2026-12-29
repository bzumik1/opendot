use crate::timers::{MAX_RINGING, MAX_TIMERS, clean_name, valid_id};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const VERSION: u64 = 1;
pub const MAX_BYTES: usize = 32 * 1024;
const MAX_DEPTH: usize = 4;
const MAX_BOOT: usize = 64;
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const PLAUSIBLE_MS: u64 = 1_767_225_600_000;
const PAUSE: Duration = Duration::from_secs(1);
const FLUSH: Duration = Duration::from_secs(1);
pub const MAX_WAITING: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub id: String,
    pub name: String,
    pub total_seconds: u32,
    pub remaining_ms: u64,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rang {
    pub id: String,
    pub name: String,
    pub left_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub timers: Vec<Saved>,
    pub ringing: Vec<Rang>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub boot: String,
    pub clock_ms: u64,
    pub wall_ms: Option<u64>,
}

impl Stamp {
    fn boot() -> &'static str {
        static BOOT: OnceLock<String> = OnceLock::new();
        BOOT.get_or_init(|| {
            let boot = fs::read_to_string(BOOT_ID).unwrap_or_default();
            let boot = boot.trim();
            if valid_boot(boot) {
                boot.to_string()
            } else {
                String::new()
            }
        })
    }

    pub fn now() -> Self {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut time) };
        let clock_ms = if read == 0 {
            u64::try_from(time.tv_sec).unwrap_or(0) * 1000
                + u64::try_from(time.tv_nsec).unwrap_or(0) / 1_000_000
        } else {
            0
        };
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|wall| u64::try_from(wall.as_millis()).ok())
            .filter(|wall| *wall >= PLAUSIBLE_MS);
        Self {
            boot: Self::boot().to_string(),
            clock_ms,
            wall_ms,
        }
    }

    pub fn since(&self, saved: &Self) -> Option<Duration> {
        if !saved.boot.is_empty()
            && saved.boot == self.boot
            && let Some(elapsed) = self.clock_ms.checked_sub(saved.clock_ms)
        {
            return Some(Duration::from_millis(elapsed));
        }
        self.wall_ms?
            .checked_sub(saved.wall_ms?)
            .map(Duration::from_millis)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Age {
    pub elapsed: Option<Duration>,
    pub at: Instant,
}

impl Age {
    pub(crate) fn of(saved: &Stamp) -> Self {
        Self {
            elapsed: Stamp::now().since(saved),
            at: Instant::now(),
        }
    }
}

fn valid_boot(boot: &str) -> bool {
    boot.len() <= MAX_BOOT && boot.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(crate) fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub(crate) fn header(version: u64, stamp: &Stamp) -> String {
    let wall = stamp
        .wall_ms
        .map_or_else(|| "null".into(), |wall| wall.to_string());
    let mut out = format!("{{\"version\":{version},\"boot\":");
    quote(&mut out, &stamp.boot);
    out.push_str(&format!(
        ",\"clock_ms\":{},\"wall_ms\":{wall}",
        stamp.clock_ms
    ));
    out
}

pub fn encode(stamp: &Stamp, snapshot: &Snapshot) -> String {
    let mut out = header(VERSION, stamp);
    out.push_str(",\"timers\":[");
    for (index, timer) in snapshot.timers.iter().enumerate() {
        out.push_str(if index == 0 { "{\"id\":" } else { ",{\"id\":" });
        quote(&mut out, &timer.id);
        out.push_str(",\"name\":");
        quote(&mut out, &timer.name);
        out.push_str(&format!(
            ",\"total_seconds\":{},\"remaining_ms\":{},\"active\":{}}}",
            timer.total_seconds, timer.remaining_ms, timer.active
        ));
    }
    out.push_str("],\"ringing\":[");
    for (index, ringing) in snapshot.ringing.iter().enumerate() {
        out.push_str(if index == 0 { "{\"id\":" } else { ",{\"id\":" });
        quote(&mut out, &ringing.id);
        out.push_str(",\"name\":");
        quote(&mut out, &ringing.name);
        out.push_str(&format!(",\"left_ms\":{}}}", ringing.left_ms));
    }
    out.push_str("]}\n");
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(u64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

const SYNTAX: &str = "it is not valid JSON of this format";

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\n', '\r']).len();
    }

    fn accept(&mut self, token: &str) -> bool {
        self.space();
        let found = self.rest().starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn expect(&mut self, token: &str) -> Result<(), &'static str> {
        self.accept(token).then_some(()).ok_or(SYNTAX)
    }

    fn value(&mut self, depth: usize) -> Result<Json, &'static str> {
        if depth > MAX_DEPTH {
            return Err("it is nested too deeply");
        }
        if self.accept("null") {
            return Ok(Json::Null);
        }
        if self.accept("true") {
            return Ok(Json::Bool(true));
        }
        if self.accept("false") {
            return Ok(Json::Bool(false));
        }
        if self.accept("[") {
            let mut list = Vec::new();
            if self.accept("]") {
                return Ok(Json::List(list));
            }
            loop {
                list.push(self.value(depth + 1)?);
                if self.accept("]") {
                    return Ok(Json::List(list));
                }
                self.expect(",")?;
            }
        }
        if self.accept("{") {
            let mut fields: Vec<(String, Json)> = Vec::new();
            if self.accept("}") {
                return Ok(Json::Object(fields));
            }
            loop {
                self.space();
                let key = self.string()?;
                if fields.iter().any(|(known, _)| *known == key) {
                    return Err("a key is repeated");
                }
                self.expect(":")?;
                let value = self.value(depth + 1)?;
                fields.push((key, value));
                if self.accept("}") {
                    return Ok(Json::Object(fields));
                }
                self.expect(",")?;
            }
        }
        if self.rest().starts_with('"') {
            return self.string().map(Json::Text);
        }
        self.number()
    }

    fn number(&mut self) -> Result<Json, &'static str> {
        let rest = self.rest();
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let text = &rest[..digits];
        if text.is_empty() || (digits > 1 && text.starts_with('0')) {
            return Err(SYNTAX);
        }
        let number = text.parse().map_err(|_| "a number is out of range")?;
        self.at += digits;
        Ok(Json::Number(number))
    }

    fn unit(&mut self) -> Result<u32, &'static str> {
        let digits = self.rest().get(..4).ok_or(SYNTAX)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SYNTAX);
        }
        let unit = u32::from_str_radix(digits, 16).map_err(|_| SYNTAX)?;
        self.at += 4;
        Ok(unit)
    }

    fn escape(&mut self) -> Result<char, &'static str> {
        let kind = self.rest().chars().next().ok_or(SYNTAX)?;
        self.at += kind.len_utf8();
        Ok(match kind {
            '"' | '\\' | '/' => kind,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let high = self.unit()?;
                let code = if (0xd800..0xdc00).contains(&high) {
                    if !self.rest().starts_with("\\u") {
                        return Err(SYNTAX);
                    }
                    self.at += 2;
                    let low = self.unit()?;
                    if !(0xdc00..0xe000).contains(&low) {
                        return Err(SYNTAX);
                    }
                    0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                } else {
                    high
                };
                char::from_u32(code).ok_or(SYNTAX)?
            }
            _ => return Err(SYNTAX),
        })
    }

    fn string(&mut self) -> Result<String, &'static str> {
        if !self.rest().starts_with('"') {
            return Err(SYNTAX);
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.rest().chars().next().ok_or(SYNTAX)?;
            self.at += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => out.push(self.escape()?),
                c if c < ' ' => return Err(SYNTAX),
                c => out.push(c),
            }
        }
    }
}

pub(crate) fn fields<const N: usize>(
    json: Json,
    names: [&str; N],
) -> Result<[Json; N], &'static str> {
    let Json::Object(fields) = json else {
        return Err("an object is missing");
    };
    if fields.len() != N {
        return Err("the fields do not match this version");
    }
    let mut found = [const { Json::Null }; N];
    for (name, value) in fields {
        let index = names
            .iter()
            .position(|known| *known == name)
            .ok_or("the fields do not match this version")?;
        found[index] = value;
    }
    Ok(found)
}

pub(crate) fn number(json: &Json) -> Result<u64, &'static str> {
    match json {
        Json::Number(number) => Ok(*number),
        _ => Err("a number is missing"),
    }
}

pub(crate) fn text(json: Json) -> Result<String, &'static str> {
    match json {
        Json::Text(text) => Ok(text),
        _ => Err("a text is missing"),
    }
}

pub(crate) fn list(json: Json, limit: usize) -> Result<Vec<Json>, &'static str> {
    match json {
        Json::List(list) if list.len() <= limit => Ok(list),
        Json::List(_) => Err("a list is too long"),
        _ => Err("a list is missing"),
    }
}

pub(crate) fn identifier(json: Json, seen: &mut Vec<String>) -> Result<String, &'static str> {
    let id = text(json)?;
    if !valid_id(&id) {
        return Err("an identifier is not valid");
    }
    if seen.contains(&id) {
        return Err("an identifier is repeated");
    }
    seen.push(id.clone());
    Ok(id)
}

pub(crate) fn label(json: Json) -> Result<String, &'static str> {
    let name = text(json)?;
    if clean_name(&name) != name {
        return Err("a name is not valid");
    }
    Ok(name)
}

pub(crate) fn parse(bytes: &[u8], max: usize, version: u64) -> Result<Json, &'static str> {
    if bytes.len() > max {
        return Err("it is too large");
    }
    let text_of = std::str::from_utf8(bytes).map_err(|_| "it is not UTF-8")?;
    let mut parser = Parser {
        text: text_of,
        at: 0,
    };
    let json = parser.value(0)?;
    parser.space();
    if !parser.rest().is_empty() {
        return Err(SYNTAX);
    }
    if let Json::Object(fields) = &json
        && let Some((_, found)) = fields.iter().find(|(name, _)| name == "version")
        && *found != Json::Number(version)
    {
        return Err("its version is not known");
    }
    Ok(json)
}

pub(crate) fn stamp_of(boot: Json, clock_ms: &Json, wall_ms: Json) -> Result<Stamp, &'static str> {
    let boot = text(boot)?;
    if !valid_boot(&boot) {
        return Err("the boot identifier is not valid");
    }
    Ok(Stamp {
        boot,
        clock_ms: number(clock_ms)?,
        wall_ms: match wall_ms {
            Json::Null => None,
            wall => Some(number(&wall)?).filter(|wall| *wall >= PLAUSIBLE_MS),
        },
    })
}

pub fn decode(bytes: &[u8]) -> Result<(Stamp, Snapshot), &'static str> {
    let json = parse(bytes, MAX_BYTES, VERSION)?;
    let [_, boot, clock_ms, wall_ms, timers, ringing] = fields(
        json,
        [
            "version", "boot", "clock_ms", "wall_ms", "timers", "ringing",
        ],
    )?;
    let stamp = stamp_of(boot, &clock_ms, wall_ms)?;
    let mut seen = Vec::new();
    let mut snapshot = Snapshot::default();
    for timer in list(timers, MAX_TIMERS)? {
        let [id, name, total, remaining, active] = fields(
            timer,
            ["id", "name", "total_seconds", "remaining_ms", "active"],
        )?;
        let total_seconds =
            u32::try_from(number(&total)?).map_err(|_| "a duration is out of range")?;
        let remaining_ms = number(&remaining)?;
        if remaining_ms > u64::from(total_seconds) * 1000 {
            return Err("a timer has more time left than its duration");
        }
        let Json::Bool(active) = active else {
            return Err("a timer has no state");
        };
        snapshot.timers.push(Saved {
            id: identifier(id, &mut seen)?,
            name: label(name)?,
            total_seconds,
            remaining_ms,
            active,
        });
    }
    for ringing in list(ringing, MAX_RINGING)? {
        let [id, name, left] = fields(ringing, ["id", "name", "left_ms"])?;
        snapshot.ringing.push(Rang {
            id: identifier(id, &mut seen)?,
            name: label(name)?,
            left_ms: number(&left)?,
        });
    }
    Ok((stamp, snapshot))
}

fn read(path: &Path, max: usize) -> Result<Option<Vec<u8>>, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("it is not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(Some(bytes))
}

fn directory(path: &Path) -> Option<&Path> {
    path.parent().map(|parent| {
        if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        }
    })
}

fn scratch(directory: &Path, name: &OsStr) -> PathBuf {
    let mut fresh = OsString::from(".");
    fresh.push(name);
    fresh.push(".new");
    directory.join(fresh)
}

fn places(path: &Path) -> Option<[PathBuf; 2]> {
    let (parent, name) = (directory(path)?, path.file_name()?);
    let parent = parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf());
    Some([parent.join(name), scratch(&parent, name)])
}

pub fn collide(one: &Path, other: &Path) -> bool {
    let (Some(one), Some(other)) = (places(one), places(other)) else {
        return one == other;
    };
    one.iter().any(|place| other.contains(place))
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (Some(directory), Some(name)) = (directory(path), path.file_name()) else {
        return Err(io::Error::from(ErrorKind::InvalidInput));
    };
    let fresh = scratch(directory, name);
    match fs::remove_file(&fresh) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&fresh)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&fresh, path)?;
    File::open(directory)?.sync_all()
}

pub type Done = Box<dyn FnOnce(bool) + Send>;

#[derive(Debug, Clone, Copy)]
pub struct Words {
    pub thread: &'static str,
    pub saved_again: &'static str,
    pub cannot_save: &'static str,
    pub kept_only: &'static str,
    pub late: &'static str,
}

#[derive(Default)]
struct Slot {
    next: Option<String>,
    tag: u64,
    waiting: Vec<Done>,
    unanswered: usize,
    durable: u64,
    writing: bool,
    failing: bool,
    closed: bool,
}

#[derive(Default)]
struct Desk {
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, path: &Path, words: Words, pause: Duration) {
        let mut slot = self.lock();
        loop {
            if let Some(text) = slot.next.take() {
                let tag = slot.tag;
                let waiting = std::mem::take(&mut slot.waiting);
                slot.writing = true;
                drop(slot);
                let written = write(path, text.as_bytes());
                slot = self.lock();
                let failed = std::mem::replace(&mut slot.failing, written.is_err());
                if written.is_ok() {
                    slot.durable = slot.durable.max(tag);
                }
                slot.unanswered -= waiting.len();
                drop(slot);
                let saved = written.is_ok();
                match written {
                    Ok(()) if failed => eprintln!("{}", words.saved_again),
                    Err(e) if !failed => {
                        eprintln!("{}, {e}; {}", words.cannot_save, words.kept_only);
                    }
                    _ => {}
                }
                for done in waiting {
                    done(saved);
                }
                self.lock().writing = false;
                self.changed.notify_all();
                slot = self
                    .changed
                    .wait_timeout_while(self.lock(), pause, |slot| !slot.closed)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            } else if slot.closed {
                return;
            } else {
                slot = self
                    .changed
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

pub struct Keeper {
    path: PathBuf,
    words: Words,
    desk: Arc<Desk>,
}

impl Keeper {
    pub fn open(path: PathBuf, words: Words, pause: Duration) -> Result<Self, String> {
        if path.file_name().is_none() {
            return Err("the state needs a file name".into());
        }
        Stamp::boot();
        let desk = Arc::new(Desk::default());
        let (writer, target) = (Arc::clone(&desk), path.clone());
        thread::Builder::new()
            .name(words.thread.into())
            .spawn(move || writer.run(&target, words, pause))
            .map_err(|e| format!("cannot start the state thread: {e}"))?;
        Ok(Self { path, words, desk })
    }

    pub fn read(&self, max: usize) -> Result<Option<Vec<u8>>, String> {
        #[cfg(test)]
        thread::sleep(tests::READ_TAKES.get());
        read(&self.path, max)
    }

    pub fn put(&self, text: String, tag: u64) {
        let mut slot = self.desk.lock();
        slot.next = Some(text);
        slot.tag = tag;
        drop(slot);
        self.desk.changed.notify_all();
    }

    pub fn put_then(&self, text: String, tag: u64, done: Option<Done>) -> Result<(), Option<Done>> {
        let mut slot = self.desk.lock();
        if slot.durable >= tag {
            return Err(done);
        }
        slot.next = Some(text);
        slot.tag = tag;
        if let Some(done) = done {
            slot.waiting.push(done);
            slot.unanswered += 1;
        }
        drop(slot);
        self.desk.changed.notify_all();
        Ok(())
    }

    pub fn full(&self) -> bool {
        self.desk.lock().unanswered >= MAX_WAITING
    }

    pub fn failing(&self) -> bool {
        self.desk.lock().failing
    }

    pub fn close(&self, deadline: Instant) -> bool {
        let mut slot = self.desk.lock();
        slot.closed = true;
        self.desk.changed.notify_all();
        let limit = deadline
            .saturating_duration_since(Instant::now())
            .min(FLUSH);
        let (slot, _) = self
            .desk
            .changed
            .wait_timeout_while(slot, limit, |slot| slot.next.is_some() || slot.writing)
            .unwrap_or_else(PoisonError::into_inner);
        let late = slot.next.is_some() || slot.writing;
        let written = !late && !slot.failing;
        drop(slot);
        if late {
            eprintln!("{}", self.words.late);
        }
        written
    }
}

const WORDS: Words = Words {
    thread: "timer-state",
    saved_again: "timers: the state is saved again",
    cannot_save: "timers: cannot save the state",
    kept_only: "the timers stay in memory and do not survive a restart",
    late: "timers: the last state could not be saved in time",
};

pub struct Store {
    keeper: Keeper,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        if path.file_name().is_none() {
            return Err("--timers needs memory or a file".into());
        }
        Keeper::open(path, WORDS, PAUSE).map(|keeper| Self { keeper })
    }

    pub fn load(&self) -> Option<(Snapshot, Age)> {
        let decoded = match self.keeper.read(MAX_BYTES) {
            Ok(None) => return None,
            Ok(Some(bytes)) => decode(&bytes).map_err(str::to_string),
            Err(reason) => Err(reason),
        };
        match decoded {
            Ok((stamp, snapshot)) => Some((snapshot, Age::of(&stamp))),
            Err(reason) => {
                eprintln!("timers: the saved state is ignored, {reason}");
                None
            }
        }
    }

    pub fn put(&self, snapshot: &Snapshot) {
        self.keeper.put(encode(&Stamp::now(), snapshot), 0);
    }

    pub fn refresh(&self, snapshot: &Snapshot) {
        if !self.keeper.failing() {
            self.put(snapshot);
        }
    }

    pub fn close(&self, deadline: Instant) -> bool {
        self.keeper.close(deadline)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::timers::{Book, Parts, RING_LIMIT, Timers, tests as timers_tests};
    use std::{
        cell::Cell,
        os::unix::fs::{PermissionsExt, symlink},
        sync::atomic::{AtomicU32, Ordering},
    };

    thread_local! {
        pub(crate) static READ_TAKES: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    pub(crate) struct Directory(pub(crate) PathBuf);

    impl Directory {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "opendot-timers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn file(&self) -> PathBuf {
            self.0.join("timers.json")
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn stamp() -> Stamp {
        Stamp {
            boot: "0a1b-2c".into(),
            clock_ms: 5000,
            wall_ms: Some(PLAUSIBLE_MS + 7),
        }
    }

    fn saved(id: &str, name: &str) -> Saved {
        Saved {
            id: id.into(),
            name: name.into(),
            total_seconds: 300,
            remaining_ms: 299_500,
            active: true,
        }
    }

    fn sample() -> Snapshot {
        Snapshot {
            timers: vec![
                saved("a", "Čaj \"zelený\" \\ 🍵"),
                Saved {
                    active: false,
                    ..saved("b", "")
                },
            ],
            ringing: vec![Rang {
                id: "c".into(),
                name: "pizza".into(),
                left_ms: 1,
            }],
        }
    }

    const PLAIN: &str = r#"{"version":1,"boot":"","clock_ms":0,"wall_ms":null,"timers":[{"id":"a","name":"","total_seconds":2,"remaining_ms":2000,"active":true}],"ringing":[]}"#;

    #[test]
    fn the_documented_text_is_what_is_written_and_read() {
        let (stamp, snapshot) = decode(PLAIN.as_bytes()).unwrap();
        assert_eq!(encode(&stamp, &snapshot).trim_end(), PLAIN);
        let text = encode(&self::stamp(), &sample());
        assert_eq!(decode(text.as_bytes()), Ok((self::stamp(), sample())));
        let spaced = PLAIN.replace(',', " ,\n ").replace(':', " : ");
        assert_eq!(decode(spaced.as_bytes()), Ok((stamp, snapshot)));
    }

    #[test]
    fn anything_else_is_refused() {
        let changed = [
            ("\"version\":1", "\"version\":2"),
            ("\"version\":1,", ""),
            ("\"version\":1,", "\"version\":1,\"version\":1,"),
            ("\"ringing\":[]", "\"ringing\":[],\"more\":1"),
            ("\"ringing\"", "\"ranging\""),
            ("\"boot\":\"\"", "\"boot\":\"../x\""),
            ("\"clock_ms\":0", "\"clock_ms\":-1"),
            ("\"clock_ms\":0", "\"clock_ms\":1.5"),
            ("\"clock_ms\":0", "\"clock_ms\":00"),
            ("\"clock_ms\":0", "\"clock_ms\":18446744073709551616"),
            ("\"wall_ms\":null", "\"wall_ms\":\"now\""),
            ("\"id\":\"a\"", "\"id\":\"\""),
            ("\"id\":\"a\"", "\"id\":\"\\u0007\""),
            ("\"name\":\"\"", "\"name\":\"\\u000a\""),
            ("\"name\":\"\"", "\"name\":\"\\ud800\""),
            ("\"name\":\"\"", "\"name\":\"\\q\""),
            ("\"total_seconds\":2", "\"total_seconds\":4294967296"),
            ("\"remaining_ms\":2000", "\"remaining_ms\":2001"),
            ("\"active\":true", "\"active\":1"),
            ("\"active\":true", "\"active\":[[[[[]]]]]"),
            (
                "\"ringing\":[]",
                "\"ringing\":[{\"id\":\"a\",\"name\":\"\",\"left_ms\":1}]",
            ),
        ];
        for (from, to) in changed {
            assert!(PLAIN.contains(from));
            let text = PLAIN.replacen(from, to, 1);
            assert!(decode(text.as_bytes()).is_err(), "{text}");
        }
        assert!(decode(b"").is_err());
        assert!(decode(&[0xff]).is_err());
        assert!(decode(format!("{PLAIN}x").as_bytes()).is_err());
        assert!(decode("[".repeat(MAX_BYTES).as_bytes()).is_err());
        assert!(decode(format!("{PLAIN}{}", " ".repeat(MAX_BYTES)).as_bytes()).is_err());
        for end in 0..PLAIN.len() {
            assert!(decode(&PLAIN.as_bytes()[..end]).is_err());
        }
        let text = encode(&stamp(), &sample()).into_bytes();
        for index in 0..text.len() {
            for byte in [0, b'"', b'\\', b'9', b'{', 0xc3] {
                let mut broken = text.clone();
                broken[index] = byte;
                let _ = decode(&broken);
            }
        }
        let many = Snapshot {
            timers: (0..=MAX_TIMERS)
                .map(|n| saved(&n.to_string(), ""))
                .collect(),
            ringing: Vec::new(),
        };
        assert!(decode(encode(&stamp(), &many).as_bytes()).is_err());
    }

    #[test]
    fn the_largest_state_fits() {
        for name in ["\"", "\\", "\u{10ffff}"] {
            let name = name.repeat(crate::timers::MAX_NAME_CHARS);
            let id = |n: usize| format!("{}{n:02}", "\"".repeat(62));
            let stamp = Stamp {
                boot: "a".repeat(MAX_BOOT),
                clock_ms: u64::MAX,
                wall_ms: Some(u64::MAX),
            };
            let snapshot = Snapshot {
                timers: (0..MAX_TIMERS)
                    .map(|n| Saved {
                        total_seconds: u32::MAX,
                        remaining_ms: u64::from(u32::MAX) * 1000,
                        active: false,
                        ..saved(&id(n), &name)
                    })
                    .collect(),
                ringing: (0..MAX_RINGING)
                    .map(|n| Rang {
                        id: id(MAX_TIMERS + n),
                        name: name.clone(),
                        left_ms: RING_LIMIT.as_millis() as u64,
                    })
                    .collect(),
            };
            let text = encode(&stamp, &snapshot);
            assert!(text.len() <= MAX_BYTES, "{}", text.len());
            assert_eq!(decode(text.as_bytes()), Ok((stamp, snapshot)));
        }
    }

    #[test]
    fn the_time_away_comes_from_the_best_clock_there_is() {
        let ms = Duration::from_millis;
        let then = stamp();
        let same_boot = Stamp {
            clock_ms: 8000,
            wall_ms: Some(PLAUSIBLE_MS + 900_000),
            ..stamp()
        };
        assert_eq!(same_boot.since(&then), Some(ms(3000)));
        let other_boot = Stamp {
            boot: "ff".into(),
            ..same_boot.clone()
        };
        assert_eq!(other_boot.since(&then), Some(ms(899_993)));
        let no_wall = Stamp {
            wall_ms: None,
            ..other_boot.clone()
        };
        assert_eq!(no_wall.since(&then), None);
        let earlier = Stamp {
            wall_ms: Some(PLAUSIBLE_MS),
            ..other_boot
        };
        assert_eq!(earlier.since(&then), None);
        let unknown = Stamp {
            boot: String::new(),
            wall_ms: None,
            ..same_boot
        };
        assert_eq!(unknown.since(&unknown), None);
        let (first, second) = (Stamp::now(), Stamp::now());
        assert!(second.since(&first).unwrap() < Duration::from_secs(5));
    }

    #[test]
    fn a_state_is_written_whole_private_and_read_back() {
        let directory = Directory::new();
        let store = Store::open(directory.file()).unwrap();
        assert!(store.load().is_none());
        for _ in 0..50 {
            store.put(&Snapshot::default());
        }
        store.put(&sample());
        store.close(soon());
        let mode = fs::metadata(directory.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
        let (snapshot, age) = Store::open(directory.file()).unwrap().load().unwrap();
        assert_eq!(snapshot, sample());
        assert!(age.elapsed.unwrap() < Duration::from_secs(5));
    }

    #[test]
    fn a_link_a_directory_and_a_damaged_file_are_ignored() {
        let directory = Directory::new();
        let real = directory.0.join("real");
        fs::write(&real, PLAIN).unwrap();
        symlink(&real, directory.file()).unwrap();
        let store = Store::open(directory.file()).unwrap();
        assert!(store.load().is_none());
        store.put(&sample());
        store.close(soon());
        assert_eq!(fs::read_to_string(&real).unwrap(), PLAIN);
        assert_eq!(store.load().unwrap().0, sample());
        fs::write(directory.file(), "{").unwrap();
        assert!(store.load().is_none());
        fs::remove_file(directory.file()).unwrap();
        fs::create_dir(directory.file()).unwrap();
        assert!(store.load().is_none());
        assert!(Store::open(PathBuf::from("/")).is_err());
    }

    fn timers(path: PathBuf) -> Arc<Timers> {
        Timers::start(Parts {
            chimer: None,
            busy: Box::new(|| false),
            store: Some(Store::open(path).unwrap()),
            limit: RING_LIMIT,
        })
        .unwrap()
    }

    fn started(timers: &Timers, id: &str, seconds: u64) {
        let payload = timers_tests::message(0, id, "tea", seconds, seconds, true);
        timers.receive(crate::timers::decode(&payload).unwrap().unwrap());
    }

    #[test]
    fn timers_go_on_after_a_restart() {
        let directory = Directory::new();
        let first = timers(directory.file());
        started(&first, "a", 600);
        started(&first, "b", 700);
        first.close();
        assert!(first.wait_closed(soon()));
        let second = timers(directory.file());
        assert!(second.describe().starts_with("2 running, 0 paused"));
        second.close();
        assert!(second.wait_closed(soon()));
        let (_, kept) = decode(&fs::read(directory.file()).unwrap()).unwrap();
        assert!(kept.timers[0].remaining_ms > 590_000);
        let book = Book::restore(RING_LIMIT, kept, Duration::ZERO, Instant::now());
        assert_eq!(book.counts(), (2, 0, 0));
    }

    #[test]
    fn a_slow_read_does_not_bring_the_end_forward() {
        let directory = Directory::new();
        let ends = || {
            let (stamp, kept) = decode(&fs::read(directory.file()).unwrap()).unwrap();
            stamp.clock_ms + kept.timers[0].remaining_ms
        };
        let first = timers(directory.file());
        started(&first, "a", 600);
        first.close();
        assert!(first.wait_closed(soon()));
        let before = ends();
        READ_TAKES.set(Duration::from_secs(1));
        let second = timers(directory.file());
        READ_TAKES.set(Duration::ZERO);
        second.close();
        assert!(second.wait_closed(soon()));
        assert!(ends().abs_diff(before) < 100, "{} {before}", ends());
    }

    #[test]
    fn writes_keep_a_distance_and_the_last_state_is_written_at_the_close() {
        let directory = Directory::new();
        let store = Store::open(directory.file()).unwrap();
        store.put(&Snapshot::default());
        timers_tests::wait("the first write", || directory.file().exists());
        store.put(&sample());
        std::thread::sleep(PAUSE / 4);
        assert_eq!(store.load().unwrap().0, Snapshot::default());
        store.close(soon());
        assert_eq!(store.load().unwrap().0, sample());
    }

    #[test]
    fn a_refresh_does_not_retry_a_place_that_failed() {
        let directory = Directory::new();
        let place = directory.0.join("later");
        let store = Store::open(place.join("timers.json")).unwrap();
        store.put(&sample());
        timers_tests::wait("the failure", || store.keeper.desk.lock().failing);
        fs::create_dir(&place).unwrap();
        store.refresh(&sample());
        assert!(store.keeper.desk.lock().next.is_none());
        store.put(&sample());
        store.close(soon());
        assert_eq!(store.load().unwrap().0, sample());
    }

    #[test]
    fn timers_run_in_memory_when_nothing_can_be_written() {
        let directory = Directory::new();
        let timers = timers(directory.0.join("absent").join("timers.json"));
        timers.gate(true);
        started(&timers, "a", 600);
        started(&timers, "b", 0);
        timers_tests::wait("the end", || timers.describe().contains("1 ringing"));
        timers.close();
        assert!(!timers.wait_closed(soon()));
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
    }
}
