use super::{CAPTURE, OpenError, Owned, check};
use crate::capture::Fault;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

unsafe extern "C" {
    fn snd_ctl_open(out: *mut *mut c_void, name: *const c_char, mode: c_int) -> c_int;
    fn snd_ctl_type(ctl: *mut c_void) -> c_int;
    fn snd_ctl_close(ctl: *mut c_void) -> c_int;
    fn snd_ctl_card_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_card_info_free(info: *mut c_void);
    fn snd_ctl_card_info(ctl: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_ctl_card_info_get_card(info: *const c_void) -> c_int;
    fn snd_ctl_card_info_get_id(info: *const c_void) -> *const c_char;
    fn snd_ctl_card_info_get_name(info: *const c_void) -> *const c_char;
    fn snd_ctl_card_info_get_driver(info: *const c_void) -> *const c_char;
    fn snd_ctl_pcm_info(ctl: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_pcm_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_pcm_info_free(info: *mut c_void);
    fn snd_pcm_info_set_device(info: *mut c_void, device: c_uint);
    fn snd_pcm_info_set_subdevice(info: *mut c_void, sub: c_uint);
    fn snd_pcm_info_set_stream(info: *mut c_void, stream: c_int);
    fn snd_pcm_info(pcm: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_pcm_info_get_card(info: *const c_void) -> c_int;
    fn snd_pcm_info_get_device(info: *const c_void) -> c_uint;
    fn snd_pcm_info_get_subdevice(info: *const c_void) -> c_uint;
    fn snd_pcm_info_get_stream(info: *const c_void) -> c_int;
    fn snd_pcm_info_get_id(info: *const c_void) -> *const c_char;
    fn snd_pcm_info_get_name(info: *const c_void) -> *const c_char;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Card<'a> {
    index: i32,
    id: &'a CStr,
    name: &'a CStr,
    driver: &'a CStr,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Device<'a> {
    card: i32,
    device: u32,
    subdevice: u32,
    stream: i32,
    id: &'a CStr,
    name: &'a CStr,
}

pub(super) struct Target {
    card: Card<'static>,
    device: Device<'static>,
    pub(super) address: &'static CStr,
}

pub(super) const UL9: Target = Target {
    card: Card {
        index: 0,
        id: c"mtsndcard",
        name: c"mt-snd-card",
        driver: c"mt-snd-card",
    },
    device: Device {
        card: 0,
        device: 9,
        subdevice: 0,
        stream: CAPTURE,
        id: c"UL9 Capture (*)",
        name: c"",
    },
    address: c"hw:0,9,0",
};

#[cfg(any(test, opendot_aloop))]
pub(super) const LOOPBACK: Target = Target {
    card: Card {
        index: 0,
        id: c"Loopback",
        name: c"Loopback",
        driver: c"Loopback",
    },
    device: Device {
        card: 0,
        device: 1,
        subdevice: 0,
        stream: CAPTURE,
        id: c"Loopback PCM",
        name: c"Loopback PCM",
    },
    address: c"hw:0,1,0",
};

pub(super) struct Control(pub(super) *mut c_void);

impl Control {
    pub(super) fn close(mut self) -> Result<(), Fault> {
        let raw = std::mem::replace(&mut self.0, std::ptr::null_mut());
        check(unsafe { snd_ctl_close(raw) })
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { snd_ctl_close(self.0) };
        }
    }
}

impl Target {
    fn card_matches(&self, found: Card<'_>) -> Result<(), OpenError> {
        if self.card == found {
            Ok(())
        } else {
            Err(OpenError::Card)
        }
    }

    fn device_matches(&self, found: Device<'_>) -> Result<(), OpenError> {
        if self.device == found {
            Ok(())
        } else {
            Err(OpenError::Device)
        }
    }

    fn verify(&self, info: &Owned) -> Result<(), OpenError> {
        let p = info.raw;
        unsafe {
            let id = snd_pcm_info_get_id(p);
            let name = snd_pcm_info_get_name(p);
            if id.is_null() || name.is_null() {
                return Err(OpenError::Device);
            }
            self.device_matches(Device {
                card: snd_pcm_info_get_card(p),
                device: snd_pcm_info_get_device(p),
                subdevice: snd_pcm_info_get_subdevice(p),
                stream: snd_pcm_info_get_stream(p),
                id: CStr::from_ptr(id),
                name: CStr::from_ptr(name),
            })
        }
    }

    pub(super) fn open_control(&self) -> Result<Control, OpenError> {
        let mut raw = std::ptr::null_mut();
        unsafe {
            check(snd_ctl_open(&raw mut raw, c"hw:0".as_ptr(), 0))?;
            if raw.is_null() {
                return Err(OpenError::Card);
            }
            let ctl = Control(raw);
            if snd_ctl_type(raw) != 0 {
                return Err(OpenError::NotHardware);
            }
            let card = Owned::new(snd_ctl_card_info_malloc, snd_ctl_card_info_free)?;
            check(snd_ctl_card_info(raw, card.raw))?;
            let id = snd_ctl_card_info_get_id(card.raw);
            let name = snd_ctl_card_info_get_name(card.raw);
            let driver = snd_ctl_card_info_get_driver(card.raw);
            if id.is_null() || name.is_null() || driver.is_null() {
                return Err(OpenError::Card);
            }
            self.card_matches(Card {
                index: snd_ctl_card_info_get_card(card.raw),
                id: CStr::from_ptr(id),
                name: CStr::from_ptr(name),
                driver: CStr::from_ptr(driver),
            })?;
            let info = Owned::new(snd_pcm_info_malloc, snd_pcm_info_free)?;
            snd_pcm_info_set_device(info.raw, self.device.device);
            snd_pcm_info_set_subdevice(info.raw, 0);
            snd_pcm_info_set_stream(info.raw, CAPTURE);
            check(snd_ctl_pcm_info(raw, info.raw))?;
            self.verify(&info)?;
            Ok(ctl)
        }
    }

    pub(super) fn check_control(
        &self,
        verify: impl FnOnce(*mut c_void) -> Result<(), OpenError>,
    ) -> Result<(), OpenError> {
        let ctl = self.open_control()?;
        verify(ctl.0)?;
        ctl.close()?;
        Ok(())
    }

    pub(super) fn check_pcm(&self, pcm: &super::Pcm) -> Result<(), OpenError> {
        let info = unsafe { Owned::new(snd_pcm_info_malloc, snd_pcm_info_free)? };
        check(unsafe { snd_pcm_info(pcm.0, info.raw) })?;
        self.verify(&info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_capture_targets_require_their_exact_card() {
        for t in [UL9, LOOPBACK] {
            let card = t.card;
            assert_eq!(t.card_matches(card), Ok(()));
            for bad in [
                Card { index: 1, ..card },
                Card {
                    id: c"other",
                    ..card
                },
                Card { name: c"", ..card },
                Card {
                    driver: c"another",
                    ..card
                },
            ] {
                assert_eq!(t.card_matches(bad), Err(OpenError::Card));
            }
        }
        assert_eq!(UL9.card_matches(LOOPBACK.card), Err(OpenError::Card));
    }

    #[test]
    fn the_pcm_must_match_even_after_a_good_card_check() {
        for t in [UL9, LOOPBACK] {
            let d = t.device;
            assert_eq!(t.device_matches(d), Ok(()));
            for bad in [
                Device { card: 1, ..d },
                Device { device: 0, ..d },
                Device { subdevice: 1, ..d },
                Device { stream: 0, ..d },
                Device {
                    id: c"UL90 Capture (*)",
                    ..d
                },
                Device { id: c"UL9", ..d },
                Device {
                    name: c"other",
                    ..d
                },
            ] {
                assert_eq!(t.device_matches(bad), Err(OpenError::Device));
            }
        }
        assert_eq!(UL9.device_matches(LOOPBACK.device), Err(OpenError::Device));
    }
}
