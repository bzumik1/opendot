pub mod actions;

use crate::{
    timer_state::{
        Json, Keeper, Stamp, Words, header, label, list, number, parse, quote, stamp_of,
    },
    timers::{clean_name, valid_id},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};

pub const VERSION: u64 = 1;
pub const MAX_BYTES: usize = 64 * 1024;
pub const MAX_ALARMS: usize = 32;
pub const MAX_RECORDS: usize = 48;
pub const MAX_RINGING: usize = 32;
pub const SERVED: usize = 8;
pub const HORIZON: i64 = 604_800;
pub const EARLIEST: i64 = 1_767_225_600;
pub const LIMIT: Duration = Duration::from_secs(600);
const LATEST: i64 = i32::MAX as i64;
const SLACK: Duration = Duration::from_secs(2);
const WORDS: Words = Words {
    thread: "alarm-state",
    saved_again: "alarms: the state is saved again",
    cannot_save: "alarms: cannot save the state",
    kept_only: "the alarms stay in memory and do not survive a restart",
    late: "alarms: the last state could not be saved in time",
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Set {
        id: String,
        due: i64,
        now: i64,
        name: String,
    },
    Clear {
        id: String,
        now: i64,
    },
    Time {
        now: i64,
    },
}

impl Call {
    fn now(&self) -> i64 {
        match self {
            Self::Set { now, .. } | Self::Clear { now, .. } | Self::Time { now } => *now,
        }
    }

    pub fn clears(&self) -> bool {
        matches!(self, Self::Clear { .. })
    }

    pub fn verb(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Clear { .. } => "clear",
            Self::Time { .. } => "time",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ticked {
    pub rang: usize,
    pub dropped: usize,
    pub expired: usize,
}

#[derive(Debug, Clone, Copy)]
struct Armed {
    due: i64,
    at: Instant,
    noted: Instant,
}

#[derive(Debug, Clone)]
struct Record {
    id: String,
    name: String,
    armed: Option<Armed>,
    served: VecDeque<i64>,
}

impl Record {
    fn serve(&mut self, due: i64) {
        self.served.retain(|served| *served != due);
        self.served.push_back(due);
        if self.served.len() > SERVED {
            self.served.pop_front();
        }
    }
}

#[derive(Debug, Clone)]
struct Ringing {
    id: String,
    name: String,
    due: i64,
    since: Instant,
    until: Instant,
}

pub struct Book {
    limit: Duration,
    records: Vec<Record>,
    ringing: Vec<Ringing>,
    revision: u64,
}

impl Book {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            records: Vec::new(),
            ringing: Vec::new(),
            revision: 1,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn counts(&self) -> (usize, usize) {
        let armed = self.records.iter().filter(|r| r.armed.is_some()).count();
        (armed, self.ringing.len())
    }

    pub fn is_ringing(&self) -> bool {
        !self.ringing.is_empty()
    }

    pub fn ringing_since(&self) -> Option<Instant> {
        self.ringing.iter().map(|ringing| ringing.since).min()
    }

    pub fn next(&self) -> Option<Instant> {
        let armed = self.records.iter().filter_map(|r| r.armed.map(|a| a.at));
        armed
            .chain(self.ringing.iter().map(|ringing| ringing.until))
            .min()
    }

    fn ring(&mut self, id: String, name: String, due: i64, now: Instant, span: Duration) {
        if self.ringing.len() >= MAX_RINGING {
            self.ringing.remove(0);
            eprintln!("alarms: more than {MAX_RINGING} ring, the oldest is no longer listed");
        }
        self.ringing.push(Ringing {
            id,
            name,
            due,
            since: now,
            until: now + span,
        });
    }

    fn come(&mut self, index: usize, now: Instant, late: Duration) -> bool {
        let record = &mut self.records[index];
        let Some(armed) = record.armed.take() else {
            return false;
        };
        record.serve(armed.due);
        self.revision += 1;
        if late >= self.limit {
            return false;
        }
        let (id, name) = (record.id.clone(), record.name.clone());
        self.ring(id, name, armed.due, now, self.limit);
        true
    }

    pub fn tick(&mut self, now: Instant) -> Ticked {
        let mut ticked = Ticked::default();
        for index in 0..self.records.len() {
            if self.records[index].armed.is_some_and(|a| a.at <= now) {
                self.come(index, now, Duration::ZERO);
                ticked.rang += 1;
            }
        }
        let before = self.ringing.len();
        self.ringing.retain(|ringing| ringing.until > now);
        ticked.expired = before - self.ringing.len();
        if ticked.expired > 0 {
            self.revision += 1;
        }
        ticked
    }

    fn check(&self, call: &Call) -> Result<(), &'static str> {
        let now = call.now();
        if !(EARLIEST..=LATEST).contains(&now) {
            return Err("now is not a time this device accepts");
        }
        let id = match call {
            Call::Set { id, .. } | Call::Clear { id, .. } => Some(id),
            Call::Time { .. } => None,
        };
        if id.is_some_and(|id| !valid_id(id)) {
            return Err("alarm_id is not valid");
        }
        let Call::Set { id, due, .. } = call else {
            return Ok(());
        };
        if !(0..=LATEST).contains(due) || !(1..=HORIZON).contains(&(due - now)) {
            return Err("due is not within the next seven days");
        }
        let others = self
            .records
            .iter()
            .filter(|r| r.armed.is_some() && r.id != *id)
            .count();
        if others >= MAX_ALARMS {
            return Err("too many alarms");
        }
        Ok(())
    }

    fn retime(&mut self, wall: i64, now: Instant) -> Ticked {
        let mut ticked = Ticked::default();
        for index in 0..self.records.len() {
            let Some(mut armed) = self.records[index].armed else {
                continue;
            };
            let left = armed.due - wall;
            if left <= 0 {
                let late = Duration::from_secs(left.unsigned_abs());
                if self.come(index, now, late) {
                    ticked.rang += 1;
                } else {
                    ticked.dropped += 1;
                }
                continue;
            }
            armed.at = now + Duration::from_secs(left.unsigned_abs());
            if armed.at.max(armed.noted) - armed.at.min(armed.noted) > SLACK {
                armed.noted = armed.at;
                self.revision += 1;
            }
            self.records[index].armed = Some(armed);
        }
        ticked
    }

    fn arm(&mut self, id: &str, due: i64, wall: i64, name: &str, now: Instant) {
        let name = clean_name(name);
        let ringing = self.ringing.iter().any(|r| r.id == id && r.due == due);
        let known = self.records.iter().position(|r| r.id == id);
        if ringing || known.is_some_and(|i| self.records[i].served.contains(&due)) {
            return;
        }
        let at = now + Duration::from_secs((due - wall).unsigned_abs());
        if let Some(index) = known
            && let Some(armed) = self.records[index].armed
            && armed.due == due
            && self.records[index].name == name
        {
            return;
        }
        let mut record = match known {
            Some(index) => self.records.remove(index),
            None => {
                if self.records.len() >= MAX_RECORDS
                    && let Some(idle) = self.records.iter().position(|r| r.armed.is_none())
                {
                    self.records.remove(idle);
                }
                Record {
                    id: id.to_string(),
                    name: String::new(),
                    armed: None,
                    served: VecDeque::new(),
                }
            }
        };
        record.name = name;
        record.armed = Some(Armed { due, at, noted: at });
        self.records.push(record);
        self.revision += 1;
    }

    fn clear(&mut self, id: &str) {
        let Some(index) = self.records.iter().position(|r| r.id == id) else {
            return;
        };
        if self.records[index].armed.take().is_none() {
            return;
        }
        if self.records[index].served.is_empty() {
            self.records.remove(index);
        }
        self.revision += 1;
    }

    pub fn apply(&mut self, call: &Call, now: Instant) -> Result<Ticked, &'static str> {
        self.check(call)?;
        let ticked = self.retime(call.now(), now);
        match call {
            Call::Set {
                id,
                due,
                now: wall,
                name,
            } => self.arm(id, *due, *wall, name, now),
            Call::Clear { id, .. } => self.clear(id),
            Call::Time { .. } => {}
        }
        Ok(ticked)
    }

