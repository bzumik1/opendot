use crate::mute::{MuteReading, SW_MUTE_DEVICE};
use crate::timeline::TimedReading;
use std::collections::VecDeque;
use std::io;

pub const EV_SW: usize = 0x05;
pub const BITMAP_BYTES: usize = 8;

const IOC_READ: u64 = 2;

pub const fn ioc_read(nr: u32, size: u32) -> u64 {
    (IOC_READ << 30) | ((size as u64 & 0x3fff) << 16) | ((b'E' as u64) << 8) | nr as u64
}

pub const fn eviocgname(len: u32) -> u64 {
    ioc_read(0x06, len)
}

pub const fn eviocgsw(len: u32) -> u64 {
    ioc_read(0x1b, len)
}

pub const fn eviocgbit(ev: u32, len: u32) -> u64 {
    ioc_read(0x20 + ev, len)
}

pub fn bit(bitmap: &[u8], n: usize) -> Option<bool> {
    bitmap.get(n / 8).map(|b| b & (1 << (n % 8)) != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polarity {
    Unverified,
    SetMeansMuted,
    SetMeansUnmuted,
}

impl Polarity {
    pub fn parse(s: &str) -> Option<Polarity> {
        match s {
            "unverified" => Some(Polarity::Unverified),
            "set-is-muted" => Some(Polarity::SetMeansMuted),
            "set-is-unmuted" => Some(Polarity::SetMeansUnmuted),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Polarity::Unverified => "unverified",
            Polarity::SetMeansMuted => "set-is-muted",
            Polarity::SetMeansUnmuted => "set-is-unmuted",
        }
    }

    pub fn reading(self, raw: bool) -> MuteReading {
        match (self, raw) {
            (Polarity::Unverified, _) => MuteReading::Unknown,
            (Polarity::SetMeansMuted, true) | (Polarity::SetMeansUnmuted, false) => {
                MuteReading::Muted
            }
            (Polarity::SetMeansMuted, false) | (Polarity::SetMeansUnmuted, true) => {
                MuteReading::Unmuted
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    PolarityUnverified,
    OpenFailed(io::ErrorKind),
    NoSwitchEvents,
    NoMuteSwitch,
    CapabilityFailed(io::ErrorKind),
    QueryFailed(io::ErrorKind),
    ShortBitmap,
    ClockFailed(io::ErrorKind),
    ReadFailed(io::ErrorKind),
    PartialRead,
    EventsLost,
    EventFlood,
    BadSequence,
    BadTimestamp,
    StateMismatch,
    Verifying,
    Changed,
}

impl Status {
    pub fn name(self) -> String {
        match self {
            Status::Ok => "ok".to_string(),
            Status::PolarityUnverified => "polarity-unverified".to_string(),
            Status::OpenFailed(k) => format!("open-failed:{k:?}"),
            Status::NoSwitchEvents => "no-switch-events".to_string(),
            Status::NoMuteSwitch => "no-mute-switch".to_string(),
            Status::CapabilityFailed(k) => format!("capability-failed:{k:?}"),
            Status::QueryFailed(k) => format!("query-failed:{k:?}"),
            Status::ShortBitmap => "short-bitmap".to_string(),
            Status::ClockFailed(k) => format!("clock-failed:{k:?}"),
            Status::ReadFailed(k) => format!("read-failed:{k:?}"),
            Status::PartialRead => "partial-read".to_string(),
            Status::EventsLost => "events-lost".to_string(),
            Status::EventFlood => "event-flood".to_string(),
            Status::BadSequence => "bad-sequence".to_string(),
            Status::BadTimestamp => "bad-timestamp".to_string(),
            Status::StateMismatch => "state-mismatch".to_string(),
            Status::Verifying => "verifying".to_string(),
            Status::Changed => "changed".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub reading: MuteReading,
    pub raw: Option<bool>,
    pub status: Status,
}

impl Sample {
    fn unknown(status: Status) -> Sample {
        Sample {
            reading: MuteReading::Unknown,
            raw: None,
            status,
        }
    }
}

pub trait SwitchDevice {
    fn name(&mut self) -> io::Result<String>;
    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

pub trait Opener {
    type Device: SwitchDevice;
    fn open(&mut self) -> io::Result<Self::Device>;
}

pub(crate) fn verify_mute_switch(dev: &mut impl SwitchDevice) -> Result<(), Status> {
    let mut buf = [0u8; BITMAP_BYTES];
    let n = dev
        .event_types(&mut buf)
        .map_err(|e| Status::CapabilityFailed(e.kind()))?;
    if bit(&buf[..n.min(BITMAP_BYTES)], EV_SW) != Some(true) {
        return Err(Status::NoSwitchEvents);
    }
    let mut buf = [0u8; BITMAP_BYTES];
    let n = dev
        .switch_codes(&mut buf)
        .map_err(|e| Status::CapabilityFailed(e.kind()))?;
    if bit(&buf[..n.min(BITMAP_BYTES)], SW_MUTE_DEVICE) != Some(true) {
        return Err(Status::NoMuteSwitch);
    }
    Ok(())
}

pub(crate) fn query_mute_switch(dev: &mut impl SwitchDevice) -> Result<bool, Status> {
    let mut buf = [0u8; BITMAP_BYTES];
    let n = dev
        .switch_state(&mut buf)
        .map_err(|e| Status::QueryFailed(e.kind()))?;
    bit(&buf[..n.min(BITMAP_BYTES)], SW_MUTE_DEVICE).ok_or(Status::ShortBitmap)
}

pub struct MuteSensor<O: Opener> {
    opener: O,
    device: Option<O::Device>,
    polarity: Polarity,
    name: Option<String>,
    opens: u64,
    failures: u64,
}

impl<O: Opener> MuteSensor<O> {
    pub fn new(opener: O, polarity: Polarity) -> MuteSensor<O> {
        MuteSensor {
            opener,
            device: None,
            polarity,
            name: None,
            opens: 0,
            failures: 0,
        }
    }

    pub fn opens(&self) -> u64 {
        self.opens
    }

    pub fn failures(&self) -> u64 {
        self.failures
    }

    pub fn device_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn attach(&mut self) -> Result<(), Status> {
        let mut dev = self
            .opener
            .open()
            .map_err(|e| Status::OpenFailed(e.kind()))?;
        self.opens += 1;
        verify_mute_switch(&mut dev)?;
        self.name = dev.name().ok();
        self.device = Some(dev);
        Ok(())
    }

    pub fn read_timed(&mut self, now_ns: impl FnOnce() -> u64) -> TimedReading {
        let taken_ns = now_ns();
        TimedReading {
            reading: self.read().reading,
            taken_ns,
        }
    }

    pub fn read(&mut self) -> Sample {
        if self.device.is_none()
            && let Err(status) = self.attach()
        {
            self.failures += 1;
            return Sample::unknown(status);
        }
        let Some(dev) = self.device.as_mut() else {
            return Sample::unknown(Status::NoMuteSwitch);
        };
        let raw = match query_mute_switch(dev) {
            Ok(raw) => raw,
            Err(status) => {
                self.device = None;
                self.failures += 1;
                return Sample::unknown(status);
            }
        };
        let status = if self.polarity == Polarity::Unverified {
            Status::PolarityUnverified
        } else {
            Status::Ok
        };
        Sample {
            reading: self.polarity.reading(raw),
            raw: Some(raw),
            status,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReadingQueue {
    capacity: usize,
    items: VecDeque<TimedReading>,
    lost: Option<TimedReading>,
    overflows: u64,
}

impl ReadingQueue {
    pub fn new(capacity: usize) -> ReadingQueue {
        ReadingQueue {
            capacity: capacity.max(1),
            items: VecDeque::new(),
            lost: None,
            overflows: 0,
        }
    }

    pub fn push(&mut self, timed: TimedReading) {
        if self.items.len() == self.capacity
            && let Some(dropped) = self.items.pop_front()
        {
            self.lost = Some(TimedReading {
                reading: MuteReading::Unknown,
                ..dropped
            });
            self.overflows += 1;
        }
        self.items.push_back(timed);
    }

    pub fn drain(&mut self) -> Vec<TimedReading> {
        self.lost
            .take()
            .into_iter()
            .chain(self.items.drain(..))
            .collect()
    }

    pub fn overflows(&self) -> u64 {
        self.overflows
    }
}

#[cfg(target_os = "linux")]
pub mod linux {
    use super::{Opener, SwitchDevice, eviocgbit, eviocgname, eviocgsw};
    use std::ffi::{c_int, c_void};
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    #[cfg(target_env = "musl")]
    type Request = c_int;
    #[cfg(not(target_env = "musl"))]
    type Request = std::ffi::c_ulong;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: Request, ...) -> c_int;
    }

    pub struct Evdev {
        file: File,
    }

    impl Evdev {
        pub(crate) fn open(path: &Path, flags: c_int) -> io::Result<Evdev> {
            let file = File::options().read(true).custom_flags(flags).open(path)?;
            if !file.metadata()?.file_type().is_char_device() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a character device",
                ));
            }
            Ok(Evdev { file })
        }

        pub(crate) fn file(&self) -> &File {
            &self.file
        }

        pub(crate) fn set_int(&mut self, request: u64, value: c_int) -> io::Result<()> {
            let r = unsafe { ioctl(self.file.as_raw_fd(), request as Request, &raw const value) };
            if r < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        fn query(&mut self, request: u64, buf: &mut [u8]) -> io::Result<usize> {
            let r = unsafe {
                ioctl(
                    self.file.as_raw_fd(),
                    request as Request,
                    buf.as_mut_ptr().cast::<c_void>(),
                )
            };
            if r < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok((r as usize).min(buf.len()))
            }
        }
    }

    impl SwitchDevice for Evdev {
        fn name(&mut self) -> io::Result<String> {
            let mut buf = [0u8; 256];
            let n = self.query(eviocgname(256), &mut buf)?;
            let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
            Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
        }

        fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.query(eviocgbit(0, buf.len() as u32), buf)
        }

        fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.query(eviocgbit(super::EV_SW as u32, buf.len() as u32), buf)
        }

        fn switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.query(eviocgsw(buf.len() as u32), buf)
        }
    }

    pub struct EvdevOpener {
        pub path: PathBuf,
    }

    impl Opener for EvdevOpener {
        type Device = Evdev;

        fn open(&mut self) -> io::Result<Evdev> {
            Evdev::open(&self.path, 0)
        }
    }
}
