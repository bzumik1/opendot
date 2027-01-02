mod server;

use opendot_flasher::api::{Backend, Hardware, LinkKind, Outcome, Port, UsbPipe};
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::od1::Tuning;
use opendot_flasher::core::plan::{InstallerUsbId, Plan};
use opendot_flasher::hardware::usb::{self, Candidate};
use opendot_flasher::hardware::{ACCESS_HINT, serial};
use server::*;
use std::ffi::CStr;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PTY_BAUD: u32 = if cfg!(target_os = "macos") {
    0
} else {
    serial::BAUD
};

fn device(temp: &Temp, bus: &str, tty: &str, vendor: &str, product: &str) {
    let base = temp.path(&format!("sys/devices/pci0/{bus}"));
    std::fs::create_dir_all(base.join(format!("{bus}:1.0/tty/{tty}"))).unwrap();
    std::fs::write(base.join("idVendor"), format!("{vendor}\n")).unwrap();
    std::fs::write(base.join("idProduct"), format!("{product}\n")).unwrap();
    std::fs::create_dir_all(temp.path("sys/class/tty")).unwrap();
    std::os::unix::fs::symlink(
        base.join(format!("{bus}:1.0/tty/{tty}")),
        temp.path(&format!("sys/class/tty/{tty}")),
    )
    .unwrap();
}

#[test]
fn serial_port_is_found_through_sysfs() {
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    device(&temp, "1-3", "ttyACM1", "1234", "5678");
    device(&temp, "1-4", "ttyACM2", "0525", "a4a8");
    let found = ttys(&temp).unwrap();
    assert_eq!(found, vec![PathBuf::from("/dev/ttyACM0")]);
    assert_eq!(
        serial::choose(found).unwrap(),
        PathBuf::from("/dev/ttyACM0")
    );
}

#[test]
fn serial_lookup_without_a_device() {
    let temp = Temp::new();
    std::fs::create_dir_all(temp.path("sys/class/tty")).unwrap();
    assert!(ttys(&temp).unwrap().is_empty());
    device(&temp, "1-3", "ttyACM1", "1234", "5678");
    let found = ttys(&temp).unwrap();
    let error = serial::choose(found).unwrap_err();
    assert_eq!(error.code, "E_LINK");
    assert!(error.text.contains(ACCESS_HINT));
    assert!(!error.text.contains("sudo cp"));
}

fn ttys(temp: &Temp) -> std::io::Result<Vec<PathBuf>> {
    fits(temp, &Plan::shipped())
}

fn fits(temp: &Temp, plan: &Plan) -> std::io::Result<Vec<PathBuf>> {
    serial::find_in_sysfs(&temp.path("sys"), &PathBuf::from("/dev"), plan)
}

fn numbered(temp: &Temp, bus: &str, tty: &str, id: &InstallerUsbId, serial: Option<&[u8]>) {
    let [vendor, product] = [id.vendor_id, id.product_id].map(|value| format!("{value:04x}"));
    device(temp, bus, tty, &vendor, &product);
    if let Some(serial) = serial {
        let path = temp.path(&format!("sys/devices/pci0/{bus}/serial"));
        std::fs::write(path, serial).unwrap();
    }
}

fn port(number: u32) -> PathBuf {
    PathBuf::from(format!("/dev/ttyACM{number}"))
}

#[test]
fn the_installer_system_is_found_by_its_old_and_its_new_numbers() {
    let plan = Plan::shipped();
    let text = format!("{}\n", plan.usb.serial);
    let old = Temp::new();
    device(&old, "1-2", "ttyACM0", "0525", "a4a7");
    assert_eq!(ttys(&old).unwrap(), [port(0)]);
    let new = Temp::new();
    numbered(
        &new,
        "1-2",
        "ttyACM0",
        &plan.usb.installer,
        Some(text.as_bytes()),
    );
    assert_eq!(ttys(&new).unwrap(), [port(0)]);
    let loader = Temp::new();
    numbered(
        &loader,
        "1-2",
        "ttyACM0",
        &plan.usb.loader,
        Some(text.as_bytes()),
    );
    assert!(ttys(&loader).unwrap().is_empty());
}

#[test]
fn an_old_and_a_new_flasher_together_are_an_error() {
    let plan = Plan::shipped();
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    numbered(
        &temp,
        "1-3",
        "ttyACM1",
        &plan.usb.installer,
        Some(plan.usb.serial.as_bytes()),
    );
    let found = ttys(&temp).unwrap();
    assert_eq!(found, [port(0), port(1)]);
    assert_eq!(serial::choose(found).unwrap_err().code, "E_LINK");
}