    pub fn dismiss(&mut self, before: Option<Instant>) -> usize {
        let count = self.ringing.len();
        self.ringing
            .retain(|ringing| before.is_some_and(|instant| ringing.since >= instant));
        let dismissed = count - self.ringing.len();
        if dismissed > 0 {
            self.revision += 1;
        }
        dismissed
    }

    pub fn encode(&self, stamp: &Stamp, now: Instant) -> String {
        let millis = |at: Instant| at.saturating_duration_since(now).as_millis();
        let mut out = header(VERSION, stamp);
        out.push_str(",\"alarms\":[");
        for (index, record) in self.records.iter().enumerate() {
            out.push_str(if index == 0 { "{\"id\":" } else { ",{\"id\":" });
            quote(&mut out, &record.id);
            out.push_str(",\"name\":");
            quote(&mut out, &record.name);
            match record.armed {
                Some(armed) => out.push_str(&format!(
                    ",\"due\":{},\"left_ms\":{}",
                    armed.due,
                    millis(armed.at)
                )),
                None => out.push_str(",\"due\":null,\"left_ms\":null"),
            }
            let served: Vec<String> = record.served.iter().map(i64::to_string).collect();
            out.push_str(&format!(",\"served\":[{}]}}", served.join(",")));
        }
        out.push_str("],\"ringing\":[");
        for (index, ringing) in self.ringing.iter().enumerate() {
            out.push_str(if index == 0 { "{\"id\":" } else { ",{\"id\":" });
            quote(&mut out, &ringing.id);
            out.push_str(",\"name\":");
            quote(&mut out, &ringing.name);
            out.push_str(&format!(
                ",\"due\":{},\"left_ms\":{}}}",
                ringing.due,
                millis(ringing.until)
            ));
        }
        out.push_str("]}\n");
        out
    }

