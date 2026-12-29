use super::ACCESS_HINT;
use crate::api::{Outcome, Port, Stop};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const VENDOR: u16 = 0x0525;
pub const PRODUCT: u16 = 0xa4a7;
pub const BAUD: u32 = 115_200;

fn read_id(path: &Path) -> io::Result<Option<u16>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    u16::from_str_radix(text.trim(), 16)
        .map(Some)
        .map_err(|_| unknown())
}

fn unknown() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "a connected device does not tell what it is",
    )
}

pub(super) fn device_ids(device: &Path) -> io::Result<Option<(u16, u16)>> {
    let vendor = read_id(&device.join("idVendor"))?;
    let product = read_id(&device.join("idProduct"))?;
    match (vendor, product) {
        (Some(vendor), Some(product)) => Ok(Some((vendor, product))),
        (None, None) => Ok(None),
        _ => Err(unknown()),
    }
}

fn owner_ids(entry: &Path) -> io::Result<(u16, u16)> {
    let path = fs::canonicalize(entry)?;
    let interface = path.ancestors().find(|part| {
        part.file_name()
            .is_some_and(|name| name.as_encoded_bytes().contains(&b':'))
    });
    let device = interface.and_then(Path::parent).ok_or_else(unknown)?;
    device_ids(device)?.ok_or_else(unknown)
}

pub(super) fn still_listed<T>(entry: &Path, read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(error) => match fs::metadata(entry) {
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(error),
        },
    }
}

pub fn find_in_sysfs(sys: &Path, dev: &Path) -> io::Result<Vec<PathBuf>> {
    find_usb_in_sysfs(sys, dev, VENDOR, PRODUCT)
}

pub(super) fn find_usb_in_sysfs(
    sys: &Path,
    dev: &Path,
    wanted_vendor: u16,
    wanted_product: u16,
) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(sys.join("class/tty"))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("ttyACM") {
            continue;
        }
        let path = entry.path();
        if still_listed(&path, owner_ids(&path))? == Some((wanted_vendor, wanted_product)) {
            found.push(dev.join(name));
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(target_os = "macos")]
pub(super) fn find_usb(vendor: u16, product: u16) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for port in serialport::available_ports().map_err(io::Error::other)? {
        if let serialport::SerialPortType::UsbPort(info) = port.port_type
            && info.vid == vendor
            && info.pid == product
            && port.port_name.contains("/cu.")
        {
            found.push(PathBuf::from(port.port_name));
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn find_usb(vendor: u16, product: u16) -> io::Result<Vec<PathBuf>> {
    find_usb_in_sysfs(Path::new("/sys"), Path::new("/dev"), vendor, product)
}

fn find_system() -> io::Result<Vec<PathBuf>> {
    find_usb(VENDOR, PRODUCT)
}

pub fn is_present() -> Option<bool> {
    find_system().ok().map(|found| !found.is_empty())
}

pub fn choose(mut found: Vec<PathBuf>) -> Outcome<PathBuf> {
    match found.len() {
        0 => Err(Stop::new(
            "E_LINK",
            format!(
                "No serial port of the flasher was found. The Echo shows one only after the flasher has been loaded. {ACCESS_HINT}"
            ),
        )),
        1 => Ok(found.remove(0)),
        _ => Err(Stop::new(
            "E_LINK",
            "More than one serial port that looks like the flasher was found. Unplug every other Echo and try again.",
        )),
    }
}

pub fn open_system() -> Outcome<Box<dyn Port>> {
    let found = find_system().map_err(|error| {
        Stop::new(
            "E_LINK",
            format!("The serial ports could not be listed: {error}"),
        )
    })?;
    open_path(&choose(found)?)
}

pub struct Serial {
    port: serialport::TTYPort,
}

pub fn open_path(path: &Path) -> Outcome<Box<dyn Port>> {
    open_at(path, BAUD)
}

pub fn open_at(path: &Path, baud: u32) -> Outcome<Box<dyn Port>> {
    let port = open_tty(path, baud).map_err(|error| open_error(&error))?;
    Ok(Box::new(Serial::new(port)))
}

pub(super) fn open_tty(path: &Path, baud: u32) -> serialport::Result<serialport::TTYPort> {
    let name = path.to_string_lossy().into_owned();
    serialport::new(name, baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_millis(100))
        .open_native()
}

fn open_error(error: &serialport::Error) -> Stop {
    let denied = matches!(
        &error.kind,
        serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied)
    );
    let busy = error.description.to_lowercase().contains("would block")
        || error.description.to_lowercase().contains("busy")
        || matches!(
            &error.kind,
            serialport::ErrorKind::Io(io::ErrorKind::WouldBlock)
        );
    if denied {
        Stop::new(
            "E_LINK",
            format!("The serial port may not be opened by this user. {ACCESS_HINT}"),
        )
    } else if busy {
        Stop::new(
            "E_LINK",
            "The serial port of the flasher is in use by another program. Close it and try again.",
        )
    } else {
        Stop::new(
            "E_LINK",
            format!("The serial port could not be opened: {error}"),
        )
    }
}

impl Serial {
    pub(super) fn new(port: serialport::TTYPort) -> Serial {
        Serial { port }
    }

    pub(super) fn drain(&self, limit: Duration) -> io::Result<()> {
        use serialport::SerialPort;
        let deadline = Instant::now() + limit;
        while self.port.bytes_to_write().map_err(io::Error::from)? > 0 {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

impl Port for Serial {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        use serialport::SerialPort;
        self.port
            .set_timeout(Duration::from_secs(10))
            .map_err(io::Error::from)?;
        self.port.write_all(data)
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        use serialport::SerialPort;
        if buffer.is_empty() {
            return Ok(0);
        }
        self.port
            .set_timeout(limit.max(Duration::from_millis(1)))
            .map_err(io::Error::from)?;
        match self.port.read(buffer) {
            Ok(count) => Ok(count),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(0)
            }
            Err(error) => Err(error),
        }
    }
}
