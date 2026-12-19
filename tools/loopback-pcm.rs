use crate::{
    alsa::{Pcm, State},
    alsa_identity,
};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void},
    io,
    path::Path,
    ptr,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const NAME: &str = "hw:0,0";
pub const PCM_ID: &str = "Loopback PCM";
pub const PERIOD: c_ulong = 960;
pub const BUFFER: c_ulong = 7_680;
pub const POLL_MS: c_int = 50;

const PLAYBACK: c_int = 0;
const NONBLOCK: c_int = 1;
const TYPE_HW: c_int = 0;
const ACCESS_RW_INTERLEAVED: c_int = 3;
const FORMAT_S16_LE: c_int = 2;
const POLLIN: i16 = 1;
const EINTR: i32 = 4;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

#[link(name = "asound")]
unsafe extern "C" {
    fn snd_pcm_open(
        pcm: *mut *mut c_void,
        name: *const c_char,
        stream: c_int,
        mode: c_int,
    ) -> c_int;
    fn snd_pcm_close(pcm: *mut c_void) -> c_int;
    fn snd_pcm_type(pcm: *mut c_void) -> c_int;
    fn snd_pcm_info_malloc(info: *mut *mut c_void) -> c_int;
    fn snd_pcm_info_free(info: *mut c_void);
    fn snd_pcm_info(pcm: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_pcm_info_get_card(info: *const c_void) -> c_int;
    fn snd_pcm_info_get_device(info: *const c_void) -> c_uint;
    fn snd_pcm_info_get_stream(info: *const c_void) -> c_int;
    fn snd_pcm_info_get_id(info: *const c_void) -> *const c_char;
    fn snd_pcm_hw_params_malloc(params: *mut *mut c_void) -> c_int;
    fn snd_pcm_hw_params_free(params: *mut c_void);
    fn snd_pcm_hw_params_any(pcm: *mut c_void, params: *mut c_void) -> c_int;
    fn snd_pcm_hw_params_set_access(pcm: *mut c_void, params: *mut c_void, access: c_int) -> c_int;
    fn snd_pcm_hw_params_set_format(pcm: *mut c_void, params: *mut c_void, format: c_int) -> c_int;
    fn snd_pcm_hw_params_set_channels(pcm: *mut c_void, params: *mut c_void, n: c_uint) -> c_int;
    fn snd_pcm_hw_params_set_rate(
        pcm: *mut c_void,
        params: *mut c_void,
        rate: c_uint,
        dir: c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_set_period_size(
        pcm: *mut c_void,
        params: *mut c_void,
        frames: c_ulong,
        dir: c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_set_buffer_size(
        pcm: *mut c_void,
        params: *mut c_void,
        frames: c_ulong,
    ) -> c_int;
    fn snd_pcm_hw_params(pcm: *mut c_void, params: *mut c_void) -> c_int;
    fn snd_pcm_hw_params_get_access(params: *const c_void, access: *mut c_int) -> c_int;
    fn snd_pcm_hw_params_get_format(params: *const c_void, format: *mut c_int) -> c_int;
    fn snd_pcm_hw_params_get_channels(params: *const c_void, n: *mut c_uint) -> c_int;
    fn snd_pcm_hw_params_get_rate(
        params: *const c_void,
        rate: *mut c_uint,
        dir: *mut c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_get_period_size(
        params: *const c_void,
        frames: *mut c_ulong,
        dir: *mut c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_get_buffer_size(params: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_sw_params_malloc(params: *mut *mut c_void) -> c_int;
    fn snd_pcm_sw_params_free(params: *mut c_void);
    fn snd_pcm_sw_params_current(pcm: *mut c_void, params: *mut c_void) -> c_int;
    fn snd_pcm_sw_params_set_avail_min(
        pcm: *mut c_void,
        params: *mut c_void,
        frames: c_ulong,
    ) -> c_int;
    fn snd_pcm_sw_params_set_start_threshold(
        pcm: *mut c_void,
        params: *mut c_void,
        frames: c_ulong,
    ) -> c_int;
    fn snd_pcm_sw_params_set_stop_threshold(
        pcm: *mut c_void,
        params: *mut c_void,
        frames: c_ulong,
    ) -> c_int;
    fn snd_pcm_sw_params(pcm: *mut c_void, params: *mut c_void) -> c_int;
    fn snd_pcm_sw_params_get_avail_min(params: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_sw_params_get_start_threshold(params: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_sw_params_get_stop_threshold(params: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_status_malloc(status: *mut *mut c_void) -> c_int;
    fn snd_pcm_status_free(status: *mut c_void);
    fn snd_pcm_status(pcm: *mut c_void, status: *mut c_void) -> c_int;
    fn snd_pcm_status_get_state(status: *const c_void) -> c_int;
    fn snd_pcm_status_get_avail(status: *const c_void) -> c_ulong;
    fn snd_pcm_prepare(pcm: *mut c_void) -> c_int;
    fn snd_pcm_writei(pcm: *mut c_void, data: *const c_void, frames: c_ulong) -> c_long;
    fn snd_pcm_wait(pcm: *mut c_void, ms: c_int) -> c_int;
    fn snd_pcm_drain(pcm: *mut c_void) -> c_int;
    fn snd_pcm_drop(pcm: *mut c_void) -> c_int;
}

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

struct Slot<T>(
    *mut c_void,
    unsafe extern "C" fn(*mut c_void),
    std::marker::PhantomData<T>,
);

impl<T> Slot<T> {
    fn make(
        make: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
        free: unsafe extern "C" fn(*mut c_void),
    ) -> Result<Self, String> {
        let mut raw = ptr::null_mut();
        match unsafe { make(&raw mut raw) } {
            0 => Ok(Self(raw, free, std::marker::PhantomData)),
            code => Err(format!("allocation failed ({code})")),
        }
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) };
    }
}

struct Info;
struct Hw;
struct Sw;
struct Status;

pub struct Device {
    handle: *mut c_void,
    status: Slot<Status>,
    base: Instant,
    frames: Arc<AtomicU64>,
    errno: Arc<Mutex<Option<i32>>>,
}

fn check(call: &str, code: c_int) -> Result<(), String> {
    if code < 0 {
        Err(format!("{call} failed ({code})"))
    } else {
        Ok(())
    }
}

fn same<T: PartialEq + std::fmt::Display>(what: &str, got: T, want: T) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what} is {got}, expected {want}"))
    }
}

impl Device {
    pub fn open(frames: Arc<AtomicU64>, errno: Arc<Mutex<Option<i32>>>) -> Result<Self, String> {
        guard()?;
        let name = CString::new(NAME).map_err(|error| error.to_string())?;
        let mut handle = ptr::null_mut();
        check("snd_pcm_open", unsafe {
            snd_pcm_open(&raw mut handle, name.as_ptr(), PLAYBACK, NONBLOCK)
        })?;
        let status = match Slot::make(snd_pcm_status_malloc, snd_pcm_status_free) {
            Ok(status) => status,
            Err(error) => {
                unsafe { snd_pcm_close(handle) };
                return Err(error);
            }
        };
        let device = Self {
            handle,
            status,
            base: Instant::now(),
            frames,
            errno,
        };
        device.identify()?;
        device.configure()?;
        Ok(device)
    }

    fn identify(&self) -> Result<(), String> {
        same(
            "the PCM type",
            unsafe { snd_pcm_type(self.handle) },
            TYPE_HW,
        )?;
        let info = Slot::<Info>::make(snd_pcm_info_malloc, snd_pcm_info_free)?;
        check("snd_pcm_info", unsafe { snd_pcm_info(self.handle, info.0) })?;
        same("the card", unsafe { snd_pcm_info_get_card(info.0) }, 0)?;
        same("the device", unsafe { snd_pcm_info_get_device(info.0) }, 0)?;
        same(
            "the stream",
            unsafe { snd_pcm_info_get_stream(info.0) },
            PLAYBACK,
        )?;
        let id = unsafe { snd_pcm_info_get_id(info.0) };
        if id.is_null() {
            return Err("the PCM has no id".into());
        }
        let id = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
        same("the PCM id", id.as_str(), PCM_ID)
    }

    fn configure(&self) -> Result<(), String> {
        let hw = Slot::<Hw>::make(snd_pcm_hw_params_malloc, snd_pcm_hw_params_free)?;
        let (pcm, params) = (self.handle, hw.0);
        unsafe {
            check("hw any", snd_pcm_hw_params_any(pcm, params))?;
            check(
                "hw access",
                snd_pcm_hw_params_set_access(pcm, params, ACCESS_RW_INTERLEAVED),
            )?;
            check(
                "hw format",
                snd_pcm_hw_params_set_format(pcm, params, FORMAT_S16_LE),
            )?;
            check(
                "hw channels",
                snd_pcm_hw_params_set_channels(pcm, params, 2),
            )?;
            check(
                "hw rate",
                snd_pcm_hw_params_set_rate(pcm, params, 96_000, 0),
            )?;
            check(
                "hw period",
                snd_pcm_hw_params_set_period_size(pcm, params, PERIOD, 0),
            )?;
            check(
                "hw buffer",
                snd_pcm_hw_params_set_buffer_size(pcm, params, BUFFER),
            )?;
            check("hw install", snd_pcm_hw_params(pcm, params))?;
            let (mut access, mut format, mut channels) = (0, 0, 0);
            let (mut rate, mut period, mut buffer, mut dir) = (0, 0, 0, 0);
            check(
                "hw access",
                snd_pcm_hw_params_get_access(params, &raw mut access),
            )?;
            check(
                "hw format",
                snd_pcm_hw_params_get_format(params, &raw mut format),
            )?;
            check(
                "hw channels",
                snd_pcm_hw_params_get_channels(params, &raw mut channels),
            )?;
            check(
                "hw rate",
                snd_pcm_hw_params_get_rate(params, &raw mut rate, &raw mut dir),
            )?;
            same("the rate direction", dir, 0)?;
            check(
                "hw period",
                snd_pcm_hw_params_get_period_size(params, &raw mut period, &raw mut dir),
            )?;
            same("the period direction", dir, 0)?;
            check(
                "hw buffer",
                snd_pcm_hw_params_get_buffer_size(params, &raw mut buffer),
            )?;
            same("the access", access, ACCESS_RW_INTERLEAVED)?;
            same("the format", format, FORMAT_S16_LE)?;
            same("the channels", channels, 2)?;
            same("the rate", rate, 96_000)?;
            same("the period", period, PERIOD)?;
            same("the buffer", buffer, BUFFER)?;
        }
        let sw = Slot::<Sw>::make(snd_pcm_sw_params_malloc, snd_pcm_sw_params_free)?;
        let params = sw.0;
        unsafe {
            check("sw current", snd_pcm_sw_params_current(pcm, params))?;
            check(
                "sw avail_min",
                snd_pcm_sw_params_set_avail_min(pcm, params, PERIOD),
            )?;
            check(
                "sw start",
                snd_pcm_sw_params_set_start_threshold(pcm, params, BUFFER),
            )?;
            check(
                "sw stop",
                snd_pcm_sw_params_set_stop_threshold(pcm, params, BUFFER),
            )?;
            check("sw install", snd_pcm_sw_params(pcm, params))?;
            let (mut avail, mut start, mut stop) = (0, 0, 0);
            check(
                "sw avail_min",
                snd_pcm_sw_params_get_avail_min(params, &raw mut avail),
            )?;
            check(
                "sw start",
                snd_pcm_sw_params_get_start_threshold(params, &raw mut start),
            )?;
            check(
                "sw stop",
                snd_pcm_sw_params_get_stop_threshold(params, &raw mut stop),
            )?;
            same("avail_min", avail, PERIOD)?;
            same("the start threshold", start, BUFFER)?;
            same("the stop threshold", stop, BUFFER)?;
        }
        Ok(())
    }

    fn record(&self, code: i32) {
        *self.errno.lock().unwrap_or_else(PoisonError::into_inner) = Some(code);
    }

    fn note(&self, code: i32) -> i32 {
        if code != EINTR && code != 11 {
            self.record(code);
        }
        code
    }

    fn poll_status(&self) -> Result<(), i32> {
        match unsafe { snd_pcm_status(self.handle, self.status.0) } {
            code if code < 0 => Err(self.note(-code)),
            _ => Ok(()),
        }
    }
}

unsafe impl Send for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        let code = unsafe { snd_pcm_close(self.handle) };
        if code < 0 {
            self.record(-code);
        }
    }
}

impl Pcm for Device {
    fn prepare(&mut self) -> Result<(), i32> {
        match unsafe { snd_pcm_prepare(self.handle) } {
            code if code < 0 => Err(self.note(-code)),
            _ => Ok(()),
        }
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
        let frames = (pcm.len() / 4) as c_ulong;
        match unsafe { snd_pcm_writei(self.handle, pcm.as_ptr().cast(), frames) } {
            code if code < 0 => Err(self.note(-code as i32)),
            done => {
                self.frames.fetch_add(done as u64, Ordering::SeqCst);
                Ok(done as usize)
            }
        }
    }

    fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
        let ms = limit.as_millis().min(c_int::MAX as u128) as c_int;
        match unsafe { snd_pcm_wait(self.handle, ms) } {
            code if code < 0 => Err(self.note(-code)),
            ready => Ok(ready > 0),
        }
    }

    fn queued(&mut self) -> Result<u64, i32> {
        self.poll_status()?;
        let avail = unsafe { snd_pcm_status_get_avail(self.status.0) } as u64;
        Ok(u64::from(BUFFER as u32).saturating_sub(avail))
    }

    fn state(&mut self) -> State {
        if self.poll_status().is_err() {
            return State::Other;
        }
        match unsafe { snd_pcm_status_get_state(self.status.0) } {
            1 => State::Setup,
            2 => State::Prepared,
            3 => State::Running,
            4 => State::Xrun,
            5 => State::Draining,
            _ => State::Other,
        }
    }

    fn drain(&mut self) -> Result<(), i32> {
        match unsafe { snd_pcm_drain(self.handle) } {
            code if code < 0 => Err(self.note(-code)),
            _ => Ok(()),
        }
    }

    fn halt(&mut self) -> Result<(), i32> {
        match unsafe { snd_pcm_drop(self.handle) } {
            code if code < 0 => Err(self.note(-code)),
            _ => Ok(()),
        }
    }

    fn now(&mut self) -> Duration {
        self.base.elapsed()
    }

    fn sleep(&mut self, span: Duration) {
        thread::sleep(span);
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
    if let Some(name) = std::env::vars_os()
        .map(|(name, _)| name)
        .find(|name| name.to_string_lossy().starts_with("ALSA_"))
    {
        return Err(format!("{} is set", name.to_string_lossy()));
    }
    alsa_identity::verify(Path::new("/"))
}
