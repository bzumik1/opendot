use crate::cpld::{ATTRIBUTE, CpldDevice, CpldIdentity, CpldOpener, DRIVER, Fault, Model};
use crate::mute::SW_MUTE_DEVICE;
use crate::mute_sensor::EV_SW;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

const MUTE_LINE: u32 = 4;
const ACTIVE_LOW: u32 = 1;

pub type SysfsCheck = fn(&File) -> io::Result<bool>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventNode {
    pub major: u64,
    pub minor: u64,
}

impl EventNode {
    pub fn from_rdev(rdev: u64) -> EventNode {
        EventNode {
            major: (rdev >> 8 & 0xfff) | (rdev >> 32 & 0xffff_f000),
            minor: (rdev & 0xff) | (rdev >> 12 & 0xffff_ff00),
        }
    }
}

#[derive(Clone)]
pub struct SysfsOpener {
    pub sys: PathBuf,
    pub device: PathBuf,
    pub input: EventNode,
    pub is_sysfs: SysfsCheck,
}

pub struct SysfsCpld {
    file: File,
    sys: PathBuf,
    dir: PathBuf,
    input: EventNode,
    is_sysfs: SysfsCheck,
}

impl crate::cpld::CpldSensor<SysfsOpener> {
    pub fn irq_faults(&mut self) -> Option<u64> {
        self.fault_value("mute_irq_faults")
    }

    pub fn gpio_fault(&mut self) -> Option<bool> {
        match self.fault_value("mute_gpio_fault")? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn fault_value(&mut self, attribute: &str) -> Option<u64> {
        let known = self.identity()?.clone();
        let held = self.held_device()?;
        if held.identity().ok()? != known {
            return None;
        }
        let path = held.dir.join(attribute);
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let file = File::open(&path).ok()?;
        if !(held.is_sysfs)(&file).ok()? {
            return None;
        }
        let mut bytes = [0; 22];
        let n = file.read_at(&mut bytes, 0).ok()?;
        let text = std::str::from_utf8(&bytes[..n]).ok()?.strip_suffix("\n")?;
        let faults: u64 = text.parse().ok()?;
        (text == faults.to_string() && held.identity().ok()? == known).then_some(faults)
    }
}

impl CpldOpener for SysfsOpener {
    type Device = SysfsCpld;

    fn open(&mut self) -> Result<SysfsCpld, Fault> {
        let failed = |e: io::Error| Fault::OpenFailed(e.into());
        let dir = fs::canonicalize(&self.device).map_err(failed)?;
        Ok(SysfsCpld {
            file: File::open(dir.join(ATTRIBUTE)).map_err(failed)?,
            sys: fs::canonicalize(&self.sys).map_err(failed)?,
            dir,
            input: self.input,
            is_sysfs: self.is_sysfs,
        })
    }
}

pub fn still_bound(opener: &mut impl CpldOpener, known: Option<&CpldIdentity>) -> io::Result<()> {
    let refused = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
    let known = known.ok_or_else(|| refused("no identified CPLD".to_string()))?;
    let found = opener.open().and_then(|mut d| d.identity());
    match found {
        Ok(found) if found == *known => Ok(()),
        Ok(_) => Err(refused(Fault::IdentityChanged.name())),
        Err(fault) => Err(refused(fault.name())),
    }
}

fn link_name(path: &Path) -> io::Result<String> {
    let target = fs::canonicalize(path)?;
    Ok(target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned())
}

fn cells<const N: usize>(path: &Path) -> io::Result<Option<[u32; N]>> {
    let bytes = fs::read(path)?;
    let (cells, rest) = bytes.as_chunks::<4>();
    let cells: Vec<u32> = cells.iter().map(|c| u32::from_be_bytes(*c)).collect();
    Ok(cells.try_into().ok().filter(|_| rest.is_empty()))
}

fn is_mute_switch(key: &Path) -> bool {
    let is = |name, value| matches!(cells(&key.join(name)), Ok(Some([v])) if v == value);
    is("linux,input-type", EV_SW as u32) && is("linux,code", SW_MUTE_DEVICE as u32)
}

impl SysfsCpld {
    fn wiring(&self, phandle: u32) -> Result<bool, Fault> {
        let failed = |e: io::Error| Fault::IdentityFailed(e.into());
        let keys = self.sys.join(format!(
            "dev/char/{}:{}/device/device/of_node",
            self.input.major, self.input.minor
        ));
        let mut switches = Vec::new();
        for entry in fs::read_dir(keys).map_err(failed)? {
            let key = entry.map_err(failed)?.path();
            if is_mute_switch(&key) {
                switches.push(key);
            }
        }
        let [switch] = switches.as_slice() else {
            return Err(Fault::NotWired);
        };
        match cells(&switch.join("gpios")).map_err(failed)? {
            Some([chip, MUTE_LINE, flags]) if chip == phandle => Ok(flags & ACTIVE_LOW != 0),
            _ => Err(Fault::NotWired),
        }
    }
}

impl CpldDevice for SysfsCpld {
    fn identity(&mut self) -> Result<CpldIdentity, Fault> {
        let failed = |e: io::Error| Fault::IdentityFailed(e.into());
        if !(self.is_sysfs)(&self.file).map_err(failed)? {
            return Err(Fault::NotSysfs);
        }
        if !self.dir.starts_with(self.sys.join("devices"))
            || link_name(&self.dir.join("subsystem")).map_err(failed)? != "i2c"
            || link_name(&self.dir.join("driver")).map_err(failed)? != DRIVER
        {
            return Err(Fault::NotTheCpld);
        }
        let name = fs::read_to_string(self.dir.join("name")).map_err(failed)?;
        let model = Model::parse(name.trim_end()).ok_or(Fault::UnknownModel)?;
        let phandle = match cells(&self.dir.join("of_node/phandle")).map_err(failed)? {
            Some([phandle]) => phandle,
            None => return Err(Fault::NotWired),
        };
        let active_low = self.wiring(phandle)?;
        let held = self.file.metadata().map_err(failed)?;
        let named = fs::metadata(self.dir.join(ATTRIBUTE)).map_err(failed)?;
        if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
            return Err(Fault::Replaced);
        }
        Ok(CpldIdentity {
            path: self.dir.to_string_lossy().into_owned(),
            model,
            phandle,
            active_low,
        })
    }

    fn read_report(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read_at(buf, 0)
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn is_sysfs(file: &File) -> io::Result<bool> {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd;

    const SYSFS_MAGIC: u64 = 0x6265_6572;
    const STATFS_WORDS: usize = 32;

    unsafe extern "C" {
        fn fstatfs(fd: c_int, buf: *mut u64) -> c_int;
    }

    let mut buf = [0u64; STATFS_WORDS];
    if unsafe { fstatfs(file.as_raw_fd(), buf.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf[0] == SYSFS_MAGIC)
}
