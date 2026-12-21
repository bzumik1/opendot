use super::live::RouteProfile;
use super::{OpenError, Owned, check};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};

pub(super) const INPUTS: [&[u8]; 6] = [
    &[12, 40, 42, 43, 44, 45],
    &[13, 41, 42, 43, 44, 45],
    &[14, 22, 42, 43, 44, 45],
    &[15, 23, 40, 42, 43, 44, 45],
    &[16, 22, 26, 27, 40, 41, 46],
    &[17, 23, 27, 28, 41, 47],
];

const MIXER: c_int = 2;
const BOOLEAN: c_int = 1;

unsafe extern "C" {
    fn snd_ctl_elem_list_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_list_free(list: *mut c_void);
    fn snd_ctl_elem_list_alloc_space(list: *mut c_void, space: c_uint) -> c_int;
    fn snd_ctl_elem_list_free_space(list: *mut c_void);
    fn snd_ctl_elem_list(ctl: *mut c_void, list: *mut c_void) -> c_int;
    fn snd_ctl_elem_list_get_count(list: *const c_void) -> c_uint;
    fn snd_ctl_elem_list_get_used(list: *const c_void) -> c_uint;
    fn snd_ctl_elem_list_get_name(list: *const c_void, index: c_uint) -> *const c_char;
    fn snd_ctl_elem_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_info_free(info: *mut c_void);
    fn snd_ctl_elem_info_set_interface(info: *mut c_void, iface: c_int);
    fn snd_ctl_elem_info_set_name(info: *mut c_void, name: *const c_char);
    fn snd_ctl_elem_info(ctl: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_ctl_elem_info_get_type(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_get_count(info: *const c_void) -> c_uint;
    fn snd_ctl_elem_info_is_readable(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_is_inactive(info: *const c_void) -> c_int;
    fn snd_ctl_elem_value_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_value_free(value: *mut c_void);
    fn snd_ctl_elem_value_set_interface(value: *mut c_void, iface: c_int);
    fn snd_ctl_elem_value_set_name(value: *mut c_void, name: *const c_char);
    fn snd_ctl_elem_read(ctl: *mut c_void, value: *mut c_void) -> c_int;
    fn snd_ctl_elem_value_get_boolean(value: *const c_void, idx: c_uint) -> c_int;
}

unsafe extern "C" fn free_list(list: *mut c_void) {
    unsafe {
        snd_ctl_elem_list_free_space(list);
        snd_ctl_elem_list_free(list);
    }
}

unsafe fn verify_inventory(ctl: *mut c_void) -> Result<(), OpenError> {
    const LIMIT: c_uint = 8192;
    unsafe {
        let list = Owned::new(snd_ctl_elem_list_malloc, free_list)?;
        check(snd_ctl_elem_list_alloc_space(list.raw, LIMIT))?;
        check(snd_ctl_elem_list(ctl, list.raw))?;
        let count = snd_ctl_elem_list_get_count(list.raw);
        if count > LIMIT || snd_ctl_elem_list_get_used(list.raw) != count {
            return Err(OpenError::Routing);
        }
        let mut remaining: std::collections::BTreeSet<_> = INPUTS
            .iter()
            .enumerate()
            .flat_map(|(n, inputs)| {
                inputs
                    .iter()
                    .map(move |i| format!("O{} I{i} Switch", 26 + n).into_bytes())
            })
            .collect();
        for index in 0..count {
            let name = snd_ctl_elem_list_get_name(list.raw, index);
            if name.is_null() {
                return Err(OpenError::Routing);
            }
            let name = CStr::from_ptr(name).to_bytes();
            if matches!(
                name,
                [b'O', b'2', b'6'..=b'9', b' ', ..] | [b'O', b'3', b'0'..=b'1', b' ', ..]
            ) && !remaining.remove(name)
            {
                return Err(OpenError::Routing);
            }
        }
        if !remaining.is_empty() {
            return Err(OpenError::Routing);
        }
    }
    Ok(())
}

pub(super) unsafe fn verify(ctl: *mut c_void, profile: RouteProfile) -> Result<(), OpenError> {
    if profile == RouteProfile::TiCaptureOnly {
        unsafe {
            verify_inventory(ctl)?;
        }
    }
    let layout = profile.layout();
    for (channel, inputs) in INPUTS.iter().enumerate() {
        let wanted = match profile {
            RouteProfile::TiCaptureOnly if channel >= 4 => None,
            _ => Some(layout.routes[channel].0),
        };
        let mut found = false;
        for input in *inputs {
            let name = format!("O{} I{input} Switch", 26 + channel);
            let expected = Some(name.as_str()) == wanted;
            found |= expected;
            let name = CString::new(name).unwrap();
            unsafe {
                let info = Owned::new(snd_ctl_elem_info_malloc, snd_ctl_elem_info_free)?;
                snd_ctl_elem_info_set_interface(info.raw, MIXER);
                snd_ctl_elem_info_set_name(info.raw, name.as_ptr());
                check(snd_ctl_elem_info(ctl, info.raw))?;
                if snd_ctl_elem_info_get_type(info.raw) != BOOLEAN
                    || snd_ctl_elem_info_get_count(info.raw) != 1
                    || snd_ctl_elem_info_is_readable(info.raw) == 0
                    || snd_ctl_elem_info_is_inactive(info.raw) != 0
                {
                    return Err(OpenError::Routing);
                }
                let value = Owned::new(snd_ctl_elem_value_malloc, snd_ctl_elem_value_free)?;
                snd_ctl_elem_value_set_interface(value.raw, MIXER);
                snd_ctl_elem_value_set_name(value.raw, name.as_ptr());
                check(snd_ctl_elem_read(ctl, value.raw))?;
                if snd_ctl_elem_value_get_boolean(value.raw, 0) != i32::from(expected) {
                    return Err(OpenError::Routing);
                }
            }
        }
        if wanted.is_some() && !found {
            return Err(OpenError::Routing);
        }
    }
    Ok(())
}

#[test]
fn switches_match_driver_paths() {
    let source = include_str!(
        "../../../buildroot/board/cannoli/echo64/patches/mt8519-612/sound/soc/mediatek/mt8519/mt8519-afe-pcm.c"
    );
    for (index, inputs) in INPUTS.iter().enumerate() {
        let prefix = format!("{{\"O{}\", ", 26 + index);
        let mut paths: Vec<_> = source
            .lines()
            .filter_map(|line| {
                let path = line.trim().strip_prefix(&prefix)?;
                Some(
                    path.strip_prefix("\"I")
                        .unwrap()
                        .split_once(" Switch\",")
                        .unwrap()
                        .0
                        .parse::<u8>()
                        .unwrap(),
                )
            })
            .collect();
        paths.sort_unstable();
        assert_eq!(&paths, inputs);
    }
}
