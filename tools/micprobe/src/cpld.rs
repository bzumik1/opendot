use std::fmt;
use std::io;

pub const ATTRIBUTE: &str = "mute_diag";
pub const DRIVER: &str = "amzn_cpld";
pub const MUTE_REGISTER: u8 = 0xf1;
pub const MUTE_MASK: u8 = 0x20;
pub const REPORT_BYTES: usize = 256;
pub const MAX_SPAN_NS: u64 = 20_000_000;
pub const MAX_AGE_NS: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Cpld45575,
    Cpld45165,
}

impl Model {
    pub fn parse(s: &str) -> Option<Model> {
        match s {
            "cpld45575" => Some(Model::Cpld45575),
            "cpld45165" => Some(Model::Cpld45165),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Model::Cpld45575 => "cpld45575",
            Model::Cpld45165 => "cpld45165",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub model: Model,
    pub register: u8,
    pub mask: u8,
    pub raw: bool,
    pub begin_ns: u64,
    pub end_ns: u64,
    pub seq: u64,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(
            f,
            "v1 model={} reg=0x{:02x} mask=0x{:02x} raw={} begin_ns={} end_ns={} seq={}",
            self.model.name(),
            self.register,
            self.mask,
            u8::from(self.raw),
            self.begin_ns,
            self.end_ns,
            self.seq
        )
    }
}

impl Report {
    pub fn parse(bytes: &[u8]) -> Option<Report> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut fields = text.strip_suffix('\n')?.split(' ');
        if fields.next() != Some("v1") {
            return None;
        }
        let mut value = |key: &str| fields.next()?.strip_prefix(key)?.strip_prefix('=');
        let byte = |s: &str| u8::from_str_radix(s.strip_prefix("0x")?, 16).ok();
        let report = Report {
            model: Model::parse(value("model")?)?,
            register: byte(value("reg")?)?,
            mask: byte(value("mask")?)?,
            raw: value("raw")? == "1",
            begin_ns: value("begin_ns")?.parse().ok()?,
            end_ns: value("end_ns")?.parse().ok()?,
            seq: value("seq")?.parse().ok()?,
        };
        (report.to_string() == text).then_some(report)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Errno {
    pub kind: io::ErrorKind,
    pub code: Option<i32>,
}

impl From<io::Error> for Errno {
    fn from(e: io::Error) -> Errno {
        Errno {
            kind: e.kind(),
            code: e.raw_os_error(),
        }
    }
}

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "errno-{code}"),
            None => write!(f, "{:?}", self.kind),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    OpenFailed(Errno),
    IdentityFailed(Errno),
    NotSysfs,
    NotTheCpld,
    UnknownModel,
    Replaced,
    NotWired,
    IdentityChanged,
    ClockFailed(Errno),
    Busy,
    ReadFailed(Errno),
    Malformed,
    WrongSource,
    NotFromThisRead,
    BadSequence,
    TooSlow,
    Stale,
}

