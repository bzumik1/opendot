use super::{OpenError, Owned, check};
use micprobe::frame::{Layout, Sku};
use std::ffi::{CString, c_char, c_int, c_uint, c_void};

const INPUTS: [&[u8]; 6] = [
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

pub(super) unsafe fn verify(ctl: *mut c_void, sku: Sku) -> Result<(), OpenError> {
    let layout = Layout::ul9(sku);
    for (channel, inputs) in INPUTS.iter().enumerate() {
        let (wanted, _) = layout.routes[channel];
        let mut found = false;
        for input in *inputs {
            let name = format!("O{} I{input} Switch", 26 + channel);
            let expected = name == wanted;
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
        if !found {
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
