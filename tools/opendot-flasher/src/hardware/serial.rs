use super::ACCESS_HINT;
use crate::api::{Outcome, Port, Stop};
use crate::core::plan::Plan;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const BAUD: u32 = 115_200;

static PLAN: LazyLock<Plan> = LazyLock::new(Plan::shipped);

pub(super) struct Wanted<'a> {
    pub vendor: u16,
    pub product: u16,
    pub serial: Option<&'a str>,
}

fn systems(plan: &Plan) -> [Wanted<'_>; 2] {
    [
        Wanted {
            vendor: plan.device.serial.vendor,
            product: plan.device.serial.product,
            serial: None,
        },
        Wanted {
            vendor: plan.usb.installer.vendor_id,
            product: plan.usb.installer.product_id,
            serial: Some(&plan.usb.serial),
        },
    ]
}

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

fn has_serial(device: &Path, wanted: &str) -> io::Result<bool> {
    match fs::read(device.join("serial")) {
        Ok(text) => Ok(text.strip_suffix(b"\n").unwrap_or(&text) == wanted.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn owner_fits(entry: &Path, wanted: &[Wanted]) -> io::Result<bool> {
    let path = fs::canonicalize(entry)?;
    let interface = path.ancestors().find(|part| {
        part.file_name()
            .is_some_and(|name| name.as_encoded_bytes().contains(&b':'))
    });
    let device = interface.and_then(Path::parent).ok_or_else(unknown)?;
    let ids = device_ids(device)?.ok_or_else(unknown)?;
    for one in wanted {
        if ids == (one.vendor, one.product)
            && one
                .serial
                .map_or(Ok(true), |text| has_serial(device, text))?
        {
            return Ok(true);
        }
    }
    Ok(false)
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

pub fn find_in_sysfs(sys: &Path, dev: &Path, plan: &Plan) -> io::Result<Vec<PathBuf>> {
    find_usb_in_sysfs(sys, dev, &systems(plan))
}

pub(super) fn find_usb_in_sysfs(
    sys: &Path,
    dev: &Path,
    wanted: &[Wanted],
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
        if still_listed(&path, owner_fits(&path, wanted))? == Some(true) {
            found.push(dev.join(name));
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(target_os = "macos")]
pub(super) fn find_usb(wanted: &[Wanted]) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for port in serialport::available_ports().map_err(io::Error::other)? {
        if let serialport::SerialPortType::UsbPort(info) = port.port_type
            && wanted.iter().any(|one| {
                (info.vid, info.pid) == (one.vendor, one.product)
                    && one
                        .serial
                        .is_none_or(|text| info.serial_number.as_deref() == Some(text))
            })
            && port.port_name.contains("/cu.")
        {
            found.push(PathBuf::from(port.port_name));
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn find_usb(wanted: &[Wanted]) -> io::Result<Vec<PathBuf>> {
    let root = super::root();
    find_usb_in_sysfs(&root.join("sys"), &root.join("dev"), wanted)
}

fn find_system() -> io::Result<Vec<PathBuf>> {
    find_usb(&systems(&PLAN))
}

pub fn is_present() -> Option<bool> {
    find_system().ok().map(|found| !found.is_empty())
}

pub fn choose(mut found: Vec<PathBuf>) -> Outcome<PathBuf> {
    match found.len() {
        0 => Err(Stop::new(
            "E_LINK",
            format!(
                "No serial port of the flasher was found. The Echo shows one only after the flasher has been loaded. A port of another version of the flasher may be left out, because its USB serial number text has to fit; in that case load the flasher that belongs to this program. {ACCESS_HINT}"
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

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::super::computer::Computer;
    use super::*;

    #[test]
    fn the_program_itself_looks_for_the_old_and_the_new_installer_system() {
        for make in [Computer::with_old_installer, Computer::with_installer] {
            let computer = make();
            assert_eq!(find_system().unwrap(), [computer.port(0)]);
            assert_eq!(is_present(), Some(true));
        }
    }

    #[test]
    fn a_port_is_present_absent_or_unknown() {
        let computer = Computer::new();
        assert_eq!(is_present(), Some(false));
        let id = Plan::shipped().usb.installer;
        computer.plug("1-1", (id.vendor_id, id.product_id), Some("ANOTHER"));
        computer.tty("1-1", 0);
        assert_eq!(is_present(), Some(false));
        let stop = open_system().err().unwrap();
        assert!(
            stop.text
                .contains("load the flasher that belongs to this program")
        );
        computer.hide("class/tty");
        assert_eq!(is_present(), None);
    }
}
