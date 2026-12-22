use super::identity::{Control, Target};
use super::routes::INPUTS;
use super::{OpenError, Owned, check};
use crate::capture::Fault;
use std::ffi::{CString, c_int, c_long, c_uint, c_void};

const MIXER: c_int = 2;
const BOOLEAN: c_int = 1;
const INTEGER: c_int = 2;
const VOLUME: i64 = 201;
const GAIN: i64 = 0;
const CHANNELS: usize = 4;

const ROUTES: [&str; CHANNELS] = [
    "O26 I42 Switch",
    "O27 I43 Switch",
    "O28 I44 Switch",
    "O29 I45 Switch",
];
const ENABLES: [&str; CHANNELS] = [
    "CH1_ASI_EN Switch",
    "CH2_ASI_EN Switch",
    "CH3_ASI_EN Switch",
    "CH4_ASI_EN Switch",
];
const VOLUMES: [&str; CHANNELS] = [
    "Digital CH1 Out Volume",
    "Digital CH2 Out Volume",
    "Digital CH3 Out Volume",
    "Digital CH4 Out Volume",
];
const GAINS: [&str; CHANNELS] = [
    "Analog CH1 Mic Gain Volume",
    "Analog CH2 Mic Gain Volume",
    "Analog CH3 Mic Gain Volume",
    "Analog CH4 Mic Gain Volume",
];

unsafe extern "C" {
    fn snd_ctl_elem_info_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_info_free(info: *mut c_void);
    fn snd_ctl_elem_info_set_interface(info: *mut c_void, iface: c_int);
    fn snd_ctl_elem_info_set_name(info: *mut c_void, name: *const std::ffi::c_char);
    fn snd_ctl_elem_info(ctl: *mut c_void, info: *mut c_void) -> c_int;
    fn snd_ctl_elem_info_get_type(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_get_count(info: *const c_void) -> c_uint;
    fn snd_ctl_elem_info_is_readable(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_is_writable(info: *const c_void) -> c_int;
    fn snd_ctl_elem_info_is_inactive(info: *const c_void) -> c_int;
    fn snd_ctl_elem_value_malloc(out: *mut *mut c_void) -> c_int;
    fn snd_ctl_elem_value_free(value: *mut c_void);
    fn snd_ctl_elem_value_set_interface(value: *mut c_void, iface: c_int);
    fn snd_ctl_elem_value_set_name(value: *mut c_void, name: *const std::ffi::c_char);
    fn snd_ctl_elem_read(ctl: *mut c_void, value: *mut c_void) -> c_int;
    fn snd_ctl_elem_write(ctl: *mut c_void, value: *mut c_void) -> c_int;
    fn snd_ctl_elem_value_get_boolean(value: *const c_void, idx: c_uint) -> c_int;
    fn snd_ctl_elem_value_set_boolean(value: *mut c_void, idx: c_uint, val: c_long);
    fn snd_ctl_elem_value_get_integer(value: *const c_void, idx: c_uint) -> c_long;
}

pub(super) trait Mixer {
    fn switch(&mut self, name: &str) -> Result<bool, OpenError>;
    fn level(&mut self, name: &str) -> Result<i64, OpenError>;
    fn set(&mut self, name: &str, on: bool) -> Result<(), OpenError>;
}

pub(super) struct Routes<M: Mixer> {
    mixer: M,
    restored: bool,
}

fn foreign() -> Vec<String> {
    let ours: Vec<&str> = ROUTES.to_vec();
    INPUTS
        .iter()
        .enumerate()
        .flat_map(|(n, inputs)| {
            inputs
                .iter()
                .map(move |i| format!("O{} I{i} Switch", 26 + n))
        })
        .filter(|name| !ours.contains(&name.as_str()))
        .collect()
}

fn enable_order() -> impl Iterator<Item = &'static str> {
    ENABLES.into_iter().chain(ROUTES)
}

fn restore_order() -> impl Iterator<Item = &'static str> {
    ROUTES.into_iter().chain(ENABLES)
}