impl Fault {
    pub fn name(self) -> String {
        match self {
            Fault::OpenFailed(e) => format!("open-failed:{e}"),
            Fault::IdentityFailed(e) => format!("identity-failed:{e}"),
            Fault::NotSysfs => "not-sysfs".to_string(),
            Fault::NotTheCpld => "not-the-cpld".to_string(),
            Fault::UnknownModel => "unknown-model".to_string(),
            Fault::Replaced => "replaced".to_string(),
            Fault::NotWired => "not-wired-to-input".to_string(),
            Fault::IdentityChanged => "identity-changed".to_string(),
            Fault::ClockFailed(e) => format!("clock-failed:{e}"),
            Fault::Busy => "busy".to_string(),
            Fault::ReadFailed(e) => format!("read-failed:{e}"),
            Fault::Malformed => "malformed".to_string(),
            Fault::WrongSource => "wrong-source".to_string(),
            Fault::NotFromThisRead => "not-from-this-read".to_string(),
            Fault::BadSequence => "bad-sequence".to_string(),
            Fault::TooSlow => "too-slow".to_string(),
            Fault::Stale => "stale".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpldIdentity {
    pub path: String,
    pub model: Model,
    pub phandle: u32,
    pub active_low: bool,
}

pub trait CpldDevice {
    fn identity(&mut self) -> Result<CpldIdentity, Fault>;
    fn read_report(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

pub trait CpldOpener {
    type Device: CpldDevice;
    fn open(&mut self) -> Result<Self::Device, Fault>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectRead {
    pub raw: bool,
    pub begin_ns: u64,
    pub end_ns: u64,
    pub seq: u64,
}

impl DirectRead {
    pub fn age_ns(&self, now_ns: u64) -> u64 {
        now_ns.saturating_sub(self.begin_ns)
    }
}

pub struct CpldSensor<O: CpldOpener> {
    opener: O,
    device: Option<O::Device>,
    identity: Option<CpldIdentity>,
    last_seq: u64,
    opens: u64,
}

impl<O: CpldOpener> CpldSensor<O> {
    pub fn new(opener: O) -> CpldSensor<O> {
        CpldSensor {
            opener,
            device: None,
            identity: None,
            last_seq: 0,
            opens: 0,
        }
    }

    pub fn identity(&self) -> Option<&CpldIdentity> {
        self.identity.as_ref()
    }

    #[cfg(unix)]
    pub(crate) fn held_device(&mut self) -> Option<&mut O::Device> {
        self.device.as_mut()
    }

    pub fn opens(&self) -> u64 {
        self.opens
    }

    pub fn read(
        &mut self,
        mut now_ns: impl FnMut() -> io::Result<u64>,
    ) -> Result<DirectRead, Fault> {
        let mut device = match self.device.take() {
            Some(device) => device,
            None => self.attach()?,
        };
        let result = self.read_from(&mut device, &mut now_ns);
        if matches!(result, Ok(_) | Err(Fault::Busy)) {
            self.device = Some(device);
        }
        result
    }

    fn attach(&mut self) -> Result<O::Device, Fault> {
        let mut device = self.opener.open()?;
        self.opens += 1;
        let found = device.identity()?;
        if *self.identity.get_or_insert_with(|| found.clone()) != found {
            return Err(Fault::IdentityChanged);
        }
        self.last_seq = 0;
        Ok(device)
    }

    fn read_from(
        &mut self,
        device: &mut O::Device,
        now_ns: &mut impl FnMut() -> io::Result<u64>,
    ) -> Result<DirectRead, Fault> {
        let mut clock = || now_ns().map_err(|e| Fault::ClockFailed(e.into()));
        let mut buf = [0u8; REPORT_BYTES];
        let before = clock()?;
        let n = device.read_report(&mut buf).map_err(|e| match e.kind() {
            io::ErrorKind::ResourceBusy => Fault::Busy,
            _ => Fault::ReadFailed(e.into()),
        })?;
        let after = clock()?;
        let report = Report::parse(&buf[..n.min(REPORT_BYTES)]).ok_or(Fault::Malformed)?;
        let model = self.identity.as_ref().map(|i| i.model);
        if Some(report.model) != model
            || report.register != MUTE_REGISTER
            || report.mask != MUTE_MASK
        {
            return Err(Fault::WrongSource);
        }
        if !(before <= report.begin_ns
            && report.begin_ns <= report.end_ns
            && report.end_ns <= after)
        {
            return Err(Fault::NotFromThisRead);
        }
        if report.seq <= self.last_seq {
            return Err(Fault::BadSequence);
        }
        self.last_seq = report.seq;
        if report.end_ns - report.begin_ns > MAX_SPAN_NS {
            return Err(Fault::TooSlow);
        }
        let read = DirectRead {
            raw: report.raw,
            begin_ns: report.begin_ns,
            end_ns: report.end_ns,
            seq: report.seq,
        };
        if read.age_ns(after) > MAX_AGE_NS {
            return Err(Fault::Stale);
        }
        Ok(read)
    }
}