#[test]
fn the_new_numbers_with_another_serial_text_are_not_the_installer_system() {
    let plan = Plan::shipped();
    let text = plan.usb.serial.as_str();
    let wrong = [
        None,
        Some(b"".to_vec()),
        Some(b"\xff\n".to_vec()),
        Some(text.to_lowercase().into_bytes()),
        Some(format!("{text}2\n").into_bytes()),
        Some(format!(" {text}\n").into_bytes()),
        Some(text[1..].into()),
    ];
    for serial in wrong {
        let temp = Temp::new();
        numbered(
            &temp,
            "1-2",
            "ttyACM0",
            &plan.usb.installer,
            serial.as_deref(),
        );
        assert!(ttys(&temp).unwrap().is_empty(), "{serial:?}");
    }
    let temp = Temp::new();
    numbered(&temp, "1-2", "ttyACM0", &plan.usb.installer, None);
    std::fs::create_dir(temp.path("sys/devices/pci0/1-2/serial")).unwrap();
    assert!(ttys(&temp).is_err());
}

#[test]
fn changed_numbers_in_the_plan_change_what_is_looked_for() {
    let shipped = Plan::shipped();
    let mut plan = shipped.clone();
    plan.usb.installer.product_id = 0xbee2;
    plan.usb.serial = "ANOTHER".into();
    plan.device.serial.product = 0xbee3;
    let temp = Temp::new();
    let text = Some(shipped.usb.serial.as_bytes());
    numbered(&temp, "1-1", "ttyACM0", &shipped.usb.installer, text);
    device(&temp, "1-2", "ttyACM1", "0525", "a4a7");
    numbered(
        &temp,
        "1-3",
        "ttyACM2",
        &plan.usb.installer,
        Some(b"ANOTHER\n"),
    );
    device(&temp, "1-4", "ttyACM3", "0525", "bee3");
    assert_eq!(fits(&temp, &shipped).unwrap(), [port(0), port(1)]);
    assert_eq!(fits(&temp, &plan).unwrap(), [port(2), port(3)]);
}

#[test]
fn a_tty_list_that_cannot_be_read_is_not_an_empty_one() {
    let temp = Temp::new();
    assert!(ttys(&temp).is_err());
}

#[test]
fn a_tty_that_goes_away_while_it_is_read_is_no_error() {
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    std::os::unix::fs::symlink(temp.path("gone"), temp.path("sys/class/tty/ttyACM9")).unwrap();
    assert_eq!(ttys(&temp).unwrap(), vec![PathBuf::from("/dev/ttyACM0")]);
}