impl<M: Mixer> Routes<M> {
    pub(super) fn acquire(mut mixer: M) -> Result<Self, OpenError> {
        for channel in 0..CHANNELS {
            if mixer.level(VOLUMES[channel])? != VOLUME || mixer.level(GAINS[channel])? != GAIN {
                return Err(OpenError::Routing);
            }
        }
        for name in foreign() {
            if mixer.switch(&name)? {
                return Err(OpenError::Routing);
            }
        }
        let mut start = Vec::new();
        for name in enable_order() {
            start.push((name, mixer.switch(name)?));
        }
        let mut wrote = Vec::new();
        for (name, was_on) in start {
            if was_on {
                continue;
            }
            let done = mixer
                .set(name, true)
                .and_then(|()| mixer.switch(name))
                .and_then(|on| if on { Ok(()) } else { Err(OpenError::Routing) });
            wrote.push(name);
            if let Err(error) = done {
                for undo in wrote.iter().rev() {
                    let _ = mixer.set(undo, false);
                }
                return Err(error);
            }
        }
        Ok(Self {
            mixer,
            restored: false,
        })
    }

    pub(super) fn restore(&mut self) -> Result<(), Fault> {
        self.restored = true;
        let mut first = None;
        for name in restore_order() {
            let done = self
                .mixer
                .set(name, false)
                .and_then(|()| self.mixer.switch(name))
                .and_then(|on| if on { Err(OpenError::Routing) } else { Ok(()) });
            if done.is_err() && first.is_none() {
                first = Some(Fault::Routes);
            }
        }
        first.map_or(Ok(()), Err)
    }
}

impl<M: Mixer> Drop for Routes<M> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = self.restore();
        }
    }
}

pub(super) struct Alsa {
    ctl: Control,
}

impl Alsa {
    pub(super) fn open(target: &Target) -> Result<Self, OpenError> {
        Ok(Self {
            ctl: target.open_control()?,
        })
    }

    unsafe fn info(
        &mut self,
        name: &CString,
        kind: c_int,
        writable: bool,
    ) -> Result<(), OpenError> {
        unsafe {
            let info = Owned::new(snd_ctl_elem_info_malloc, snd_ctl_elem_info_free)?;
            snd_ctl_elem_info_set_interface(info.raw, MIXER);
            snd_ctl_elem_info_set_name(info.raw, name.as_ptr());
            check(snd_ctl_elem_info(self.ctl.0, info.raw))?;
            if snd_ctl_elem_info_get_type(info.raw) != kind
                || snd_ctl_elem_info_get_count(info.raw) != 1
                || snd_ctl_elem_info_is_readable(info.raw) == 0
                || (writable && snd_ctl_elem_info_is_writable(info.raw) == 0)
                || snd_ctl_elem_info_is_inactive(info.raw) != 0
            {
                return Err(OpenError::Routing);
            }
        }
        Ok(())
    }

    unsafe fn value(&mut self, name: &CString) -> Result<Owned, OpenError> {
        unsafe {
            let value = Owned::new(snd_ctl_elem_value_malloc, snd_ctl_elem_value_free)?;
            snd_ctl_elem_value_set_interface(value.raw, MIXER);
            snd_ctl_elem_value_set_name(value.raw, name.as_ptr());
            check(snd_ctl_elem_read(self.ctl.0, value.raw))?;
            Ok(value)
        }
    }
}

impl Mixer for Alsa {
    fn switch(&mut self, name: &str) -> Result<bool, OpenError> {
        let name = CString::new(name).map_err(|_| OpenError::Routing)?;
        unsafe {
            self.info(&name, BOOLEAN, true)?;
            let value = self.value(&name)?;
            Ok(snd_ctl_elem_value_get_boolean(value.raw, 0) != 0)
        }
    }

    #[allow(clippy::useless_conversion)]
    fn level(&mut self, name: &str) -> Result<i64, OpenError> {
        let name = CString::new(name).map_err(|_| OpenError::Routing)?;
        unsafe {
            self.info(&name, INTEGER, false)?;
            let value = self.value(&name)?;
            let raw: std::ffi::c_long = snd_ctl_elem_value_get_integer(value.raw, 0);
            Ok(raw.into())
        }
    }

