use super::{BUFFER, Owned, PERIOD, check};
use crate::capture::Fault;
use std::ffi::{c_int, c_uint, c_ulong, c_void};

const RW_INTERLEAVED: c_int = 3;
const S32_LE: c_int = 10;
const CHANNELS: c_uint = 6;
const RATE: c_uint = 96_000;
const PERIODS: c_uint = 4;
const TSTAMP_ENABLE: c_int = 1;
const TSTAMP_MONOTONIC: c_int = 1;

unsafe extern "C" {
    fn snd_pcm_hw_params_malloc(p: *mut *mut c_void) -> c_int;
    fn snd_pcm_hw_params_free(p: *mut c_void);
    fn snd_pcm_hw_params_any(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_hw_params_set_rate_resample(pcm: *mut c_void, p: *mut c_void, on: c_uint) -> c_int;
    fn snd_pcm_hw_params_set_access(pcm: *mut c_void, p: *mut c_void, access: c_int) -> c_int;
    fn snd_pcm_hw_params_set_format(pcm: *mut c_void, p: *mut c_void, format: c_int) -> c_int;
    fn snd_pcm_hw_params_set_channels(pcm: *mut c_void, p: *mut c_void, count: c_uint) -> c_int;
    fn snd_pcm_hw_params_set_rate(
        pcm: *mut c_void,
        p: *mut c_void,
        rate: c_uint,
        dir: c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_set_period_size(
        pcm: *mut c_void,
        p: *mut c_void,
        frames: c_ulong,
        dir: c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_set_periods(
        pcm: *mut c_void,
        p: *mut c_void,
        count: c_uint,
        dir: c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_set_buffer_size(
        pcm: *mut c_void,
        p: *mut c_void,
        frames: c_ulong,
    ) -> c_int;
    fn snd_pcm_hw_params(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_hw_params_current(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_hw_params_get_access(p: *const c_void, access: *mut c_int) -> c_int;
    fn snd_pcm_hw_params_get_format(p: *const c_void, format: *mut c_int) -> c_int;
    fn snd_pcm_hw_params_get_channels(p: *const c_void, count: *mut c_uint) -> c_int;
    fn snd_pcm_hw_params_get_rate(p: *const c_void, rate: *mut c_uint, dir: *mut c_int) -> c_int;
    fn snd_pcm_hw_params_get_period_size(
        p: *const c_void,
        frames: *mut c_ulong,
        dir: *mut c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_get_periods(
        p: *const c_void,
        count: *mut c_uint,
        dir: *mut c_int,
    ) -> c_int;
    fn snd_pcm_hw_params_get_buffer_size(p: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_sw_params_malloc(p: *mut *mut c_void) -> c_int;
    fn snd_pcm_sw_params_free(p: *mut c_void);
    fn snd_pcm_sw_params_current(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_sw_params_set_tstamp_mode(pcm: *mut c_void, p: *mut c_void, mode: c_int) -> c_int;
    fn snd_pcm_sw_params_set_tstamp_type(pcm: *mut c_void, p: *mut c_void, kind: c_int) -> c_int;
    fn snd_pcm_sw_params_set_avail_min(pcm: *mut c_void, p: *mut c_void, frames: c_ulong) -> c_int;
    fn snd_pcm_sw_params(pcm: *mut c_void, p: *mut c_void) -> c_int;
    fn snd_pcm_sw_params_get_tstamp_mode(p: *const c_void, mode: *mut c_int) -> c_int;
    fn snd_pcm_sw_params_get_tstamp_type(p: *const c_void, kind: *mut c_int) -> c_int;
    fn snd_pcm_sw_params_get_avail_min(p: *const c_void, frames: *mut c_ulong) -> c_int;
    fn snd_pcm_prepare(pcm: *mut c_void) -> c_int;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Hardware {
    access: c_int,
    format: c_int,
    channels: c_uint,
    rate: (c_uint, c_int),
    period: (c_ulong, c_int),
    periods: (c_uint, c_int),
    buffer: c_ulong,
}

const HARDWARE: Hardware = Hardware {
    access: RW_INTERLEAVED,
    format: S32_LE,
    channels: CHANNELS,
    rate: (RATE, 0),
    period: (PERIOD as c_ulong, 0),
    periods: (PERIODS, 0),
    buffer: BUFFER as c_ulong,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Software {
    mode: c_int,
    kind: c_int,
    avail_min: c_ulong,
}

const SOFTWARE: Software = Software {
    mode: TSTAMP_ENABLE,
    kind: TSTAMP_MONOTONIC,
    avail_min: PERIOD as c_ulong,
};

fn expect<T: PartialEq>(found: T, wanted: T) -> Result<(), Fault> {
    if found == wanted {
        Ok(())
    } else {
        Err(Fault::Geometry)
    }
}

unsafe fn hardware(p: *const c_void) -> Result<Hardware, Fault> {
    let mut h = Hardware {
        access: -1,
        format: -1,
        channels: 0,
        rate: (0, -1),
        period: (0, -1),
        periods: (0, -1),
        buffer: 0,
    };
    unsafe {
        check(snd_pcm_hw_params_get_access(p, &raw mut h.access))?;
        check(snd_pcm_hw_params_get_format(p, &raw mut h.format))?;
        check(snd_pcm_hw_params_get_channels(p, &raw mut h.channels))?;
        check(snd_pcm_hw_params_get_rate(
            p,
            &raw mut h.rate.0,
            &raw mut h.rate.1,
        ))?;
        check(snd_pcm_hw_params_get_period_size(
            p,
            &raw mut h.period.0,
            &raw mut h.period.1,
        ))?;
        check(snd_pcm_hw_params_get_periods(
            p,
            &raw mut h.periods.0,
            &raw mut h.periods.1,
        ))?;
        check(snd_pcm_hw_params_get_buffer_size(p, &raw mut h.buffer))?;
    }
    Ok(h)
}

unsafe fn software(p: *const c_void) -> Result<Software, Fault> {
    let mut s = Software {
        mode: -1,
        kind: -1,
        avail_min: 0,
    };
    unsafe {
        check(snd_pcm_sw_params_get_tstamp_mode(p, &raw mut s.mode))?;
        check(snd_pcm_sw_params_get_tstamp_type(p, &raw mut s.kind))?;
        check(snd_pcm_sw_params_get_avail_min(p, &raw mut s.avail_min))?;
    }
    Ok(s)
}

unsafe fn install_hardware(pcm: *mut c_void) -> Result<(), Fault> {
    let params = unsafe { Owned::new(snd_pcm_hw_params_malloc, snd_pcm_hw_params_free)? };
    let p = params.raw;
    unsafe {
        check(snd_pcm_hw_params_any(pcm, p))?;
        check(snd_pcm_hw_params_set_rate_resample(pcm, p, 0))?;
        check(snd_pcm_hw_params_set_access(pcm, p, RW_INTERLEAVED))?;
        check(snd_pcm_hw_params_set_format(pcm, p, S32_LE))?;
        check(snd_pcm_hw_params_set_channels(pcm, p, CHANNELS))?;
        check(snd_pcm_hw_params_set_rate(pcm, p, RATE, 0))?;
        check(snd_pcm_hw_params_set_period_size(
            pcm,
            p,
            PERIOD as c_ulong,
            0,
        ))?;
        check(snd_pcm_hw_params_set_periods(pcm, p, PERIODS, 0))?;
        check(snd_pcm_hw_params_set_buffer_size(pcm, p, BUFFER as c_ulong))?;
        check(snd_pcm_hw_params(pcm, p))?;
        expect(hardware(p)?, HARDWARE)?;
        check(snd_pcm_hw_params_current(pcm, p))?;
        expect(hardware(p)?, HARDWARE)
    }
}

unsafe fn install_software(pcm: *mut c_void) -> Result<(), Fault> {
    let params = unsafe { Owned::new(snd_pcm_sw_params_malloc, snd_pcm_sw_params_free)? };
    let p = params.raw;
    unsafe {
        check(snd_pcm_sw_params_current(pcm, p))?;
        check(snd_pcm_sw_params_set_tstamp_mode(pcm, p, TSTAMP_ENABLE))?;
        check(snd_pcm_sw_params_set_tstamp_type(pcm, p, TSTAMP_MONOTONIC))?;
        check(snd_pcm_sw_params_set_avail_min(pcm, p, PERIOD as c_ulong))?;
        check(snd_pcm_sw_params(pcm, p))?;
        check(snd_pcm_sw_params_current(pcm, p))?;
        expect(software(p)?, SOFTWARE)
    }
}

pub(super) unsafe fn configure(pcm: *mut c_void) -> Result<(), Fault> {
    unsafe {
        install_hardware(pcm)?;
        install_software(pcm)?;
        check(snd_pcm_prepare(pcm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_is_four_whole_periods() {
        assert_eq!(HARDWARE.period.0 * c_ulong::from(PERIODS), HARDWARE.buffer);
    }

    #[test]
    fn any_hardware_difference_is_refused() {
        assert_eq!(expect(HARDWARE, HARDWARE), Ok(()));
        let changes: [fn(&mut Hardware); 10] = [
            |h| h.access = 0,
            |h| h.format = 2,
            |h| h.channels = 8,
            |h| h.rate.0 = 48_000,
            |h| h.rate.1 = 1,
            |h| h.period.0 += 1,
            |h| h.period.1 = -1,
            |h| h.periods.0 = 3,
            |h| h.periods.1 = 1,
            |h| h.buffer += 1,
        ];
        for change in changes {
            let mut found = HARDWARE;
            change(&mut found);
            assert_eq!(expect(found, HARDWARE), Err(Fault::Geometry));
        }
    }

    #[test]
    fn any_software_difference_is_refused() {
        assert_eq!(expect(SOFTWARE, SOFTWARE), Ok(()));
        let changes: [fn(&mut Software); 3] = [|s| s.mode = 0, |s| s.kind = 0, |s| s.avail_min = 1];
        for change in changes {
            let mut found = SOFTWARE;
            change(&mut found);
            assert_eq!(expect(found, SOFTWARE), Err(Fault::Geometry));
        }
    }
}
