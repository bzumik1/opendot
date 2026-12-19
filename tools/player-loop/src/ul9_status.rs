use super::PERIOD;
use libc::timespec;
use std::ffi::{c_int, c_ulong, c_void};
use voice_input::pointer::{Observation, Tracker};

const RUNNING: c_int = 3;
const XRUN: c_int = 4;
const ENABLE: c_int = 1;
const MONOTONIC: c_int = 1;

unsafe extern "C" {
    fn snd_pcm_sw_params_malloc(p: *mut *mut c_void) -> c_int;
    fn snd_pcm_sw_params_free(p: *mut c_void);
    fn snd_pcm_sw_params_current(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_sw_params_set_tstamp_mode(pcm: *mut c_void, p: *mut c_void, mode: c_int) -> c_int;
    fn snd_pcm_sw_params_set_tstamp_type(pcm: *mut c_void, p: *mut c_void, kind: c_int) -> c_int;
    fn snd_pcm_sw_params_get_tstamp_mode(p: *const c_void, mode: *mut c_int) -> c_int;
    fn snd_pcm_sw_params_get_tstamp_type(p: *const c_void, kind: *mut c_int) -> c_int;
    fn snd_pcm_sw_params(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_status_malloc(status: *mut *mut c_void) -> c_int;
    fn snd_pcm_status_free(status: *mut c_void);
    fn snd_pcm_status(pcm: *mut c_void, status: *mut c_void) -> c_int;
    fn snd_pcm_status_get_state(status: *const c_void) -> c_int;
    fn snd_pcm_status_get_avail(status: *const c_void) -> c_ulong;
    fn snd_pcm_status_get_avail_max(status: *const c_void) -> c_ulong;
    fn snd_pcm_status_get_htstamp(status: *const c_void, time: *mut timespec);
    fn snd_pcm_status_get_trigger_htstamp(status: *const c_void, time: *mut timespec);
}

struct Sw(*mut c_void);
impl Drop for Sw {
    fn drop(&mut self) {
        unsafe { snd_pcm_sw_params_free(self.0) }
    }
}

pub(super) fn configure(pcm: *mut c_void) {
    let mut raw = std::ptr::null_mut();
    unsafe {
        assert_eq!(snd_pcm_sw_params_malloc(&raw mut raw), 0);
        let sw = Sw(raw);
        assert_eq!(snd_pcm_sw_params_current(pcm, sw.0), 0);
        assert_eq!(snd_pcm_sw_params_set_tstamp_mode(pcm, sw.0, ENABLE), 0);
        assert_eq!(snd_pcm_sw_params_set_tstamp_type(pcm, sw.0, MONOTONIC), 0);
        assert_eq!(snd_pcm_sw_params(pcm, sw.0), 0);
        assert_eq!(snd_pcm_sw_params_current(pcm, sw.0), 0);
        let (mut mode, mut kind) = (-1, -1);
        assert_eq!(snd_pcm_sw_params_get_tstamp_mode(sw.0, &raw mut mode), 0);
        assert_eq!(snd_pcm_sw_params_get_tstamp_type(sw.0, &raw mut kind), 0);
        assert_eq!((mode, kind), (ENABLE, MONOTONIC));
    }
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

pub(super) struct Monitor {
    raw: *mut c_void,
    tracker: Tracker,
    pub(super) count: u64,
    pub(super) peak: u64,
    max_error: u64,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        unsafe { snd_pcm_status_free(self.raw) }
    }
}

impl Monitor {
    pub(super) fn new() -> Self {
        let tracker = Tracker::new(PERIOD as u64, 4 * PERIOD as u64).unwrap();
        let mut raw = std::ptr::null_mut();
        assert_eq!(unsafe { snd_pcm_status_malloc(&raw mut raw) }, 0);
        Self {
            raw,
            tracker,
            count: 0,
            peak: 0,
            max_error: 0,
        }
    }

    pub(super) fn report(&self) {
        println!(
            "UL9 clock checked={} peak_avail={} max_abs_ns={}",
            self.count, self.peak, self.max_error
        );
    }

    pub(super) fn check(&mut self, pcm: *mut c_void) -> Result<voice_input::Captured, i32> {
        let mut query = timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut status = query;
        let mut trigger = query;
        let obs = unsafe {
            let rc = snd_pcm_status(pcm, self.raw);
            if rc < 0 {
                return Err(rc);
            }
            if libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut query) != 0 {
                return Err(-libc::EIO);
            }
            match snd_pcm_status_get_state(self.raw) {
                RUNNING => {}
                XRUN => return Err(-libc::EPIPE),
                _ => return Err(-libc::EIO),
            }
            snd_pcm_status_get_htstamp(self.raw, &raw mut status);
            snd_pcm_status_get_trigger_htstamp(self.raw, &raw mut trigger);
            Observation {
                trigger_ns: nanos(trigger)?,
                status_ns: nanos(status)?,
                queried_ns: nanos(query)?,
                avail: snd_pcm_status_get_avail(self.raw) as u64,
                avail_max: snd_pcm_status_get_avail_max(self.raw) as u64,
            }
        };
        let avail = obs.avail;
        let timing = self.tracker.observe_period(obs).map_err(|why| {
            eprintln!("UL9 clock refused after {} periods: {why:?}", self.count);
            -libc::ESTALE
        })?;
        self.peak = self.peak.max(avail);
        self.max_error = self.max_error.max(timing.residual_ns.unsigned_abs());
        self.count += 1;
        Ok(timing.end)
    }
}
