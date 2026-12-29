use crate::api::{Backend, Snapshot, Stop};
use crate::serve::browser::Launcher;
use crate::serve::waits_for_person;
use crate::serve::{Server, console, signal};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
pub const ONLY_MACOS: &str = "The --app option is only for macOS. Run the program without it.";
pub const RUN_OPTION: &str = "--app-run";
const LOCK: &str = "app.lock";
const REQUEST: &str = "open.request";
const JOURNAL: &str = "simple.json";
const LOOK: Duration = Duration::from_millis(200);
const CAFFEINATE: &str = "/usr/bin/caffeinate";
const ALERT: &str = "/usr/bin/osascript";

fn file_stop(error: io::Error) -> Stop {
    Stop::new(
        "E_FILE",
        format!("The folder of the program cannot be used: {error}"),
    )
}

pub fn prepare(data: &Path) -> Result<(), Stop> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data)
        .and_then(|()| fs::set_permissions(data, fs::Permissions::from_mode(0o700)))
        .map_err(file_stop)
}

pub struct Lock {
    _file: File,
}

pub fn lock(data: &Path) -> Result<Option<Lock>, Stop> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(data.join(LOCK))
        .map_err(file_stop)?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(None);
    }
    Ok(Some(Lock { _file: file }))
}

pub fn request_open(data: &Path) -> Result<(), Stop> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(data.join(REQUEST))
        .map(drop)
        .map_err(file_stop)
}

pub fn take_request(data: &Path) -> bool {
    fs::remove_file(data.join(REQUEST)).is_ok()
}

pub fn launch(data: &Path, program: &Path, args: &[String]) -> Result<Option<Child>, Stop> {
    prepare(data)?;
    if lock(data)?.is_none() {
        request_open(data)?;
        return Ok(None);
    }
    let mut command = Command::new(program);
    command
        .arg(RUN_OPTION)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().map(Some).map_err(|error| {
        Stop::new(
            "E_SERVE",
            format!("The program could not be started: {error}"),
        )
    })
}

pub fn open_write(session: &Path) -> bool {
    let text = match fs::read(session.join(JOURNAL)) {
        Ok(text) => text,
        Err(error) => return error.kind() != io::ErrorKind::NotFound,
    };
    serde_json::from_slice::<serde_json::Value>(&text).map_or(true, |journal| {
        journal.get("write").is_some_and(|write| !write.is_null())
    })
}

pub fn quit_allowed(snapshot: &Snapshot, working: bool, session: &Path) -> bool {
    let writing = snapshot
        .simple
        .as_ref()
        .and_then(|simple| simple.work)
        .is_some_and(|work| work.writing);
    (!working || waits_for_person(snapshot))
        && snapshot.busy.is_none()
        && !snapshot.started
        && !writing
        && !open_write(session)
}

pub struct Idle {
    since: Instant,
    limit: Duration,
}

impl Idle {
    pub fn new(limit: Duration, now: Instant) -> Idle {
        Idle { since: now, limit }
    }

    pub fn over(&mut self, in_use: bool, now: Instant) -> bool {
        if in_use {
            self.since = now;
        }
        now.saturating_duration_since(self.since) >= self.limit
    }
}

pub struct Awake(Option<Child>);

impl Awake {
    pub fn with(program: &Path, pid: u32) -> Awake {
        let child = Command::new(program)
            .args(["-i", "-w", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        Awake(child)
    }

    pub fn start() -> Awake {
        Awake::with(Path::new(CAFFEINATE), std::process::id())
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn alert_with(program: &Path, text: &str) {
    let _ = Command::new(program)
        .args([
            "-e",
            "on run argv",
            "-e",
            "display alert \"OpenDot\" message (item 1 of argv)",
            "-e",
            "end run",
            "--",
            text,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn alert(text: &str) {
    alert_with(Path::new(ALERT), text);
}

pub struct Running<'a> {
    pub server: &'a Server,
    pub backend: Arc<dyn Backend>,
    pub launcher: &'a dyn Launcher,
    pub data: &'a Path,
    pub session: &'a Path,
    pub idle: Duration,
}

impl Running<'_> {
    fn present(&self) {
        let mut out = io::sink();
        let _ = console::present_code(self.server, self.launcher, &mut out);
    }

    fn may_quit(&self) -> bool {
        quit_allowed(&self.backend.snapshot(), self.server.busy(), self.session)
    }

    pub fn serve(&self) {
        let quit = Arc::new(AtomicBool::new(false));
        let asked = quit.clone();
        let backend = self.backend.clone();
        let session: PathBuf = self.session.to_owned();
        self.server.set_on_quit(Box::new(move |working| {
            let allowed = quit_allowed(&backend.snapshot(), working, &session);
            if allowed {
                backend.stop_waiting();
                asked.store(true, Ordering::SeqCst);
            }
            allowed
        }));
        take_request(self.data);
        self.present();
        let mut idle = Idle::new(self.idle, Instant::now());
        let mut signals = signal::count();
        loop {
            thread::sleep(LOOK.min(self.idle));
            if take_request(self.data) {
                idle = Idle::new(self.idle, Instant::now());
                self.present();
            }
            if quit.load(Ordering::SeqCst) {
                return;
            }
            let in_use = self.server.connected() || !self.may_quit();
            if idle.over(in_use, Instant::now()) {
                return;
            }
            let count = signal::count();
            if count != signals {
                signals = count;
                if self.may_quit() {
                    return;
                }
            }
        }
    }
}
