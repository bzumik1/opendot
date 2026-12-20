use crate::{
    Error, Result,
    files::{self, Files},
    scene::Mute,
};
use std::{ffi::c_long, io, time::Duration};

const WHAT: &str = "gpio-keys input";
const CLASS: &str = "class/input";
const PHYS: &str = "gpio-keys/input0";
const BUS_HOST: u16 = 0x19;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_SW: u16 = 5;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
pub const SW_MUTE_DEVICE: u16 = 14;

const WORD: usize = size_of::<c_long>();
pub const EVENT_BYTES: usize = 2 * WORD + 8;
const BATCH: usize = 64;
const MAX_PACKET: usize = 256;
const KEY_BYTES: usize = 96;
const SWITCH_BYTES: usize = 8;
const TEXT_BYTES: usize = 256;

const fn request(number: u32, bytes: usize) -> u32 {
    2 << 30 | (bytes as u32) << 16 | (b'E' as u32) << 8 | number
}

pub const EVIOCSCLOCKID: u32 = 0x4004_45a0;
pub const EVIOCGID: u32 = request(0x02, 8);
pub const EVIOCGNAME: u32 = request(0x06, TEXT_BYTES);
pub const EVIOCGPHYS: u32 = request(0x07, TEXT_BYTES);
pub const EVIOCGKEY: u32 = request(0x18, KEY_BYTES);
pub const EVIOCGSW: u32 = request(0x1b, SWITCH_BYTES);
pub const EVIOCGBIT_KEY: u32 = request(0x20 + EV_KEY as u32, KEY_BYTES);
pub const EVIOCGBIT_SW: u32 = request(0x20 + EV_SW as u32, SWITCH_BYTES);

pub const fn request_bytes(request: u32) -> usize {
    (request >> 16 & 0x3fff) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    VolumeUp,
    VolumeDown,
    Action,
    Mute,
}

impl Button {
    pub const ALL: [Button; 4] = [
        Button::VolumeUp,
        Button::VolumeDown,
        Button::Action,
        Button::Mute,
    ];

    pub fn code(self) -> u16 {
        match self {
            Button::VolumeUp => 115,
            Button::VolumeDown => 114,
            Button::Action => 138,
            Button::Mute => 113,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Button::VolumeUp => "volume-up",
            Button::VolumeDown => "volume-down",
            Button::Action => "action",
            Button::Mute => "mute",
        }
    }

