use super::echo::{Echo, Runs};
use super::samples::Samples;
use crate::api::{Fault, Hardware, LinkKind, Outcome, Port, Stop, UsbPipe, Watch};
use crate::core::od1::Tuning;
use crate::core::plan::Slot;
use crate::core::release::Fetch;
use crate::core::simple::outside::{Answer, Clock, Disk, Disks, Login, Reach};
use crate::core::simple::{Outside, Setup, SimpleEngine};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

const DISK_FREE: u64 = 16 << 30;
const GIVEN_UP: Duration = Duration::from_secs(86_400);
const ARMING: Duration = Duration::from_millis(2000);
const MISSED: Duration = Duration::from_millis(5000);
const TRIAL_SILENCE: u32 = 6;
const RETURN_SILENCE: u32 = 8;

enum Trial {
    Not,
    Starting(u32),
    Running(u32),
    Over,
}

struct Plug {
    pulled: bool,
    missed: bool,
    trial: Trial,
}

pub(super) struct Room {
    echo: Arc<Echo>,
    fault: Fault,
    speed: u32,
    disk: PathBuf,
    cancelled: AtomicBool,
    unplugged: AtomicBool,
    holding: AtomicBool,
    plug: Mutex<Plug>,
    started: Instant,
    passed: Mutex<Duration>,
}

impl Room {
    fn plug(&self) -> MutexGuard<'_, Plug> {
        self.plug.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn pause(&self, time: Duration) {
        if !self.cancelled() {
            sleep(time / self.speed);
        }
    }

    fn powered_again(&self) {
        self.unplugged.store(false, Ordering::SeqCst);
        self.plug().pulled = false;
    }

    pub(super) fn fault(&self) -> Fault {
        self.fault
    }

    pub(super) fn speed(&self) -> u32 {
        self.speed
    }

    pub(super) fn unplug(&self) {
        self.unplugged.store(true, Ordering::SeqCst);
        if !std::mem::replace(&mut self.plug().pulled, true) {
            self.echo.power();
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.echo.power();
    }

    fn gate(&self) -> Outcome<()> {
        if self.cancelled() {
            return Err(Stop::new("E_LINK", "The demo was started again."));
        }
        Ok(())
    }
}

struct Download {
    out: VecDeque<u8>,
    stage: usize,
    length: usize,
    got: Vec<u8>,
}

impl Port for Download {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        match self.stage {
            0 => {
                self.out.push_back(0x5f);
                self.stage = 1;
            }
            1..=3 => {
                self.out.extend(data.first().map(|byte| !byte));
                self.stage += 1;
            }
            4 => {
                self.out.push_back(0xd7);
                self.stage += 1;
            }
            5..=7 => {
                self.out.extend(data);
                if self.stage == 6 {
                    self.length = <[u8; 4]>::try_from(data)
                        .map(|bytes| u32::from_be_bytes(bytes) as usize)
                        .unwrap_or(0);
                }
                if self.stage == 7 {
                    self.out.extend([0, 0]);
                }
                self.stage += 1;
            }
            8 => {
                self.got.extend_from_slice(data);
                if self.got.len() >= self.length {
                    let (mut low, mut high) = (0, 0);
                    for pair in self.got.chunks(2) {
                        low ^= pair[0];
                        high ^= pair.get(1).copied().unwrap_or(0);
                    }
                    self.out.extend([high, low, 0, 0]);
                    self.stage += 1;
                }
            }
            9 => {
                self.out.push_back(0xd5);
                self.stage += 1;
            }
            _ => self.out.extend([0xff, 0xff, 0xff, 0xff, 0, 0]),
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
        match (self.out.pop_front(), buffer.first_mut()) {
            (Some(byte), Some(slot)) => {
                *slot = byte;
                Ok(1)
            }
            _ => Ok(0),
        }
    }
}

struct OneWindow;

impl Watch for OneWindow {
    fn windows(&self) -> Option<usize> {
        Some(1)
    }
}

impl Hardware for Room {
    fn watch(&self) -> Box<dyn Watch> {
        Box::new(OneWindow)
    }

    fn serial(&self) -> Outcome<Box<dyn Port>> {
        self.gate()?;
        self.echo.serial_port()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        self.gate()?;
        self.echo.loader_pipe()
    }

    fn seen(&self) -> Option<LinkKind> {
        let unplugged = self.unplugged.load(Ordering::SeqCst) || self.cancelled();
        self.holding.store(!unplugged, Ordering::SeqCst);
        if unplugged {
            let first = !std::mem::replace(&mut self.plug().pulled, true);
            if first {
                self.echo.power();
            }
            return Some(LinkKind::None);
        }
        Some(if self.echo.runs() == Runs::Flasher {
            LinkKind::Serial
        } else {
            LinkKind::Fastboot
        })
    }

