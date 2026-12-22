use crate::{
    alsa::{Pcm, State},
    alsa_device::{self, Target},
    alsa_identity,
};
use std::{
    ffi::{c_int, c_ulong},
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

pub const NAME: &str = "hw:0,0";
pub const PCM_ID: &str = "Loopback PCM";
pub const PERIOD: c_ulong = alsa_device::PERIOD;
pub const BUFFER: c_ulong = alsa_device::BUFFER;
pub const POLL_MS: c_int = 50;

const POLLIN: i16 = 1;
const EINTR: i32 = 4;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

const TARGET: Target = Target {
    address: NAME,
    card: 0,
    device: 0,
    pcm_id: PCM_ID,
};

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn signal(signal: c_int, handler: usize) -> usize;
    fn poll(fds: *mut PollFd, count: c_ulong, ms: c_int) -> c_int;
}

pub static CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: c_int) {
    CANCEL.store(true, Ordering::SeqCst);
}

pub struct Device(alsa_device::Device);

impl Device {
    pub fn open(frames: Arc<AtomicU64>, errno: Arc<Mutex<Option<i32>>>) -> Result<Self, String> {
        guard()?;
        alsa_device::Device::open(TARGET, frames, errno)
            .map(Self)
            .map_err(|error| error.to_string())
    }
}

impl Pcm for Device {
    fn prepare(&mut self) -> Result<(), i32> {
        self.0.prepare()
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        self.0.write(pcm)
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        self.0.wait(limit)
    }

    fn queued(&mut self) -> Result<u64, i32> {
        self.0.queued()
    }

    fn state(&mut self) -> State {
        self.0.state()
    }

    fn drain(&mut self) -> Result<(), i32> {
        self.0.drain()
    }

    fn halt(&mut self) -> Result<(), i32> {
        self.0.halt()
    }

    fn now(&mut self) -> Duration {
        self.0.now()
    }

    fn sleep(&mut self, span: Duration) {
        self.0.sleep(span);
    }
}

pub fn wait_for_input() -> Result<bool, String> {
    let mut fds = PollFd {
        fd: 0,
        events: POLLIN,
        revents: 0,
    };
    match unsafe { poll(&raw mut fds, 1, POLL_MS) } {
        0 => Ok(false),
        count if count > 0 => Ok(true),
        _ if io::Error::last_os_error().raw_os_error() == Some(EINTR) => Ok(false),
        _ => Err("poll on stdin failed".into()),
    }
}

pub fn install_handlers() -> Result<(), String> {
    for number in [SIGINT, SIGTERM] {
        let handler = on_signal as extern "C" fn(c_int) as usize;
        if unsafe { signal(number, handler) } == usize::MAX {
            return Err("cannot install a signal handler".into());
        }
    }
    Ok(())
}

pub fn guard() -> Result<(), String> {
    alsa_device::refuse_alsa_environment()?;
    alsa_identity::verify(Path::new("/"))
}
