use super::{ACCESS_HINT, serial, usb};
use crate::api::{Outcome, Port, Stop, Watch};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{Builder, sleep};
use std::time::{Duration, Instant, SystemTime};

pub const VENDOR: u16 = 0x0e8d;
pub const PRODUCT: u16 = 0x2000;
pub const BAUD: u32 = 921_600;
const POLL: Duration = Duration::from_millis(10);
const DENIED_GRACE: Duration = Duration::from_millis(300);
const DRAIN_LIMIT: Duration = Duration::from_secs(10);
const WATCH_POLL: Duration = Duration::from_millis(50);
pub const WATCH_GAP: Duration = Duration::from_millis(300);
const WANTED: [serial::Wanted; 1] = [serial::Wanted {
    vendor: VENDOR,
    product: PRODUCT,
    serial: None,
}];

pub fn find_in_sysfs(sys: &Path, dev: &Path) -> io::Result<Vec<PathBuf>> {
    serial::find_usb_in_sysfs(sys, dev, &WANTED)
}

pub(super) fn find_system() -> io::Result<Vec<PathBuf>> {
    serial::find_usb(&WANTED)
}

struct Download(serial::Serial);

impl Port for Download {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.send(data)?;
        self.0.drain(DRAIN_LIMIT)
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> io::Result<usize> {
        self.0.receive(buffer, limit)
    }
}

fn open(path: &Path) -> serialport::Result<Box<dyn Port>> {
    use serialport::SerialPort;
    let mut port = serial::open_tty(path, BAUD)?;
    port.write_data_terminal_ready(false)?;
    port.write_request_to_send(true)?;
    Ok(Box::new(Download(serial::Serial::new(port))))
}

fn other_echo() -> Option<bool> {
    Some(serial::is_present()? | usb::is_present()?)
}

pub fn wait(limit: Duration, stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
    wait_with(limit, stop, &mut find_system, &mut other_echo, &mut open)
}

pub fn wait_with(
    limit: Duration,
    stop: &AtomicBool,
    find: &mut dyn FnMut() -> io::Result<Vec<PathBuf>>,
    other: &mut dyn FnMut() -> Option<bool>,
    open: &mut dyn FnMut(&Path) -> serialport::Result<Box<dyn Port>>,
) -> Outcome<Box<dyn Port>> {
    let deadline = Instant::now() + limit;
    let mut failure = None;
    let mut denied_since = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Stop::new(
                "E_BL2",
                "Waiting for the download window was stopped. Nothing was sent.",
            ));
        }
        match find() {
            Ok(found) => match found.as_slice() {
                [] => {}
                [path] => {
                    match other() {
                        Some(false) => {}
                        Some(true) => {
                            return Err(Stop::new(
                                "E_LINK",
                                "Another Echo is connected, in fastboot mode or with the flasher running. Unplug it and try again.",
                            ));
                        }
                        None => {
                            return Err(Stop::new(
                                "E_LINK",
                                "The connected devices could not be listed, so another Echo cannot be ruled out. Nothing was sent.",
                            ));
                        }
                    }
                    match open(path) {
                        Ok(port) => return Ok(port),
                        Err(error) => {
                            if matches!(
                                error.kind,
                                serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied)
                            ) && denied_since.get_or_insert_with(Instant::now).elapsed()
                                >= DENIED_GRACE
                            {
                                return Err(denied());
                            }
                            failure = Some(error);
                        }
                    }
                }
                _ => {
                    return Err(Stop::new(
                        "E_LINK",
                        "More than one Echo in download mode is connected. Unplug every other Echo and try again.",
                    ));
                }
            },
            Err(error) => {
                return Err(Stop::new(
                    "E_LINK",
                    format!("The serial ports could not be listed: {error}"),
                ));
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        sleep(POLL);
    }
    Err(match failure {
        Some(error)
            if matches!(
                error.kind,
                serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied)
            ) =>
        {
            denied()
        }
        Some(error) => Stop::new(
            "E_LINK",
            format!("The download port of the Echo could not be opened: {error}"),
        ),
        None => Stop::new(
            "E_BL2",
            "The download window of the Echo did not appear. Nothing was sent. Unplug the cable, plug it in again and retry.",
        ),
    })
}

