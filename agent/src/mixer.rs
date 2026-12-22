use crate::speaker::{self, Card, ControlInfo, Controls, Kind};
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};

const CARD_ADDRESS: &CStr = c"hw:0";
const TYPE_HW: c_int = 0;
const IFACE_MIXER: c_int = 2;
const TYPE_BOOLEAN: c_int = 1;
const TYPE_INTEGER: c_int = 2;

#[link(name = "asound")]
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
    fn snd_ctl_elem_id_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_id_free(id: *mut c_void);
    fn snd_ctl_elem_id_set_interface(id: *mut c_void, interface: c_int);
    fn snd_ctl_elem_id_set_name(id: *mut c_void, name: *const c_char);
    fn snd_ctl_elem_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_info_free(info: *mut c_void);
    fn snd_ctl_elem_info_set_id(info: *mut c_void, id: *const c_void);
    fn snd_ctl_elem_info(ctl: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_ctl_elem_info_get_type(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_get_count(info: *const c_void) -> c_uint;
    fn snd_ctl_elem_info_is_readable(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_is_writable(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_is_inactive(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_get_min(info: *const c_void) -> c_long;
    fn snd_ctl_elem_info_get_max(info: *const c_void) -> c_long;
    fn snd_ctl_elem_value_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_value_free(value: *mut c_void);
    fn snd_ctl_elem_value_set_id(value: *mut c_void, id: *const c_void);
    fn snd_ctl_elem_read(ctl: *mut c_void, value: *mut c_void) -> c_int;
    fn snd_ctl_elem_write(ctl: *mut c_void, value: *mut c_void) -> c_int;
    fn snd_ctl_elem_value_get_integer(value: *const c_void, index: c_uint) -> c_long;
    fn snd_ctl_elem_value_get_boolean(value: *const c_void, index: c_uint) -> c_int;
    fn snd_ctl_elem_value_set_integer(value: *mut c_void, index: c_uint, data: c_long);
    fn snd_ctl_elem_value_set_boolean(value: *mut c_void, index: c_uint, data: c_long);
}

struct Owned {
    raw: *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
}

impl Owned {
    fn new(
        malloc: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
        free: unsafe extern "C" fn(*mut c_void),
    ) -> Result<Self, String> {
        let mut raw = std::ptr::null_mut();
        check("allocation", unsafe { malloc(&raw mut raw) })?;
        if raw.is_null() {
            return Err("allocation returned nothing".into());
        }
        Ok(Self { raw, free })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.free)(self.raw) }
    }
}

fn check(call: &str, code: c_int) -> Result<(), String> {
    if code < 0 {
        Err(format!("{call} failed ({code})"))
    } else {
        Ok(())
    }
}

fn text(pointer: *const c_char) -> Result<String, String> {
    if pointer.is_null() {
        return Err("the card information is incomplete".into());
    }
    Ok(unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned())
}

pub struct Mixer(*mut c_void);

unsafe impl Send for Mixer {}

impl Mixer {
    pub fn open(expected: &Card) -> Result<Self, String> {
        let mut raw = std::ptr::null_mut();
        check("snd_ctl_open", unsafe {
            snd_ctl_open(&raw mut raw, CARD_ADDRESS.as_ptr(), 0)
        })?;
        if raw.is_null() {
            return Err("snd_ctl_open returned no handle".into());
        }
        let mixer = Self(raw);
        mixer.identify(expected)?;
        Ok(mixer)
    }

    fn identify(&self, expected: &Card) -> Result<(), String> {
        if unsafe { snd_ctl_type(self.0) } != TYPE_HW {
            return Err("hw:0 is not a hardware control".into());
        }
        let card = Owned::new(snd_ctl_card_info_malloc, snd_ctl_card_info_free)?;
        check("snd_ctl_card_info", unsafe {
            snd_ctl_card_info(self.0, card.raw)
        })?;
        let (index, id, name, driver) = unsafe {
            (
                snd_ctl_card_info_get_card(card.raw),
                text(snd_ctl_card_info_get_id(card.raw))?,
                text(snd_ctl_card_info_get_name(card.raw))?,
                text(snd_ctl_card_info_get_driver(card.raw))?,
            )
        };
        if speaker::card_matches(expected, index, &id, &name, &driver) {
            Ok(())
        } else {
            Err("hw:0 is not the expected sound card".into())
        }
    }

    fn id(name: &str) -> Result<Owned, String> {
        let id = Owned::new(snd_ctl_elem_id_malloc, snd_ctl_elem_id_free)?;
        let name = CString::new(name).map_err(|e| e.to_string())?;
        unsafe {
            snd_ctl_elem_id_set_interface(id.raw, IFACE_MIXER);
            snd_ctl_elem_id_set_name(id.raw, name.as_ptr());
        }
        Ok(id)
    }

    #[allow(clippy::useless_conversion)]
    fn element(&self, name: &str) -> Result<(Owned, ControlInfo), String> {
        let id = Self::id(name)?;
        let info = Owned::new(snd_ctl_elem_info_malloc, snd_ctl_elem_info_free)?;
        unsafe { snd_ctl_elem_info_set_id(info.raw, id.raw) };
        check(&format!("reading the information of {name:?}"), unsafe {
            snd_ctl_elem_info(self.0, info.raw)
        })?;
        let p = info.raw;
        let kind = match unsafe { snd_ctl_elem_info_get_type(p) } {
            TYPE_BOOLEAN => Kind::Boolean,
            TYPE_INTEGER => Kind::Integer,
            _ => Kind::Other,
        };
        let info = unsafe {
            ControlInfo {
                kind,
                count: snd_ctl_elem_info_get_count(p),
                readable: snd_ctl_elem_info_is_readable(p) != 0,
                writable: snd_ctl_elem_info_is_writable(p) != 0,
                inactive: snd_ctl_elem_info_is_inactive(p) != 0,
                min: if kind == Kind::Integer {
                    i64::from(snd_ctl_elem_info_get_min(p))
                } else {
                    0
                },
                max: if kind == Kind::Integer {
                    i64::from(snd_ctl_elem_info_get_max(p))
                } else {
                    1
                },
            }
        };
        Ok((id, info))
    }

    #[allow(clippy::useless_conversion)]
    fn value(&self, id: &Owned, kind: Kind) -> Result<i64, String> {
        let value = Owned::new(snd_ctl_elem_value_malloc, snd_ctl_elem_value_free)?;
        unsafe { snd_ctl_elem_value_set_id(value.raw, id.raw) };
        check("snd_ctl_elem_read", unsafe {
            snd_ctl_elem_read(self.0, value.raw)
        })?;
        Ok(match kind {
            Kind::Boolean => i64::from(unsafe { snd_ctl_elem_value_get_boolean(value.raw, 0) }),
            _ => i64::from(unsafe { snd_ctl_elem_value_get_integer(value.raw, 0) }),
        })
    }
}

impl Controls for Mixer {
    fn info(&mut self, name: &str) -> Result<ControlInfo, String> {
        self.element(name).map(|(_, info)| info)
    }

    fn read(&mut self, name: &str) -> Result<i64, String> {
        let (id, info) = self.element(name)?;
        if info.kind == Kind::Other || !info.readable || info.count != 1 {
            return Err(format!("the control {name:?} cannot be read"));
        }
        self.value(&id, info.kind)
    }

    fn write(&mut self, name: &str, data: i64) -> Result<(), String> {
        let (id, info) = self.element(name)?;
        if info.kind == Kind::Other || !info.writable || info.count != 1 {
            return Err(format!("the control {name:?} cannot be written"));
        }
        let value = Owned::new(snd_ctl_elem_value_malloc, snd_ctl_elem_value_free)?;
        unsafe {
            snd_ctl_elem_value_set_id(value.raw, id.raw);
            match info.kind {
                Kind::Boolean => snd_ctl_elem_value_set_boolean(value.raw, 0, data as c_long),
                _ => snd_ctl_elem_value_set_integer(value.raw, 0, data as c_long),
            }
        }
        check("snd_ctl_elem_write", unsafe {
            snd_ctl_elem_write(self.0, value.raw)
        })?;
        if self.value(&id, info.kind)? == data {
            Ok(())
        } else {
            Err(format!("the control {name:?} did not keep its value"))
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        unsafe { snd_ctl_close(self.0) };
    }
}