    pub fn restore(
        limit: Duration,
        saved: Saved,
        elapsed: Duration,
        now: Instant,
    ) -> (Self, Ticked) {
        let mut book = Self::new(limit);
        let mut ticked = Ticked::default();
        for ringing in saved.ringing {
            if let Some(left) = ringing
                .left
                .min(limit)
                .checked_sub(elapsed)
                .filter(|left| !left.is_zero())
            {
                book.ring(ringing.id, ringing.name, ringing.due, now, left);
            }
        }
        for alarm in saved.alarms {
            let mut record = Record {
                id: alarm.id,
                name: alarm.name,
                armed: None,
                served: alarm.served.into(),
            };
            let mut late = None;
            if let Some((due, left)) = alarm.armed {
                match left.checked_sub(elapsed).filter(|left| !left.is_zero()) {
                    Some(left) => {
                        let at = now + left;
                        record.armed = Some(Armed { due, at, noted: at });
                    }
                    None => {
                        record.armed = Some(Armed {
                            due,
                            at: now,
                            noted: now,
                        });
                        late = Some(elapsed.saturating_sub(left));
                    }
                }
            }
            book.records.push(record);
            if let Some(late) = late {
                if book.come(book.records.len() - 1, now, late) {
                    ticked.rang += 1;
                } else {
                    ticked.dropped += 1;
                }
            }
        }
        (book, ticked)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAlarm {
    pub id: String,
    pub name: String,
    pub armed: Option<(i64, Duration)>,
    pub served: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRinging {
    pub id: String,
    pub name: String,
    pub due: i64,
    pub left: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Saved {
    pub alarms: Vec<SavedAlarm>,
    pub ringing: Vec<SavedRinging>,
}

fn time(json: &Json) -> Result<i64, &'static str> {
    i64::try_from(number(json)?)
        .ok()
        .filter(|time| *time <= LATEST)
        .ok_or("a time is out of range")
}

fn span(json: &Json, most: i64) -> Result<Duration, &'static str> {
    let millis = number(json)?;
    if millis > most.unsigned_abs() * 1000 {
        return Err("a time left is out of range");
    }
    Ok(Duration::from_millis(millis))
}

fn key(json: Json) -> Result<String, &'static str> {
    match json {
        Json::Text(id) if valid_id(&id) => Ok(id),
        _ => Err("an identifier is not valid"),
    }
}

fn object<const N: usize>(json: Json, names: [&str; N]) -> Result<[Json; N], &'static str> {
    crate::timer_state::fields(json, names)
}

pub fn decode(bytes: &[u8]) -> Result<(Stamp, Saved), &'static str> {
    let json = parse(bytes, MAX_BYTES, VERSION)?;
    let [_, boot, clock_ms, wall_ms, alarms, ringing] = object(
        json,
        [
            "version", "boot", "clock_ms", "wall_ms", "alarms", "ringing",
        ],
    )?;
    let stamp = stamp_of(boot, &clock_ms, wall_ms)?;
    let mut saved = Saved::default();
    for alarm in list(alarms, MAX_RECORDS)? {
        let [id, name, due, left, served] =
            object(alarm, ["id", "name", "due", "left_ms", "served"])?;
        let id = key(id)?;
        if saved.alarms.iter().any(|known| known.id == id) {
            return Err("an identifier is repeated");
        }
        let armed = match (due, left) {
            (Json::Null, Json::Null) => None,
            (due, left) => Some((time(&due)?, span(&left, LATEST - EARLIEST)?)),
        };
        let mut dues = Vec::new();
        for due in list(served, SERVED)? {
            let due = time(&due)?;
            if dues.contains(&due) || armed.is_some_and(|(armed, _)| armed == due) {
                return Err("a time is repeated");
            }
            dues.push(due);
        }
        saved.alarms.push(SavedAlarm {
            id,
            name: label(name)?,
            armed,
            served: dues,
        });
    }
    if saved.alarms.iter().filter(|a| a.armed.is_some()).count() > MAX_ALARMS {
        return Err("a list is too long");
    }
    for ringing in list(ringing, MAX_RINGING)? {
        let [id, name, due, left] = object(ringing, ["id", "name", "due", "left_ms"])?;
        saved.ringing.push(SavedRinging {
            id: key(id)?,
            name: label(name)?,
            due: time(&due)?,
            left: span(&left, HORIZON)?,
        });
    }
    Ok((stamp, saved))
}

pub struct Store {
    pub(crate) keeper: Keeper,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        if path.file_name().is_none() {
            return Err("--alarms needs memory or a file".into());
        }
        Keeper::open(path, WORDS, Duration::ZERO).map(|keeper| Self { keeper })
    }

    pub fn load(&self) -> Option<(Saved, Option<Duration>)> {
        let decoded = match self.keeper.read(MAX_BYTES) {
            Ok(None) => return None,
            Ok(Some(bytes)) => decode(&bytes).map_err(str::to_string),
            Err(reason) => Err(reason),
        };
        match decoded {
            Ok((stamp, saved)) => Some((saved, Stamp::now().since(&stamp))),
            Err(reason) => {
                eprintln!("alarms: the saved state is ignored, {reason}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
