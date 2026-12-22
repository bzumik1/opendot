mod identity;
#[cfg(opendot_ul9)]
pub mod live;
#[cfg(opendot_ul9)]
mod mixer;
mod params;
#[cfg(opendot_ul9)]
mod routes;
mod status;
#[cfg(test)]
mod tests;

use crate::{
    FRAME_BYTES,
    capture::{CapturePcm, Fault, Reader},
    pointer::{Observation, Timing},
};
use std::{
    ffi::{c_char, c_int, c_long, c_ulong, c_void},
    ptr,
    time::Duration,
};

pub const PERIOD: usize = 1920;
pub const BUFFER: usize = 4 * PERIOD;
const CAPTURE: c_int = 1;
const NONBLOCK: c_int = 1;
const NO_CONVERSIONS: c_int = 0x70000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenError {
    NotHardware,
    Routing,
    Card,
    Device,
    Backend(Fault),
}

impl From<Fault> for OpenError {
    fn from(fault: Fault) -> Self {
        Self::Backend(fault)
    }
}

fn check(code: c_int) -> Result<(), Fault> {
    if code < 0 {
        Err(pcm_error(code))
    } else {
        Ok(())
    }
}

struct Owned {
    raw: *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
}

impl Owned {
    unsafe fn new(
        malloc: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
        free: unsafe extern "C" fn(*mut c_void),
    ) -> Result<Self, Fault> {
        let mut raw = std::ptr::null_mut();
        check(unsafe { malloc(&raw mut raw) })?;
        if raw.is_null() {
            return Err(Fault::Buffer);
        }
        Ok(Self { raw, free })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.free)(self.raw) }
    }
}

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
    fn snd_pcm_start(pcm: *mut c_void) -> c_int;
    fn snd_pcm_wait(pcm: *mut c_void, ms: c_int) -> c_int;
    fn snd_pcm_readi(pcm: *mut c_void, data: *mut c_void, frames: c_ulong) -> c_long;
    fn snd_pcm_drop(pcm: *mut c_void) -> c_int;
}

fn pcm_error(code: i32) -> Fault {
    if code == -libc::EPIPE {
        Fault::Xrun
    } else {
        Fault::Errno(code)
    }
}

struct Backend {
    pcm: *mut c_void,
    monitor: status::Monitor,
}

impl CapturePcm for Backend {
    fn wait(&mut self, limit: Duration) -> Result<bool, Fault> {
        match unsafe { snd_pcm_wait(self.pcm, limit.as_millis() as c_int) } {
            0 => Ok(false),
            1 => Ok(true),
            n if n < 0 => Err(pcm_error(n)),
            _ => Err(Fault::State),
        }
    }

    fn status(&mut self) -> Result<Observation, Fault> {
        self.monitor.status(self.pcm)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, Fault> {
        if bytes.len() != PERIOD * FRAME_BYTES {
            return Err(Fault::Buffer);
        }
        let frames = PERIOD;
        let rc = unsafe { snd_pcm_readi(self.pcm, bytes.as_mut_ptr().cast(), frames as c_ulong) };
        usize::try_from(rc).map_err(|_| pcm_error(rc as i32))
    }

    fn halt(&mut self) -> Result<(), Fault> {
        match unsafe { snd_pcm_drop(self.pcm) } {
            0 => Ok(()),
            rc => Err(pcm_error(rc)),
        }
    }
}

struct Pcm(*mut c_void);
impl Pcm {
    fn close(mut self) -> Result<(), Fault> {
        let handle = std::mem::replace(&mut self.0, ptr::null_mut());
        check(unsafe { snd_pcm_close(handle) })
    }
}
impl Drop for Pcm {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { snd_pcm_close(self.0) };
        }
    }
}

pub struct Stream {
    reader: Reader<Backend>,
    pcm: Pcm,
}

impl Stream {
    #[cfg(opendot_aloop)]
    pub fn open_loopback() -> Result<Self, OpenError> {
        Self::start(&identity::LOOPBACK)
    }

    #[cfg(any(test, opendot_aloop))]
    fn start(target: &identity::Target) -> Result<Self, OpenError> {
        Self::start_checked(target, |_| Ok(()))
    }

    #[cfg(any(test, opendot_aloop))]
    fn start_checked(
        target: &identity::Target,
        verify: impl Fn(*mut c_void) -> Result<(), OpenError>,
    ) -> Result<Self, OpenError> {
        Self::start_guarded(target, verify, || true)
    }

    fn start_guarded(
        target: &identity::Target,
        verify: impl Fn(*mut c_void) -> Result<(), OpenError>,
        mut current: impl FnMut() -> bool,
    ) -> Result<Self, OpenError> {
        target.check_control(&verify)?;
        if !current() {
            return Err(Fault::State.into());
        }
        let mut handle = ptr::null_mut();
        check(unsafe {
            snd_pcm_open(
                &raw mut handle,
                target.address.as_ptr(),
                CAPTURE,
                NONBLOCK | NO_CONVERSIONS,
            )
        })?;
        if handle.is_null() {
            return Err(OpenError::Device);
        }
        let pcm = Pcm(handle);
        if unsafe { snd_pcm_type(handle) } != 0 {
            return Err(OpenError::NotHardware);
        }
        target.check_pcm(&pcm)?;
        unsafe { params::configure(handle) }?;
        let monitor = status::Monitor::new()?;
        target.check_control(&verify)?;
        target.check_pcm(&pcm)?;
        let reader = Reader::new(
            Backend {
                pcm: handle,
                monitor,
            },
            PERIOD,
            BUFFER,
        )?;
        if !current() {
            return Err(Fault::State.into());
        }
        check(unsafe { snd_pcm_start(handle) })?;
        Ok(Self { reader, pcm })
    }

    pub fn period(&mut self, bytes: &mut [u8]) -> Result<Timing, Fault> {
        self.reader.period(bytes)
    }

    pub fn peak_avail(&self) -> u64 {
        self.reader.peak_avail()
    }

    pub fn close(self) -> Result<(), Fault> {
        let Self { mut reader, pcm } = self;
        let halted = reader.halt();
        drop(reader);
        halted.and(pcm.close())
    }

    #[cfg(opendot_aloop)]
    pub fn skip_loopback_period(&mut self, bytes: &mut [u8]) -> Result<(), Fault> {
        if bytes.len() != PERIOD * FRAME_BYTES {
            return Err(Fault::Buffer);
        }
        let ready = unsafe { snd_pcm_wait(self.pcm.0, 80) };
        if ready == 0 {
            return Err(Fault::Timeout);
        }
        check(ready)?;
        let frames =
            unsafe { snd_pcm_readi(self.pcm.0, bytes.as_mut_ptr().cast(), PERIOD as c_ulong) };
        check(frames as i32)?;
        if frames as usize != PERIOD {
            return Err(Fault::Short(frames as usize));
        }
        Ok(())
    }
}

pub fn verify_ul9_control() -> Result<(), OpenError> {
    identity::UL9.check_control(|_| Ok(()))
}

pub fn monotonic_ns() -> Result<u64, Fault> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) } != 0 {
        return Err(Fault::Errno(-libc::EIO));
    }
    status::nanos(now).map_err(Fault::Errno)
}