    fn bl2(&self, limit: Duration, stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        let lost = || Stop::new("E_BL2", "The Echo was not seen.");
        let ended = || self.cancelled() || stop.load(Ordering::SeqCst);
        if self.echo.runs() == Runs::Flasher {
            let end = Instant::now() + limit;
            while self.echo.runs() == Runs::Flasher {
                if ended() || Instant::now() > end {
                    return Err(lost());
                }
                sleep(Duration::from_millis(5));
            }
        } else {
            let missed = self.fault == Fault::MissedWindow
                && !std::mem::replace(&mut self.plug().missed, true);
            self.pause(if missed { MISSED } else { ARMING });
            self.powered_again();
            if missed {
                return Err(lost());
            }
        }
        if ended() {
            return Err(lost());
        }
        self.echo.run_loader();
        Ok(Box::new(Download {
            out: VecDeque::new(),
            stage: 0,
            length: 0,
            got: Vec::new(),
        }))
    }
}

impl Reach for Room {
    fn report(&self, _login: &Login, command: &str) -> Outcome<Answer> {
        self.powered_again();
        let nonce = command
            .strip_prefix("n=")
            .and_then(|rest| rest.split_once(';'))
            .map(|(nonce, _)| nonce);
        let mac = self
            .echo
            .access_file("wlan-mac")
            .and_then(|data| String::from_utf8(data).ok());
        let (Some(nonce), Some(mac)) = (nonce, mac) else {
            return Ok(Answer::Silent);
        };
        if self.cancelled() || self.fault == Fault::NoStart || self.echo.runs() == Runs::Flasher {
            return Ok(Answer::Silent);
        }
        let mac = mac.trim().to_lowercase();
        let mut plug = self.plug();
        let trial = match plug.trial {
            Trial::Not | Trial::Over => None,
            Trial::Starting(0) => {
                plug.trial = Trial::Running(RETURN_SILENCE);
                Some(Slot::A)
            }
            Trial::Starting(left) => {
                plug.trial = Trial::Starting(left - 1);
                return Ok(Answer::Silent);
            }
            Trial::Running(0) => {
                plug.trial = Trial::Over;
                self.echo.power();
                None
            }
            Trial::Running(left) => {
                plug.trial = Trial::Running(left - 1);
                return Ok(Answer::Silent);
            }
        };
        let line = self.echo.report(nonce, trial, &mac);
        Ok(line.map_or(Answer::Silent, Answer::Line))
    }

    fn send(&self, _login: &Login, command: &str) -> Outcome<Answer> {
        if command.contains("try-a") && !self.cancelled() {
            self.echo.power();
            self.plug().trial = Trial::Starting(TRIAL_SILENCE);
        }
        Ok(Answer::Silent)
    }
}

impl Clock for Room {
    fn now(&self) -> Instant {
        let passed = *self.passed.lock().unwrap_or_else(PoisonError::into_inner);
        let given_up = if self.cancelled() {
            GIVEN_UP
        } else {
            Duration::ZERO
        };
        self.started + passed + given_up
    }

    fn sleep(&self, time: Duration) {
        if self.cancelled() {
            return;
        }
        if self.holding.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(20));
            return;
        }
        self.pause(if time > Duration::from_secs(1) {
            time / 20
        } else {
            time
        });
        *self.passed.lock().unwrap_or_else(PoisonError::into_inner) += time;
    }
}

impl Disks for Room {
    fn list(&self, _session: &Path) -> Vec<Disk> {
        vec![Disk {
            id: "demo".to_owned(),
            name: "Demo USB stick".to_owned(),
            free: DISK_FREE,
            path: self.disk.clone(),
        }]
    }
}

struct Published {
    files: BTreeMap<String, Vec<u8>>,
    room: Arc<Room>,
}

impl Fetch for Published {
    fn pin(&self, _tag: Option<&str>) -> Outcome<()> {
        Ok(())
    }

    fn get(&self, name: &str, _limit: u64, sink: &mut dyn Write) -> Outcome<()> {
        self.room.gate()?;
        let data = self
            .files
            .get(name)
            .ok_or_else(|| Stop::new("E_RELEASE", "The demo release has no such file."))?;
        self.room.pause(Duration::from_millis(100));
        sink.write_all(data)
            .map_err(|_| Stop::new("E_DISK", "The demo release could not be written."))
    }
}

pub(super) struct Guided {
    pub engine: SimpleEngine,
    pub echo: Arc<Echo>,
    pub room: Arc<Room>,
    pub folder: PathBuf,
    pub flight: AtomicUsize,
}

impl Guided {
    pub fn open(folder: PathBuf, fault: Fault, speed: u32) -> Outcome<Guided> {
        let failed = |error: io::Error| {
            Stop::new(
                "E_FILE",
                format!("The folder of the demo cannot be made: {error}"),
            )
        };
        for name in ["session", "disk"] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder.join(name))
                .map_err(failed)?;
        }
        let disk = fs::canonicalize(folder.join("disk")).map_err(failed)?;
        let mut samples = Samples::factory(fault == Fault::OtherFirmware)?;
        let plan = samples.plan.clone();
        let files = std::mem::take(&mut samples.published);
        let echo = Echo::factory(samples, speed);
        match fault {
            Fault::Cable => {
                echo.break_at("nand", 3);
                echo.break_at("flash write system_a", 0);
            }
            Fault::PowerCut => echo.cut_at("flash write system_a"),
            _ => {}
        }
        let room = Arc::new(Room {
            echo: echo.clone(),
            fault,
            speed,
            disk,
            cancelled: AtomicBool::new(false),
            unplugged: AtomicBool::new(false),
            holding: AtomicBool::new(false),
            plug: Mutex::new(Plug {
                pulled: false,
                missed: false,
                trial: Trial::Not,
            }),
            started: Instant::now(),
            passed: Mutex::new(Duration::ZERO),
        });
        let poll = (Duration::from_millis(250) / speed).max(Duration::from_millis(5));
        let engine = SimpleEngine::open(Setup {
            session: folder.join("session"),
            plan: Arc::new(plan),
            tuning: Tuning {
                poll,
                ..Tuning::default()
            },
            outside: Outside {
                hardware: room.clone(),
                fetch: Arc::new(Published {
                    files,
                    room: room.clone(),
                }),
                reach: room.clone(),
                clock: room.clone(),
                disks: room.clone(),
            },
            floor: folder.join("data"),
            free_needed: 1,
            probe_bytes: 1 << 16,
            observer: None,
        })?;
        Ok(Guided {
            engine,
            echo,
            room,
            folder,
            flight: AtomicUsize::new(0),
        })
    }
}
