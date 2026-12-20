#[cfg(test)]
use super::tests::clock_gettime;
use super::{Owned, pcm_error};
use crate::{capture::Fault, pointer::Observation};
#[cfg(not(test))]
use libc::clock_gettime;
use libc::timespec;
use std::ffi::{c_int, c_ulong, c_void};

const RUNNING: c_int = 3;
const XRUN: c_int = 4;
unsafe extern "C" {
    fn snd_pcm_status_malloc(status: *mut *mut c_void) -> c_int;
    fn snd_pcm_status_free(status: *mut c_void);
    fn snd_pcm_status(pcm: *mut c_void, status: *mut c_void) -> c_int;
    fn snd_pcm_status_get_state(status: *const c_void) -> c_int;
    fn snd_pcm_status_get_avail(status: *const c_void) -> c_ulong;
    fn snd_pcm_status_get_avail_max(status: *const c_void) -> c_ulong;
    fn snd_pcm_status_get_htstamp(status: *const c_void, time: *mut timespec);
    fn snd_pcm_status_get_trigger_htstamp(status: *const c_void, time: *mut timespec);
}

pub(super) fn nanos(value: timespec) -> Result<u64, i32> {
    if !(0..1_000_000_000).contains(&value.tv_nsec) {
        return Err(-libc::EINVAL);
    }
    u64::try_from(value.tv_sec)
        .ok()
        .and_then(|s| s.checked_mul(1_000_000_000))
        .and_then(|s| s.checked_add(value.tv_nsec as u64))
        .ok_or(-libc::EOVERFLOW)
}

pub(super) struct Monitor(Owned);
impl Monitor {
    pub(super) fn new() -> Result<Self, Fault> {
        unsafe { Owned::new(snd_pcm_status_malloc, snd_pcm_status_free).map(Self) }
    }

    pub(super) fn status(&mut self, pcm: *mut c_void) -> Result<Observation, Fault> {
        let mut query = timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut status = query;
        let mut trigger = query;
        let obs = unsafe {
            let rc = snd_pcm_status(pcm, self.0.raw);
            if rc < 0 {
                return Err(pcm_error(rc));
            }
            if clock_gettime(libc::CLOCK_MONOTONIC, &raw mut query) != 0 {
                return Err(Fault::Errno(-libc::EIO));
            }
            match snd_pcm_status_get_state(self.0.raw) {
                RUNNING => {}
                XRUN => return Err(Fault::Xrun),
                _ => return Err(Fault::State),
            }
            snd_pcm_status_get_htstamp(self.0.raw, &raw mut status);
            snd_pcm_status_get_trigger_htstamp(self.0.raw, &raw mut trigger);
            Observation {
                trigger_ns: nanos(trigger).map_err(Fault::Errno)?,
                status_ns: nanos(status).map_err(Fault::Errno)?,
                queried_ns: nanos(query).map_err(Fault::Errno)?,
                avail: snd_pcm_status_get_avail(self.0.raw) as u64,
                avail_max: snd_pcm_status_get_avail_max(self.0.raw) as u64,
            }
        };
        Ok(obs)
    }
}