    fn from_code(code: u16) -> Option<(usize, Button)> {
        Button::ALL
            .into_iter()
            .enumerate()
            .find(|(_, b)| b.code() == code)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Press,
    Repeat,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Button(Button, Action),
    MuteSwitch(bool),
    Lost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Polarity {
    #[default]
    Unverified,
    SetIsMuted,
    SetIsUnmuted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputInfo {
    pub event: String,
    pub device: (u32, u32),
    pub name: String,
    pub phys: String,
    pub id: [u16; 4],
}

pub fn parse_bitmap(text: &str, word_bits: u16) -> Option<Vec<u16>> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let mut codes = Vec::new();
    for (i, word) in words.iter().rev().enumerate() {
        let value = u64::from_str_radix(word, 16).ok()?;
        if word_bits < 64 && value >> word_bits != 0 {
            return None;
        }
        let base = u16::try_from(i).ok()?.checked_mul(word_bits)?;
        codes.extend(
            (0..word_bits)
                .filter(|b| value >> b & 1 == 1)
                .map(|b| base + b),
        );
    }
    Some(codes)
}

fn codes(files: &dyn Files, path: &str) -> Result<Vec<u16>> {
    let text = files::text(files, path)?;
    parse_bitmap(&text, WORD as u16 * 8)
        .ok_or_else(|| Error::invalid(path, format!("unexpected bitmap {text:?}")))
}

fn device_number(text: &str) -> Option<(u32, u32)> {
    let (major, minor) = text.split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn missing(keys: impl Fn(u16) -> bool, switches: impl Fn(u16) -> bool) -> Vec<&'static str> {
    let mut missing: Vec<_> = Button::ALL
        .into_iter()
        .filter(|b| !keys(b.code()))
        .map(Button::name)
        .collect();
    if !switches(SW_MUTE_DEVICE) {
        missing.push("mute switch");
    }
    missing
}

pub fn discover(files: &dyn Files) -> Result<InputInfo> {
    let mut complete = Vec::new();
    let mut partial = None;
    for event in files::entries(files, CLASS, WHAT)? {
        let digits = event.strip_prefix("event").unwrap_or_default();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = format!("{CLASS}/{event}");
        let phys = files::text(files, &format!("{path}/device/phys"))?;
        if phys != PHYS {
            continue;
        }
        let mut id = [0; 4];
        for (value, name) in id
            .iter_mut()
            .zip(["bustype", "vendor", "product", "version"])
        {
            let path = format!("{path}/device/id/{name}");
            let text = files::text(files, &path)?;
            *value = u16::from_str_radix(&text, 16)
                .map_err(|_| Error::invalid(path, format!("unexpected value {text:?}")))?;
        }
        if id[0] != BUS_HOST {
            continue;
        }
        let keys = codes(files, &format!("{path}/device/capabilities/key"))?;
        let switches = codes(files, &format!("{path}/device/capabilities/sw"))?;
        let missing = missing(|c| keys.contains(&c), |c| switches.contains(&c));
        if !missing.is_empty() {
            partial = Some(Error::invalid(
                path,
                format!("gpio-keys without {}", missing.join(", ")),
            ));
            continue;
        }
        let number = files::text(files, &format!("{path}/dev"))?;
        complete.push(InputInfo {
            device: device_number(&number).ok_or_else(|| {
                Error::invalid(
                    format!("{path}/dev"),
                    format!("unexpected value {number:?}"),
                )
            })?,
            name: files::text(files, &format!("{path}/device/name"))?,
            event,
            phys,
            id,
        });
    }
    match complete.len() {
        0 => Err(partial.unwrap_or(Error::Absent(WHAT))),
        1 => Ok(complete.remove(0)),
        _ => Err(Error::Ambiguous(
            WHAT,
            complete.into_iter().map(|i| i.event).collect(),
        )),
    }
}

pub trait EventDevice {
    fn device_number(&self) -> io::Result<(u32, u32)>;
    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize>;
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

fn bit(bits: &[u8], code: u16) -> bool {
    bits[usize::from(code / 8)] >> (code % 8) & 1 == 1
}

fn io_error(what: &str) -> impl Fn(io::Error) -> Error {
    let place = format!("gpio-keys {what}");
    move |e| Error::Io(place.clone(), e)
}

fn bits<const N: usize>(device: &impl EventDevice, request: u32, what: &str) -> Result<[u8; N]> {
    let mut buf = [0; N];
    let n = device.query(request, &mut buf).map_err(io_error(what))?;
    let minimum = match request {
        EVIOCGBIT_KEY | EVIOCGKEY => Button::ALL
            .into_iter()
            .map(|b| usize::from(b.code()) / 8 + 1)
            .max()
            .unwrap(),
        EVIOCGBIT_SW | EVIOCGSW => usize::from(SW_MUTE_DEVICE) / 8 + 1,
        _ => 1,
    };
    if !(minimum..=N).contains(&n) {
        return Err(Error::invalid(
            format!("gpio-keys {what}"),
            "invalid answer length",
        ));
    }
    Ok(buf)
}

fn string(device: &impl EventDevice, request: u32, what: &str) -> Result<String> {
    let buf: [u8; TEXT_BYTES] = bits(device, request, what)?;
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
}

type Timed = (Duration, Event);

fn timestamp(record: &[u8; EVENT_BYTES]) -> Result<Duration> {
    let seconds = c_long::from_ne_bytes(record[..WORD].try_into().unwrap());
    let micros = c_long::from_ne_bytes(record[WORD..2 * WORD].try_into().unwrap());
    if seconds < 0 || !(0..1_000_000).contains(&micros) {
        return Err(Error::invalid(WHAT, "invalid event timestamp"));
    }
    Ok(Duration::new(seconds as u64, micros as u32 * 1000))
}

pub struct Inputs<D> {
    device: D,
    polarity: Polarity,
    held: [bool; Button::ALL.len()],
    switch: Option<bool>,
    packet: Vec<(Duration, u16, u16, i32)>,
    monotonic: Option<Duration>,
    dropping: bool,
    mute_press_seen: bool,
    closed: bool,
}

impl<D: EventDevice> Inputs<D> {
    pub fn new(device: D, info: &InputInfo, polarity: Polarity) -> Result<Self> {
        let number = device.device_number().map_err(io_error("device"))?;
        let mut id = [0; 8];
        device
            .query(EVIOCGID, &mut id)
            .map_err(io_error("identity"))?;
        let id = [0, 2, 4, 6].map(|i| u16::from_ne_bytes([id[i], id[i + 1]]));
        if number != info.device
            || id != info.id
            || string(&device, EVIOCGNAME, "name")? != info.name
            || string(&device, EVIOCGPHYS, "phys")? != info.phys
        {
            return Err(Error::Changed(WHAT));
        }
        let keys: [u8; KEY_BYTES] = bits(&device, EVIOCGBIT_KEY, "keys")?;
        let switches: [u8; SWITCH_BYTES] = bits(&device, EVIOCGBIT_SW, "switches")?;
        if !missing(|c| bit(&keys, c), |c| bit(&switches, c)).is_empty() {
            return Err(Error::Changed(WHAT));
        }
        let mut inputs = Inputs {
            device,
            polarity,
            held: [false; Button::ALL.len()],
            switch: None,
            packet: Vec::new(),
            monotonic: None,
            dropping: false,
            mute_press_seen: false,
            closed: false,
        };
        inputs.sync(&mut Vec::new())?;
        Ok(inputs)
    }

    pub fn new_monotonic(device: D, info: &InputInfo, polarity: Polarity) -> Result<Self> {
        let mut inputs = Self::new(device, info, polarity)?;
        let mut clock = 1_i32.to_ne_bytes();
        if inputs
            .device
            .query(EVIOCSCLOCKID, &mut clock)
            .map_err(io_error("event clock"))?
            != 0
        {
            return Err(Error::invalid(WHAT, "event clock not selected"));
        }
        inputs.monotonic = Some(Duration::ZERO);
        Ok(inputs)
    }

    pub fn device(&self) -> &D {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    pub fn held(&self, button: Button) -> bool {
        Button::from_code(button.code()).is_some_and(|(i, _)| self.held[i])
    }

    pub fn mute_key_active(&self) -> bool {
        self.held(Button::Mute)
            || self
                .packet
                .iter()
                .any(|&(_, kind, code, _)| kind == EV_KEY && code == Button::Mute.code())
    }

    pub fn mute_press_seen(&self) -> bool {
        self.mute_press_seen
    }

    pub fn switch(&self) -> Option<bool> {
        self.switch
    }

    pub fn at_report_boundary(&self) -> bool {
        !self.closed && !self.dropping && self.packet.is_empty()
    }

    fn switch_pending(&self) -> bool {
        self.packet
            .iter()
            .any(|&(_, kind, code, _)| (kind, code) == (EV_SW, SW_MUTE_DEVICE))
    }

    pub fn mute(&self) -> Mute {
        match (self.polarity, self.switch) {
            (Polarity::Unverified, _) | (_, None) => Mute::Unknown,
            (Polarity::SetIsMuted, Some(set)) if set => Mute::On,
            (Polarity::SetIsUnmuted, Some(set)) if !set => Mute::On,
            _ if self.switch_pending() => Mute::Unknown,
            _ => Mute::Off,
        }
    }

    pub fn read(&mut self) -> Result<Vec<Event>> {
        Ok(self.batch()?.into_iter().map(|(_, event)| event).collect())
    }

    pub fn read_timed(&mut self) -> Result<Vec<Timed>> {
        if self.monotonic.is_none() {
            return Err(Error::invalid(WHAT, "monotonic event clock required"));
        }
        self.batch()
    }

    fn batch(&mut self) -> Result<Vec<Timed>> {
        if self.closed {
            return Err(Error::Closed);
        }
        self.mute_press_seen = self
            .packet
            .iter()
            .any(|&(_, kind, code, value)| (kind, code, value) == (EV_KEY, Button::Mute.code(), 1));
        let events = self.read_open();
        if events.is_err() {
            self.closed = true;
            self.switch = None;
            self.held = [false; Button::ALL.len()];
            self.packet.clear();
        }
        events
    }

    fn read_open(&mut self) -> Result<Vec<Timed>> {
        let mut buf = [0; EVENT_BYTES * BATCH];
        let n = match self.device.read(&mut buf) {
            Ok(0) => return Err(Error::invalid("gpio-keys events", "end of file")),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return Ok(Vec::new());
            }
            Err(e) => return Err(io_error("events")(e)),
        };
        let (records, rest) = buf[..n].as_chunks::<EVENT_BYTES>();
        if !rest.is_empty() {
            return Err(Error::invalid("gpio-keys events", "incomplete record"));
        }
        let mut events = Vec::new();
        let mut resync = false;
        for record in records {
            if let Some(last) = &mut self.monotonic {
                let at = timestamp(record)?;
                if at < *last {
                    return Err(Error::invalid(WHAT, "event clock went backwards"));
                }
                *last = at;
            }
            let half = |i: usize| u16::from_ne_bytes([record[i], record[i + 1]]);
            let (kind, code) = (half(2 * WORD), half(2 * WORD + 2));
            let value = i32::from_ne_bytes([
                record[2 * WORD + 4],
                record[2 * WORD + 5],
                record[2 * WORD + 6],
                record[2 * WORD + 7],
            ]);
            self.mute_press_seen |= (kind, code, value) == (EV_KEY, Button::Mute.code(), 1);
            match (kind, code) {
                (EV_SW, SW_MUTE_DEVICE) if !matches!(value, 0 | 1) => {
                    return Err(Error::invalid(WHAT, "invalid mute switch value"));
                }
                (EV_SYN, SYN_DROPPED) => {
                    self.drop_packet(&mut events);
                    resync = false;
                }
                (EV_SYN, SYN_REPORT) if self.dropping => resync = true,
                _ if self.dropping => {}
                _ => self.record(kind, code, value, &mut events),
            }
        }
        if resync {
            self.sync(&mut events)?;
            self.dropping = false;
        }
        Ok(events)
    }

    fn record(&mut self, kind: u16, code: u16, value: i32, events: &mut Vec<Timed>) {
        match (kind, code) {
            (EV_SYN, SYN_REPORT) => {
                for (at, kind, code, value) in std::mem::take(&mut self.packet) {
                    self.apply(at, kind, code, value, events);
                }
            }
            (EV_KEY | EV_SW, _) => {
                if self.packet.len() == MAX_PACKET {
                    self.drop_packet(events);
                } else {
                    self.packet
                        .push((self.monotonic.unwrap_or_default(), kind, code, value));
                }
            }
            _ => {}
        }
    }

    fn drop_packet(&mut self, events: &mut Vec<Timed>) {
        self.packet.clear();
        self.switch = None;
        if !self.dropping {
            self.dropping = true;
            if self.monotonic.is_some() {
                events.clear();
            }
            events.push((self.monotonic.unwrap_or_default(), Event::Lost));
        }
    }

    fn apply(&mut self, at: Duration, kind: u16, code: u16, value: i32, events: &mut Vec<Timed>) {
        if kind == EV_SW {
            if code == SW_MUTE_DEVICE && self.switch != Some(value != 0) {
                self.switch = Some(value != 0);
                events.push((at, Event::MuteSwitch(value != 0)));
            }
            return;
        }
        let Some((i, button)) = Button::from_code(code) else {
            return;
        };
        let action = match (self.held[i], value) {
            (false, 1) => Action::Press,
            (true, 2) => Action::Repeat,
            (true, 0) => Action::Release,
            _ => return,
        };
        self.held[i] = value != 0;
        events.push((at, Event::Button(button, action)));
    }

    fn sync(&mut self, events: &mut Vec<Timed>) -> Result<()> {
        let keys: [u8; KEY_BYTES] = bits(&self.device, EVIOCGKEY, "key state")?;
        let switches: [u8; SWITCH_BYTES] = bits(&self.device, EVIOCGSW, "switch state")?;
        let count = events.len();
        for button in Button::ALL {
            let value = i32::from(bit(&keys, button.code()));
            self.apply(Duration::ZERO, EV_KEY, button.code(), value, events);
        }
        let set = i32::from(bit(&switches, SW_MUTE_DEVICE));
        self.apply(Duration::ZERO, EV_SW, SW_MUTE_DEVICE, set, events);
        if self.monotonic.is_some() {
            events.truncate(count);
        }
        Ok(())
    }
}