pub type Moment = (Instant, SystemTime);

fn moment() -> Moment {
    (Instant::now(), SystemTime::now())
}

pub struct Tally {
    windows: usize,
    open: bool,
    gap: bool,
    last: Moment,
}

impl Tally {
    pub fn new(start: Moment) -> Tally {
        Tally {
            windows: 0,
            open: false,
            gap: false,
            last: start,
        }
    }

    fn gap_until(&self, now: Moment) -> bool {
        let wall = now
            .1
            .duration_since(self.last.1)
            .unwrap_or_else(|error| error.duration());
        now.0.duration_since(self.last.0).max(wall) > WATCH_GAP
    }

    pub fn look(&mut self, found: io::Result<bool>, start: Moment, end: Moment) {
        let Ok(open) = found else {
            return;
        };
        self.gap |= self.gap_until(end);
        self.windows += usize::from(open && !self.open);
        self.open = open;
        self.last = start;
    }

    pub fn windows(&self, now: Moment) -> Option<usize> {
        (!self.gap && !self.gap_until(now)).then_some(self.windows)
    }
}

struct Watcher {
    tally: Arc<Mutex<Tally>>,
    stop: Arc<AtomicBool>,
}

impl Watch for Watcher {
    fn windows(&self) -> Option<usize> {
        let tally = self.tally.lock().unwrap_or_else(PoisonError::into_inner);
        tally.windows(moment())
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn watch(mut find: impl FnMut() -> io::Result<bool> + Send + 'static) -> Box<dyn Watch> {
    let tally = Arc::new(Mutex::new(Tally::new(moment())));
    let stop = Arc::new(AtomicBool::new(false));
    let (shared, ended) = (tally.clone(), stop.clone());
    let _ = Builder::new().spawn(move || {
        while !ended.load(Ordering::SeqCst) {
            let start = moment();
            let found = find();
            shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .look(found, start, moment());
            sleep(WATCH_POLL);
        }
    });
    Box::new(Watcher { tally, stop })
}

fn denied() -> Stop {
    Stop::new(
        "E_LINK",
        format!("The download port of the Echo may not be opened by this user. {ACCESS_HINT}"),
    )
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::super::computer::Computer;
    use super::*;

    #[test]
    fn another_echo_is_seen_with_the_flasher_or_in_fastboot_mode() {
        let computer = Computer::new();
        computer.plug("1-2", (VENDOR, PRODUCT), None);
        computer.tty("1-2", 1);
        assert_eq!(other_echo(), Some(false));
        computer.plug("1-3", (usb::VENDOR, usb::PRODUCT), None);
        assert_eq!(other_echo(), Some(true));
        for make in [Computer::with_old_installer, Computer::with_installer] {
            let _computer = make();
            assert_eq!(other_echo(), Some(true));
        }
        for list in ["class/tty", "bus/usb/devices"] {
            let computer = Computer::new();
            computer.hide(list);
            assert_eq!(other_echo(), None, "{list}");
        }
    }

    #[test]
    fn the_program_itself_refuses_another_echo_before_it_opens_a_port() {
        for make in [Computer::with_old_installer, Computer::with_installer] {
            let computer = make();
            computer.plug("1-2", (VENDOR, PRODUCT), None);
            computer.tty("1-2", 1);
            let stop = wait(Duration::ZERO, &AtomicBool::new(false)).err().unwrap();
            assert_eq!(stop.code, "E_LINK");
            assert!(
                stop.text.starts_with("Another Echo is connected"),
                "{stop:?}"
            );
        }
    }
}
