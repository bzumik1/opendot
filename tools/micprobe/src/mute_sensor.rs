use crate::mute::{MuteReading, SW_MUTE_DEVICE};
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
        self.name = None;
        let mut dev = self
            .opener
            .open()
            .map_err(|e| Status::OpenFailed(e.kind()))?;
        self.opens += 1;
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
        self.name = dev.name().ok();
        self.device = Some(dev);
        Ok(())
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
        let mut buf = [0u8; BITMAP_BYTES];
        let raw = match dev.switch_state(&mut buf) {
            Ok(n) => bit(&buf[..n.min(BITMAP_BYTES)], SW_MUTE_DEVICE),
            Err(e) => {
                self.device = None;
                self.name = None;
                self.failures += 1;
                return Sample::unknown(Status::QueryFailed(e.kind()));
            }
        };
        let Some(raw) = raw else {
            self.device = None;
            self.name = None;
            self.failures += 1;
            return Sample::unknown(Status::ShortBitmap);
        };
        let (reading, status) = match (self.polarity, raw) {
            (Polarity::Unverified, _) => (MuteReading::Unknown, Status::PolarityUnverified),
            (Polarity::SetMeansMuted, true) | (Polarity::SetMeansUnmuted, false) => {
                (MuteReading::Muted, Status::Ok)
            }
            (Polarity::SetMeansMuted, false) | (Polarity::SetMeansUnmuted, true) => {
                (MuteReading::Unmuted, Status::Ok)
            }
        };
        Sample {
            reading,
            raw: Some(raw),
            status,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReadingQueue {
    capacity: usize,
    items: VecDeque<MuteReading>,
    overflowed: bool,
    overflows: u64,
}

impl ReadingQueue {
    pub fn new(capacity: usize) -> ReadingQueue {
        ReadingQueue {
            capacity: capacity.max(1),
            items: VecDeque::new(),
            overflowed: false,
            overflows: 0,
        }
    }

    pub fn push(&mut self, reading: MuteReading) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
            self.overflowed = true;
            self.overflows += 1;
        }
        self.items.push_back(reading);
    }

    pub fn drain(&mut self) -> Vec<MuteReading> {
        let mut out = Vec::with_capacity(self.items.len() + 1);
        if std::mem::take(&mut self.overflowed) {
            out.push(MuteReading::Unknown);
        }
        out.extend(self.items.drain(..));
        out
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
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
    use std::path::PathBuf;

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
            const O_PATH: c_int = 0o10000000;
            const INPUT_MAJOR: u64 = 13;
            let node = File::options()
                .read(true)
                .custom_flags(O_PATH)
                .open(&self.path)?;
            let meta = node.metadata()?;
            let device = meta.rdev();
            let major = (device >> 8) & 0xfff;
            let minor = (device & 0xff) | ((device >> 12) & 0xfff00);
            if !meta.file_type().is_char_device()
                || major != INPUT_MAJOR
                || !((64..96).contains(&minor) || minor >= 256)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a Linux input event device",
                ));
            }
            let file = File::open(format!("/proc/self/fd/{}", node.as_raw_fd()))?;
            Ok(Evdev { file })
        }
    }
}
