use super::ACCESS_HINT;
use crate::api::{Outcome, Port, Stop};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const VENDOR: u16 = 0x0525;
pub const PRODUCT: u16 = 0xa4a7;
pub const BAUD: u32 = 115_200;

fn read_id(path: &Path) -> Option<u16> {
    let text = fs::read_to_string(path).ok()?;
    u16::from_str_radix(text.trim(), 16).ok()
}

pub fn find_in_sysfs(sys: &Path, dev: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(sys.join("class/tty")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("ttyACM") {
            continue;
        }
        let Ok(real) = fs::canonicalize(entry.path()) else {
            continue;
        };
        for parent in real.ancestors().skip(1) {
            let vendor = read_id(&parent.join("idVendor"));
            let product = read_id(&parent.join("idProduct"));
            if let (Some(vendor), Some(product)) = (vendor, product) {
                if vendor == VENDOR && product == PRODUCT {
                    found.push(dev.join(name));
                }
                break;
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(target_os = "macos")]
fn find_system() -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    if let Ok(ports) = serialport::available_ports() {
        for port in ports {
            if let serialport::SerialPortType::UsbPort(info) = port.port_type
                && info.vid == VENDOR
                && info.pid == PRODUCT
                && port.port_name.contains("/cu.")
            {
                found.push(PathBuf::from(port.port_name));
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(not(target_os = "macos"))]
fn find_system() -> io::Result<Vec<PathBuf>> {
    find_in_sysfs(Path::new("/sys"), Path::new("/dev"))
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
    let name = path.to_string_lossy().into_owned();
    let port = serialport::new(name, baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_millis(100))
        .open_native()
        .map_err(|error| open_error(&error))?;
    Ok(Box::new(Serial { port }))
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
