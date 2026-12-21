use super::{FRAME_BYTES, PERIOD};
use libc::timespec;
use std::{
    cell::RefCell,
    ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void},
    ptr,
};

const CAPTURE: c_int = 1;
const OPEN_MODE: c_int = 0x70001;
const RUNNING: c_int = 3;

#[derive(Clone, Copy, Debug)]
pub(super) enum How {
    Code(c_int),
    Null,
    Wrong,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Fail {
    pub(super) name: &'static str,
    pub(super) nth: usize,
    pub(super) how: How,
}

#[derive(Clone, Copy)]
pub(super) struct Hardware {
    pub(super) card: &'static CStr,
    pub(super) card_name: &'static CStr,
    pub(super) driver: &'static CStr,
    pub(super) device: c_uint,
    pub(super) pcm: &'static CStr,
    pub(super) pcm_name: &'static CStr,
    pub(super) address: &'static CStr,
}

#[derive(Default)]
struct Params {
    access: c_int,
    format: c_int,
    channels: c_uint,
    rate: c_uint,
    period: c_ulong,
    periods: c_uint,
    buffer: c_ulong,
    mode: c_int,
    kind: c_int,
    avail_min: c_ulong,
}

#[cfg(opendot_ul9)]
#[derive(Clone, Copy)]
pub(in crate::alsa) struct Cut {
    pub(in crate::alsa) stream: usize,
    pub(in crate::alsa) channel: usize,
    pub(in crate::alsa) frame: usize,
    pub(in crate::alsa) end: usize,
}

#[derive(Default)]
struct Fake {
    #[cfg(opendot_ul9)]
    routes: Vec<(&'static str, u32)>,
    #[cfg(opendot_ul9)]
    cuts: Vec<Cut>,
    #[cfg(opendot_ul9)]
    route: Vec<u8>,
    hardware: Option<Hardware>,
    fails: Vec<Fail>,
    hits: usize,
    calls: Vec<&'static str>,
    fallible: Vec<(&'static str, usize)>,
    live: Vec<(usize, &'static str)>,
    handles: usize,
    misuse: Vec<String>,
    params: Params,
}

pub(super) struct Record {
    pub(super) hits: usize,
    pub(super) calls: Vec<&'static str>,
    pub(super) fallible: Vec<(&'static str, usize)>,
    pub(super) live: Vec<(usize, &'static str)>,
    pub(super) misuse: Vec<String>,
}

thread_local! {
    static FAKE: RefCell<Fake> = RefCell::default();
}

fn with<T>(run: impl FnOnce(&mut Fake) -> T) -> T {
    FAKE.with_borrow_mut(run)
}

pub(super) fn install(hardware: Hardware, fails: &[Fail]) {
    with(|f| {
        *f = Fake {
            hardware: Some(hardware),
            fails: fails.to_vec(),
            ..Fake::default()
        };
    });
}

pub(super) fn record() -> Record {
    with(|f| Record {
        hits: f.hits,
        calls: f.calls.clone(),
        fallible: f.fallible.clone(),
        live: f.live.clone(),
        misuse: f.misuse.clone(),
    })
}

impl Fake {
    fn call(&mut self, name: &'static str) -> Option<How> {
        self.calls.push(name);
        let nth = self.calls.iter().filter(|n| **n == name).count();
        let how = self
            .fails
            .iter()
            .find(|f| f.name == name && f.nth == nth)
            .map(|f| f.how);
        self.hits += usize::from(how.is_some());
        how
    }

    fn fallible(&mut self, name: &'static str) -> Option<How> {
        let how = self.call(name);
        let nth = self.calls.iter().filter(|n| **n == name).count();
        self.fallible.push((name, nth));
        how
    }

    fn code(&mut self, name: &'static str) -> c_int {
        match self.fallible(name) {
            Some(How::Code(code)) => code,
            _ => 0,
        }
    }

    fn require(&mut self, good: bool, what: &str) {
        if !good {
            self.misuse.push(what.to_owned());
        }
    }

    fn holds(&mut self, name: &str, handle: *const c_void, kind: &'static str) {
        let good = self.live.contains(&(handle.addr(), kind));
        self.require(good, &format!("{name} without a live {kind}"));
    }

    fn release(&mut self, name: &str, handle: *const c_void, kind: &'static str) {
        self.holds(name, handle, kind);
        self.live.retain(|h| *h != (handle.addr(), kind));
    }

    fn create(&mut self, name: &'static str, kind: &'static str) -> Result<*mut c_void, c_int> {
        match self.fallible(name) {
            Some(How::Code(code)) => Err(code),
            Some(_) => Ok(ptr::null_mut()),
            None => {
                self.handles += 1;
                let handle = self.handles * 16;
                self.live.push((handle, kind));
                Ok(ptr::without_provenance_mut(handle))
            }
        }
    }

    fn text(
        &mut self,
        name: &'static str,
        good: impl FnOnce(Hardware) -> &'static CStr,
    ) -> *const c_char {
        match (self.call(name), self.hardware) {
            (None, Some(hardware)) => good(hardware).as_ptr(),
            (Some(How::Wrong), _) => c"other".as_ptr(),
            _ => ptr::null(),
        }
    }
}

unsafe fn give(out: *mut *mut c_void, made: Result<*mut c_void, c_int>) -> c_int {
    match made {
        Ok(handle) => {
            unsafe { *out = handle };
            0
        }
        Err(code) => code,
    }
}

macro_rules! create {
    ($($name:ident: $kind:literal;)*) => {$(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(out: *mut *mut c_void) -> c_int {
            let made = with(|f| f.create(stringify!($name), $kind));
            unsafe { give(out, made) }
        }
    )*};
}

create! {
    snd_ctl_card_info_malloc: "card info";
    snd_pcm_info_malloc: "pcm info";
    snd_pcm_hw_params_malloc: "hw params";
    snd_pcm_sw_params_malloc: "sw params";
    snd_pcm_status_malloc: "status";
}

macro_rules! free {
    ($($name:ident: $kind:literal;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(handle: *mut c_void) {
            with(|f| {
                f.call(stringify!($name));
                f.release(stringify!($name), handle, $kind);
            });
        }
    )*};
}

free! {
    snd_ctl_card_info_free: "card info";
    snd_pcm_info_free: "pcm info";
    snd_pcm_hw_params_free: "hw params";
    snd_pcm_sw_params_free: "sw params";
    snd_pcm_status_free: "status";
}

macro_rules! close {
    ($($name:ident: $kind:literal;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(handle: *mut c_void) -> c_int {
            with(|f| {
                f.release(stringify!($name), handle, $kind);
                f.code(stringify!($name))
            })
        }
    )*};
}

close! {
    snd_ctl_close: "ctl";
    snd_pcm_close: "pcm";
}

macro_rules! on_handle {
    ($($name:ident: $kind:literal;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(handle: *mut c_void) -> c_int {
            with(|f| {
                f.holds(stringify!($name), handle, $kind);
                f.code(stringify!($name))
            })
        }
    )*};
}

on_handle! {
    snd_pcm_prepare: "pcm";
    snd_pcm_start: "pcm";
    snd_pcm_drop: "pcm";
}

macro_rules! on_pair {
    ($($name:ident: $kind:literal, $other:literal;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(handle: *mut c_void, data: *mut c_void) -> c_int {
            with(|f| {
                f.holds(stringify!($name), handle, $kind);
                f.holds(stringify!($name), data, $other);
                f.code(stringify!($name))
            })
        }
    )*};
}

on_pair! {
    snd_ctl_card_info: "ctl", "card info";
    snd_ctl_pcm_info: "ctl", "pcm info";
    snd_pcm_info: "pcm", "pcm info";
    snd_pcm_hw_params_any: "pcm", "hw params";
    snd_pcm_hw_params: "pcm", "hw params";
    snd_pcm_hw_params_current: "pcm", "hw params";
    snd_pcm_sw_params_current: "pcm", "sw params";
    snd_pcm_sw_params: "pcm", "sw params";
    snd_pcm_status: "pcm", "status";
}

macro_rules! kind_of {
    ($($name:ident: $kind:literal;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(handle: *mut c_void) -> c_int {
            with(|f| {
                f.holds(stringify!($name), handle, $kind);
                c_int::from(f.call(stringify!($name)).is_some())
            })
        }
    )*};
}

kind_of! {
    snd_ctl_type: "ctl";
    snd_pcm_type: "pcm";
}

macro_rules! text {
    ($($name:ident: $kind:literal, $field:ident;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(info: *const c_void) -> *const c_char {
            with(|f| {
                f.holds(stringify!($name), info, $kind);
                f.text(stringify!($name), |h| h.$field)
            })
        }
    )*};
}

text! {
    snd_ctl_card_info_get_id: "card info", card;
    snd_ctl_card_info_get_name: "card info", card_name;
    snd_ctl_card_info_get_driver: "card info", driver;
    snd_pcm_info_get_id: "pcm info", pcm;
    snd_pcm_info_get_name: "pcm info", pcm_name;
}

macro_rules! number {
    ($($name:ident: $kind:literal, $type:ty, $good:expr;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(info: *const c_void) -> $type {
            with(|f| {
                f.holds(stringify!($name), info, $kind);
                let good: fn(&Fake) -> $type = $good;
                good(f) + <$type>::from(f.call(stringify!($name)).is_some())
            })
        }
    )*};
}

number! {
    snd_ctl_card_info_get_card: "card info", c_int, |_| 0;
    snd_pcm_info_get_card: "pcm info", c_int, |_| 0;
    snd_pcm_info_get_device: "pcm info", c_uint, |f| f.hardware.map_or(0, |h| h.device);
    snd_pcm_info_get_subdevice: "pcm info", c_uint, |_| 0;
    snd_pcm_info_get_stream: "pcm info", c_int, |_| CAPTURE;
    snd_pcm_status_get_state: "status", c_int, |_| RUNNING;
    snd_pcm_status_get_avail: "status", c_ulong, |f| f.params.period;
    snd_pcm_status_get_avail_max: "status", c_ulong, |f| f.params.period;
}

macro_rules! set {
    ($($name:ident: $kind:literal, $field:ident: $type:ty $(, $dir:ident)?;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(
            pcm: *mut c_void,
            params: *mut c_void,
            value: $type,
            $($dir: c_int,)?
        ) -> c_int {
            with(|f| {
                f.holds(stringify!($name), pcm, "pcm");
                f.holds(stringify!($name), params, $kind);
                $(f.require($dir == 0, stringify!($name));)?
                f.params.$field = value;
                f.code(stringify!($name))
            })
        }
    )*};
}

set! {
    snd_pcm_hw_params_set_access: "hw params", access: c_int;
    snd_pcm_hw_params_set_format: "hw params", format: c_int;
    snd_pcm_hw_params_set_channels: "hw params", channels: c_uint;
    snd_pcm_hw_params_set_rate: "hw params", rate: c_uint, dir;
    snd_pcm_hw_params_set_period_size: "hw params", period: c_ulong, dir;
    snd_pcm_hw_params_set_periods: "hw params", periods: c_uint, dir;
    snd_pcm_hw_params_set_buffer_size: "hw params", buffer: c_ulong;
    snd_pcm_sw_params_set_tstamp_mode: "sw params", mode: c_int;
    snd_pcm_sw_params_set_tstamp_type: "sw params", kind: c_int;
    snd_pcm_sw_params_set_avail_min: "sw params", avail_min: c_ulong;
}

macro_rules! get {
    ($($name:ident: $kind:literal, $field:ident: $type:ty $(, $dir:ident)?;)*) => {$(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(
            params: *const c_void,
            out: *mut $type,
            $($dir: *mut c_int,)?
        ) -> c_int {
            with(|f| {
                f.holds(stringify!($name), params, $kind);
                let (code, wrong) = match f.fallible(stringify!($name)) {
                    Some(How::Code(code)) => (code, 0),
                    Some(_) => (0, 1),
                    None => (0, 0),
                };
                unsafe {
                    *out = f.params.$field + wrong;
                    $(*$dir = 0;)?
                }
                code
            })
        }
    )*};
}

get! {
    snd_pcm_hw_params_get_access: "hw params", access: c_int;
    snd_pcm_hw_params_get_format: "hw params", format: c_int;
    snd_pcm_hw_params_get_channels: "hw params", channels: c_uint;
    snd_pcm_hw_params_get_rate: "hw params", rate: c_uint, dir;
    snd_pcm_hw_params_get_period_size: "hw params", period: c_ulong, dir;
    snd_pcm_hw_params_get_periods: "hw params", periods: c_uint, dir;
    snd_pcm_hw_params_get_buffer_size: "hw params", buffer: c_ulong;
    snd_pcm_sw_params_get_tstamp_mode: "sw params", mode: c_int;
    snd_pcm_sw_params_get_tstamp_type: "sw params", kind: c_int;
    snd_pcm_sw_params_get_avail_min: "sw params", avail_min: c_ulong;
}

macro_rules! select {
    ($($name:ident: $type:ty, $good:expr;)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(info: *mut c_void, value: $type) {
            with(|f| {
                f.call(stringify!($name));
                f.holds(stringify!($name), info, "pcm info");
                let good: fn(&Fake) -> Option<$type> = $good;
                let good = good(f) == Some(value);
                f.require(good, stringify!($name));
            });
        }
    )*};
}

select! {
    snd_pcm_info_set_device: c_uint, |f| f.hardware.map(|h| h.device);
    snd_pcm_info_set_subdevice: c_uint, |_| Some(0);
    snd_pcm_info_set_stream: c_int, |_| Some(CAPTURE);
}

#[unsafe(no_mangle)]
extern "C" fn snd_pcm_hw_params_set_rate_resample(
    pcm: *mut c_void,
    params: *mut c_void,
    on: c_uint,
) -> c_int {
    with(|f| {
        f.holds("snd_pcm_hw_params_set_rate_resample", pcm, "pcm");
        f.holds("snd_pcm_hw_params_set_rate_resample", params, "hw params");
        f.require(on == 0, "resampling");
        f.code("snd_pcm_hw_params_set_rate_resample")
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn snd_ctl_open(
    out: *mut *mut c_void,
    name: *const c_char,
    mode: c_int,
) -> c_int {
    let name = unsafe { CStr::from_ptr(name) };
    let made = with(|f| {
        f.require(name == c"hw:0" && mode == 0, "snd_ctl_open arguments");
        f.create("snd_ctl_open", "ctl")
    });
    unsafe { give(out, made) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn snd_pcm_open(
    out: *mut *mut c_void,
    name: *const c_char,
    stream: c_int,
    mode: c_int,
) -> c_int {
    let name = unsafe { CStr::from_ptr(name) };
    let made = with(|f| {
        let good = f.hardware.is_some_and(|h| h.address == name);
        f.require(
            good && stream == CAPTURE && mode == OPEN_MODE,
            "snd_pcm_open arguments",
        );
        f.create("snd_pcm_open", "pcm")
    });
    unsafe { give(out, made) }
}

#[unsafe(no_mangle)]
extern "C" fn snd_pcm_wait(pcm: *mut c_void, _: c_int) -> c_int {
    with(|f| {
        f.holds("snd_pcm_wait", pcm, "pcm");
        match f.call("snd_pcm_wait") {
            Some(How::Code(code)) => code,
            _ => 1,
        }
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn snd_pcm_readi(pcm: *mut c_void, buf: *mut c_void, frames: c_ulong) -> c_long {
    with(|f| {
        f.holds("snd_pcm_readi", pcm, "pcm");
        let valid = frames as usize == PERIOD && !buf.is_null();
        f.require(valid, "read buffer");
        if valid {
            let value = if restarted(f) { 0x91 } else { 0x71 };
            unsafe { ptr::write_bytes(buf.cast::<u8>(), value, PERIOD * FRAME_BYTES) };
            #[cfg(opendot_ul9)]
            unsafe {
                zero_cuts(f, buf.cast::<u8>())
            };
        }
        match f.fallible("snd_pcm_readi") {
            Some(How::Code(code)) => c_long::from(code),
            _ => frames as c_long,
        }
    })
}

#[cfg(opendot_ul9)]
unsafe fn zero_cuts(f: &Fake, bytes: *mut u8) {
    let streams = f.calls.iter().filter(|n| **n == "snd_pcm_start").count();
    let read = f
        .calls
        .iter()
        .rev()
        .take_while(|n| **n != "snd_pcm_start")
        .filter(|n| **n == "snd_pcm_readi")
        .count();
    for cut in f.cuts.iter().filter(|cut| cut.stream == streams) {
        let start = read * PERIOD;
        for frame in cut.frame.saturating_sub(start)..cut.end.saturating_sub(start).min(PERIOD) {
            unsafe { ptr::write_bytes(bytes.add(frame * FRAME_BYTES + cut.channel * 4), 0, 4) };
        }
    }
}

fn stamp(periods: usize) -> timespec {
    let ns = periods as i64 * 20_000_000;
    timespec {
        tv_sec: 1 + ns / 1_000_000_000,
        tv_nsec: ns % 1_000_000_000,
    }
}

fn restarted(f: &Fake) -> bool {
    f.calls.iter().filter(|n| **n == "snd_pcm_start").count() > 1
}

fn trigger(f: &Fake) -> usize {
    if restarted(f) { 100 } else { 0 }
}

fn current(f: &Fake) -> timespec {
    stamp(
        trigger(f)
            + f.calls
                .iter()
                .rev()
                .take_while(|n| **n != "snd_pcm_start")
                .filter(|n| **n == "snd_pcm_status")
                .count(),
    )
}

pub(in crate::alsa) unsafe fn clock_gettime(id: libc::clockid_t, time: *mut timespec) -> c_int {
    with(|f| {
        f.require(id == libc::CLOCK_MONOTONIC, "query clock");
        unsafe { time.write(current(f)) };
        f.code("clock_gettime")
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn snd_pcm_status_get_htstamp(status: *const c_void, time: *mut timespec) {
    with(|f| {
        f.holds("snd_pcm_status_get_htstamp", status, "status");
        unsafe { time.write(current(f)) };
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn snd_pcm_status_get_trigger_htstamp(
    status: *const c_void,
    time: *mut timespec,
) {
    with(|f| {
        f.holds("snd_pcm_status_get_trigger_htstamp", status, "status");
        unsafe { time.write(stamp(trigger(f))) };
    });
}

#[cfg(opendot_ul9)]
pub(super) fn set_cuts(cuts: &[Cut]) {
    with(|f| f.cuts = cuts.to_vec());
}

#[cfg(opendot_ul9)]
pub(super) fn set_profile(profile: crate::alsa::live::RouteProfile) {
    with(|f| f.routes = profile.layout().routes);
}

#[cfg(opendot_ul9)]
pub(super) fn set_routes(sku: micprobe::frame::Sku) {
    with(|f| f.routes = micprobe::frame::Layout::ul9(sku).routes);
}

#[cfg(opendot_ul9)]
mod routes {
    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_list(ctl: *mut c_void, _: *mut c_void) -> c_int {
        with(|f| {
            f.holds("snd_ctl_elem_list", ctl, "ctl");
            f.code("snd_ctl_elem_list")
        })
    }

    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_list_get_count(_: *const c_void) -> c_uint {
        39
    }

    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_list_get_used(_: *const c_void) -> c_uint {
        39
    }

    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_list_get_name(_: *const c_void, index: c_uint) -> *const c_char {
        if index == 38 {
            return with(|f| match f.call("extra_control") {
                Some(How::Wrong) => c"O30 I99 Switch".as_ptr(),
                _ => c"O32 I18 Switch".as_ptr(),
            });
        }
        static NAMES: std::sync::LazyLock<Vec<std::ffi::CString>> =
            std::sync::LazyLock::new(|| {
                crate::alsa::routes::INPUTS
                    .iter()
                    .enumerate()
                    .flat_map(|(n, inputs)| {
                        inputs.iter().map(move |i| {
                            std::ffi::CString::new(format!("O{} I{i} Switch", n + 26)).unwrap()
                        })
                    })
                    .collect()
            });
        NAMES[index as usize].as_ptr()
    }

    use super::*;
    unsafe extern "C" {
        fn snd_ctl_elem_info_get_interface(info: *const c_void) -> c_int;
        fn snd_ctl_elem_info_get_name(info: *const c_void) -> *const c_char;
        fn snd_ctl_elem_value_get_interface(value: *const c_void) -> c_int;
        fn snd_ctl_elem_value_get_name(value: *const c_void) -> *const c_char;
        fn snd_ctl_elem_value_set_boolean(value: *mut c_void, index: c_uint, val: c_long);
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn snd_ctl_elem_info(ctl: *mut c_void, info: *mut c_void) -> c_int {
        with(|f| {
            f.holds("snd_ctl_elem_info", ctl, "ctl");
            f.require(
                unsafe { snd_ctl_elem_info_get_interface(info) } == 2,
                "info interface",
            );
            f.route = unsafe { CStr::from_ptr(snd_ctl_elem_info_get_name(info)) }
                .to_bytes()
                .to_vec();
            f.code("snd_ctl_elem_info")
        })
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn snd_ctl_elem_read(ctl: *mut c_void, value: *mut c_void) -> c_int {
        with(|f| {
            f.holds("snd_ctl_elem_read", ctl, "ctl");
            f.require(
                unsafe { snd_ctl_elem_value_get_interface(value) } == 2,
                "value interface",
            );
            let name = unsafe { CStr::from_ptr(snd_ctl_elem_value_get_name(value)) }.to_bytes();
            f.require(name == f.route, "route changed");
            let on = f.routes.iter().any(|(route, _)| route.as_bytes() == name);
            let invert = match f.fallible("snd_ctl_elem_read") {
                Some(How::Code(code)) => return code,
                Some(How::Wrong) => true,
                _ => false,
            };
            unsafe { snd_ctl_elem_value_set_boolean(value, 0, c_long::from(on ^ invert)) };
            0
        })
    }

    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_info_get_type(_: *const c_void) -> c_int {
        1
    }
    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_info_get_count(_: *const c_void) -> c_uint {
        1
    }
    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_info_is_readable(_: *const c_void) -> c_int {
        1
    }
    #[unsafe(no_mangle)]
    extern "C" fn snd_ctl_elem_info_is_inactive(_: *const c_void) -> c_int {
        0
    }
}