    fn set(&mut self, name: &str, on: bool) -> Result<(), OpenError> {
        let name = CString::new(name).map_err(|_| OpenError::Routing)?;
        unsafe {
            self.info(&name, BOOLEAN, true)?;
            let value = self.value(&name)?;
            snd_ctl_elem_value_set_boolean(value.raw, 0, c_long::from(on));
            check(snd_ctl_elem_write(self.ctl.0, value.raw))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake {
        switches: BTreeMap<String, bool>,
        levels: BTreeMap<String, i64>,
        writes: Vec<(String, bool)>,
        fail_write: Option<(usize, bool)>,
        stuck: Vec<String>,
        missing: Vec<String>,
    }

    impl Fake {
        fn new() -> Self {
            let mut fake = Self::default();
            for name in foreign().into_iter().chain(ROUTES.map(String::from)) {
                fake.switches.insert(name, false);
            }
            for name in ENABLES {
                fake.switches.insert(name.into(), false);
            }
            for name in VOLUMES {
                fake.levels.insert(name.into(), VOLUME);
            }
            for name in GAINS {
                fake.levels.insert(name.into(), GAIN);
            }
            fake
        }
    }

    struct Shared(std::rc::Rc<std::cell::RefCell<Fake>>);

    impl Mixer for Shared {
        fn switch(&mut self, name: &str) -> Result<bool, OpenError> {
            let fake = self.0.borrow();
            if fake.missing.iter().any(|m| m == name) {
                return Err(OpenError::Routing);
            }
            fake.switches.get(name).copied().ok_or(OpenError::Routing)
        }

        fn level(&mut self, name: &str) -> Result<i64, OpenError> {
            self.0
                .borrow()
                .levels
                .get(name)
                .copied()
                .ok_or(OpenError::Routing)
        }

        fn set(&mut self, name: &str, on: bool) -> Result<(), OpenError> {
            let mut fake = self.0.borrow_mut();
            let index = fake.writes.len();
            fake.writes.push((name.into(), on));
            if let Some((nth, _)) = fake.fail_write
                && nth == index
            {
                return Err(OpenError::Backend(Fault::Errno(-5)));
            }
            if !fake.stuck.iter().any(|s| s == name) {
                fake.switches.insert(name.into(), on);
            }
            Ok(())
        }
    }

    fn rig() -> (std::rc::Rc<std::cell::RefCell<Fake>>, Shared) {
        let fake = std::rc::Rc::new(std::cell::RefCell::new(Fake::new()));
        (fake.clone(), Shared(fake))
    }

    fn order(fake: &std::rc::Rc<std::cell::RefCell<Fake>>) -> Vec<(String, bool)> {
        fake.borrow().writes.clone()
    }

    fn on(fake: &std::rc::Rc<std::cell::RefCell<Fake>>) -> Vec<String> {
        fake.borrow()
            .switches
            .iter()
            .filter(|(_, on)| **on)
            .map(|(name, _)| name.clone())
            .collect()
    }

    #[test]
    fn acquire_writes_enables_before_routes_and_restore_reverses() {
        let (fake, mixer) = rig();
        let mut routes = Routes::acquire(mixer).unwrap();
        let wrote: Vec<_> = order(&fake).into_iter().map(|(name, _)| name).collect();
        let expected: Vec<String> = enable_order().map(String::from).collect();
        assert_eq!(wrote, expected);
        assert_eq!(on(&fake).len(), 8);
        fake.borrow_mut().writes.clear();
        routes.restore().unwrap();
        let wrote: Vec<_> = order(&fake).into_iter().map(|(name, _)| name).collect();
        let expected: Vec<String> = restore_order().map(String::from).collect();
        assert_eq!(wrote, expected);
        assert!(order(&fake).iter().all(|(_, on)| !on));
        assert!(on(&fake).is_empty());
    }

    #[test]
    fn restore_runs_on_drop_once() {
        let (fake, mixer) = rig();
        drop(Routes::acquire(mixer).unwrap());
        assert!(on(&fake).is_empty());
        let (fake, mixer) = rig();
        let mut routes = Routes::acquire(mixer).unwrap();
        routes.restore().unwrap();
        let before = order(&fake).len();
        drop(routes);
        assert_eq!(order(&fake).len(), before);
    }

    #[test]
    fn a_foreign_route_refuses_without_writing() {
        for name in foreign() {
            let (fake, mixer) = rig();
            fake.borrow_mut().switches.insert(name, true);
            assert!(matches!(Routes::acquire(mixer), Err(OpenError::Routing)));
            assert!(order(&fake).is_empty());
        }
    }

    #[test]
    fn a_wrong_volume_or_gain_refuses_without_writing() {
        for name in VOLUMES.into_iter().chain(GAINS) {
            for value in [-1, 0, 1, 200, 202, 255] {
                let (fake, mixer) = rig();
                let right = fake.borrow().levels[name];
                if value == right {
                    continue;
                }
                fake.borrow_mut().levels.insert(name.into(), value);
                assert!(matches!(Routes::acquire(mixer), Err(OpenError::Routing)));
                assert!(order(&fake).is_empty());
            }
        }
    }

    #[test]
    fn a_missing_element_refuses_without_writing() {
        for name in VOLUMES.into_iter().chain(GAINS) {
            let (fake, mixer) = rig();
            fake.borrow_mut().levels.remove(name);
            assert!(Routes::acquire(mixer).is_err());
            assert!(order(&fake).is_empty());
        }
        for name in enable_order() {
            let (fake, mixer) = rig();
            fake.borrow_mut().missing.push(name.into());
            assert!(Routes::acquire(mixer).is_err());
            assert!(order(&fake).is_empty());
        }
    }

    #[test]
    fn crash_leftovers_are_taken_over_and_only_missing_ones_are_written() {
        for mask in 0..256u32 {
            let (fake, mixer) = rig();
            let names: Vec<&str> = enable_order().collect();
            for (bit, name) in names.iter().enumerate() {
                fake.borrow_mut()
                    .switches
                    .insert((*name).into(), mask >> bit & 1 == 1);
            }
            let mut routes = Routes::acquire(mixer).unwrap();
            let written = order(&fake);
            assert_eq!(written.len(), 8 - mask.count_ones() as usize);
            assert!(written.iter().all(|(_, on)| *on));
            assert_eq!(on(&fake).len(), 8);
            routes.restore().unwrap();
            assert!(on(&fake).is_empty());
        }
    }

    #[test]
    fn a_failed_write_restores_what_this_guard_wrote() {
        for nth in 0..8 {
            let (fake, mixer) = rig();
            fake.borrow_mut().fail_write = Some((nth, true));
            assert!(matches!(
                Routes::acquire(mixer),
                Err(OpenError::Backend(Fault::Errno(-5)))
            ));
            assert!(on(&fake).is_empty());
            let writes = order(&fake);
            let failed = &writes[nth];
            assert!(failed.1);
            let undone: Vec<_> = writes[nth + 1..].iter().map(|(n, _)| n.clone()).collect();
            let mut expected: Vec<String> =
                enable_order().take(nth + 1).map(String::from).collect();
            expected.reverse();
            assert_eq!(undone, expected);
        }
    }

    #[test]
    fn leftovers_stay_when_a_later_write_fails() {
        let (fake, mixer) = rig();
        fake.borrow_mut().switches.insert(ENABLES[0].into(), true);
        fake.borrow_mut().fail_write = Some((1, true));
        assert!(Routes::acquire(mixer).is_err());
        assert!(fake.borrow().switches[ENABLES[0]]);
    }

    #[test]
    fn a_read_back_mismatch_fails_and_restores() {
        for name in enable_order() {
            let (fake, mixer) = rig();
            fake.borrow_mut().stuck.push(name.into());
            assert!(matches!(Routes::acquire(mixer), Err(OpenError::Routing)));
            assert!(on(&fake).is_empty());
        }
    }

    #[test]
    fn a_failed_restore_is_reported_and_the_rest_still_runs() {
        let (fake, mixer) = rig();
        let mut routes = Routes::acquire(mixer).unwrap();
        fake.borrow_mut().stuck.push(ROUTES[1].into());
        assert_eq!(routes.restore(), Err(Fault::Routes));
        let left = on(&fake);
        assert_eq!(left, vec![ROUTES[1].to_string()]);
    }

    #[test]
    fn the_foreign_list_covers_every_switch_but_ours() {
        let foreign = foreign();
        let total: usize = INPUTS.iter().map(|row| row.len()).sum();
        assert_eq!(foreign.len(), total - ROUTES.len());
        assert!(ROUTES.iter().all(|name| !foreign.iter().any(|f| f == name)));
        assert!(
            ENABLES
                .iter()
                .all(|name| !foreign.iter().any(|f| f == name))
        );
    }
}