#[test]
fn a_tty_whose_identity_cannot_be_told_is_unknown_and_not_absent() {
    for (file, content) in [
        ("idVendor", Some("zz\n")),
        ("idProduct", Some("")),
        ("idProduct", None),
        ("idVendor", None),
    ] {
        let temp = Temp::new();
        device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
        let path = temp.path("sys/devices/pci0/1-2").join(file);
        match content {
            Some(content) => std::fs::write(path, content).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
        assert!(ttys(&temp).is_err(), "{file} {content:?}");
    }
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    let path = temp.path("sys/devices/pci0/1-2/idVendor");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(ttys(&temp).is_err());
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    for file in ["idVendor", "idProduct"] {
        std::fs::remove_file(temp.path("sys/devices/pci0/1-2").join(file)).unwrap();
        std::fs::write(temp.path("sys/devices/pci0").join(file), "1d6b\n").unwrap();
    }
    assert!(ttys(&temp).is_err());
}

fn listed(temp: &Temp, name: &str, vendor: Option<&str>, product: Option<&str>) {
    let base = temp.path(&format!("sys/bus/usb/devices/{name}"));
    std::fs::create_dir_all(&base).unwrap();
    for (file, value) in [("idVendor", vendor), ("idProduct", product)] {
        if let Some(value) = value {
            std::fs::write(base.join(file), format!("{value}\n")).unwrap();
        }
    }
}

#[test]
fn the_usb_list_of_linux_is_complete_or_unknown() {
    let temp = Temp::new();
    assert!(usb::find_in_sysfs(&temp.path("sys")).is_err());
    listed(&temp, "usb1", None, None);
    listed(&temp, "1-1:1.0", None, None);
    listed(&temp, "1-1", Some("1234"), Some("4ee0"));
    std::os::unix::fs::symlink(temp.path("gone"), temp.path("sys/bus/usb/devices/1-9")).unwrap();
    assert!(!usb::find_in_sysfs(&temp.path("sys")).unwrap());
    listed(&temp, "1-2", Some("18d1"), Some("4ee0"));
    assert!(usb::find_in_sysfs(&temp.path("sys")).unwrap());
    for (vendor, product) in [
        (Some("18d1"), None),
        (Some("?"), Some("4ee0")),
        (None, None),
    ] {
        let temp = Temp::new();
        listed(&temp, "1-3", vendor, product);
        assert!(usb::find_in_sysfs(&temp.path("sys")).is_err());
    }
}

#[test]
fn two_flashers_are_an_error() {
    let temp = Temp::new();
    device(&temp, "1-2", "ttyACM0", "0525", "a4a7");
    device(&temp, "2-2", "ttyACM1", "0525", "a4a7");
    let found = ttys(&temp).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(serial::choose(found).unwrap_err().code, "E_LINK");
}

fn candidate(vendor: u16, product: u16, interfaces: &[(u8, u8, u8, u8)]) -> Candidate {
    Candidate {
        vendor,
        product,
        interfaces: interfaces.to_vec(),
    }
}

#[test]
fn usb_interface_selection() {
    let good = candidate(
        0x18d1,
        0x4ee0,
        &[(0, 0x08, 0x06, 0x50), (1, 0xff, 0x42, 0x03)],
    );
    assert_eq!(usb::matching_interface(&good), Some(1));
    assert_eq!(
        usb::matching_interface(&candidate(0x18d1, 0x4ee0, &[(0, 0xff, 0x42, 0x01)])),
        None
    );
    assert_eq!(
        usb::matching_interface(&candidate(0x18d1, 0x4ee1, &[(0, 0xff, 0x42, 0x03)])),
        None
    );
    assert_eq!(
        usb::matching_interface(&candidate(0x18d2, 0x4ee0, &[(0, 0xff, 0x42, 0x03)])),
        None
    );
    let others = [
        candidate(0x1234, 0x5678, &[]),
        good,
        candidate(0x18d1, 0x4ee0, &[(2, 0xff, 0x42, 0x03)]),
    ];
    assert_eq!(usb::pick(&others[..2]).unwrap(), 1);
    assert_eq!(usb::pick(&others).unwrap_err().code, "E_LINK");
    let none = usb::pick(&others[..1]).unwrap_err();
    assert!(none.text.contains(ACCESS_HINT));
    assert!(!none.text.contains("sudo cp"));
}

struct Pty {
    master: std::fs::File,
    slave: PathBuf,
    _keep: OwnedFd,
}

fn pty() -> Pty {
    let mut master = 0;
    let mut slave = 0;
    let mut name = [0 as libc::c_char; 128];
    let status = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            name.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, 0);
    let path = unsafe { CStr::from_ptr(name.as_ptr()) }
        .to_str()
        .unwrap()
        .to_owned();
    unsafe {
        let flags = libc::fcntl(master, libc::F_GETFL);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    Pty {
        master: unsafe { std::fs::File::from_raw_fd(master) },
        slave: PathBuf::from(path),
        _keep: unsafe { OwnedFd::from_raw_fd(slave) },
    }
}

fn raw_mode(pty: &Pty) {
    let fd = std::os::fd::AsRawFd::as_raw_fd(&pty.master);
    unsafe {
        let mut attrs: libc::termios = std::mem::zeroed();
        libc::tcgetattr(fd, &mut attrs);
        libc::cfmakeraw(&mut attrs);
        libc::tcsetattr(fd, libc::TCSANOW, &attrs);
    }
}

#[test]
fn serial_port_over_a_pty() {
    use std::io::Write;
    let mut pty = pty();
    raw_mode(&pty);
    let mut port: Box<dyn Port> = serial::open_at(&pty.slave, PTY_BAUD).unwrap();
    port.send(b"hello flasher\n").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let mut got = [0u8; 64];
    let count = pty.master.read(&mut got).unwrap();
    assert_eq!(&got[..count], b"hello flasher\n");
    pty.master.write_all(b"pong").unwrap();
    let mut buffer = [0u8; 16];
    let count = port.receive(&mut buffer, Duration::from_secs(2)).unwrap();
    assert_eq!(&buffer[..count], b"pong");
    let started = std::time::Instant::now();
    let count = port
        .receive(&mut buffer, Duration::from_millis(150))
        .unwrap();
    assert_eq!(count, 0);
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn serial_port_is_exclusive() {
    let pty = pty();
    let first = serial::open_at(&pty.slave, PTY_BAUD).unwrap();
    let second = serial::open_at(&pty.slave, PTY_BAUD);
    assert!(second.is_err());
    assert!(!second.err().unwrap().text.is_empty());
    drop(first);
}

#[test]
fn serial_path_that_is_not_there() {
    let error = serial::open_path(&PathBuf::from("/dev/does-not-exist-opendot"))
        .err()
        .unwrap();
    assert_eq!(error.code, "E_LINK");
}

struct Plugged(Mutex<Option<LinkKind>>);

impl Hardware for Plugged {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("looking opens nothing")
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        panic!("looking opens nothing")
    }

    fn seen(&self) -> Option<LinkKind> {
        *self.0.lock().unwrap()
    }
}

#[test]
fn what_is_plugged_in_is_told_without_opening_it() {
    let temp = Temp::new();
    let hardware = Arc::new(Plugged(Mutex::new(None)));
    let engine = Engine::open(
        temp.path("session"),
        None,
        hardware.clone(),
        Arc::new(Plan::shipped()),
        Tuning::default(),
    )
    .unwrap();
    let mut version = engine.wait(0, Duration::ZERO);
    for seen in [LinkKind::None, LinkKind::Fastboot, LinkKind::Serial] {
        *hardware.0.lock().unwrap() = Some(seen);
        engine.look();
        assert_eq!(engine.snapshot().seen, Some(seen));
        let next = engine.wait(0, Duration::ZERO);
        assert!(next > version);
        engine.look();
        assert_eq!(engine.wait(0, Duration::ZERO), next);
        version = next;
    }
}
