use crate::{
    indicator::{Change, Leds},
    input::{
        Action, Button, EVENT_BYTES, EVIOCGBIT_KEY, EVIOCGBIT_SW, EVIOCGID, EVIOCGKEY, EVIOCGNAME,
        EVIOCGPHYS, EVIOCGSW, EventDevice, InputInfo, SW_MUTE_DEVICE,
    },
    ring::{Chip, Color, MAX, MODULES, Module, ModuleState, Ring},
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_SW: u16 = 5;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const ENODEV: i32 = 19;

pub fn ring(chip: Chip) -> Ring {
    let (channels, brightness) = match chip {
        Chip::Lp5036 => ([Color::Green, Color::Red, Color::Blue], 0),
        Chip::Is31fl3246 => ([Color::Red, Color::Green, Color::Blue], MAX),
    };
    let modules = (0..MODULES)
        .map(|i| Module {
            name: format!("{}:ledmod_{i}", chip.name()),
            channels,
            state: ModuleState {
                brightness,
                intensity: [0; 3],
            },
        })
        .collect();
    Ring { chip, modules }
}

pub fn input_info() -> InputInfo {
    InputInfo {
        event: "event0".into(),
        device: (13, 64),
        name: "gpio-keys".into(),
        phys: "gpio-keys/input0".into(),
        id: [0x19, 1, 1, 0x100],
    }
}

#[derive(Default)]
struct Keys {
    pressed: Vec<u16>,
    set: bool,
    unplugged: bool,
    events: VecDeque<[u8; EVENT_BYTES]>,
}

impl Keys {
    fn flush(&mut self, kind: u16) {
        let mut pending = true;
        self.events.retain(|record| {
            let at = EVENT_BYTES - 8;
            let event = u16::from_ne_bytes([record[at], record[at + 1]]);
            if event == kind {
                return false;
            }
            let code = u16::from_ne_bytes([record[at + 2], record[at + 3]]);
            if event == EV_SYN && code == SYN_REPORT {
                return std::mem::take(&mut pending);
            }
            pending = true;
            true
        });
    }

    fn button(&mut self, button: Button, action: Action) {
        let code = button.code();
        let value = match action {
            Action::Press => 1,
            Action::Repeat => 2,
            Action::Release => 0,
        };
        if value != 2 {
            self.pressed.retain(|c| *c != code);
        }
        if value == 1 {
            self.pressed.push(code);
        }
        self.push(EV_KEY, code, value);
    }

    fn switch(&mut self, set: bool) {
        self.set = set;
        self.push(EV_SW, SW_MUTE_DEVICE, set.into());
    }

    fn push(&mut self, kind: u16, code: u16, value: i32) {
        let mut event = [0; EVENT_BYTES];
        let (_, rest) = event.split_at_mut(EVENT_BYTES - 8);
        rest[..2].copy_from_slice(&kind.to_ne_bytes());
        rest[2..4].copy_from_slice(&code.to_ne_bytes());
        rest[4..].copy_from_slice(&value.to_ne_bytes());
        self.events.push_back(event);
    }
}

#[derive(Clone, Default)]
pub struct SimulatedInput(Arc<Mutex<Keys>>);

impl SimulatedInput {
    fn lock(&self) -> MutexGuard<'_, Keys> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn button(&self, button: Button, action: Action) {
        let mut keys = self.lock();
        keys.button(button, action);
        keys.push(EV_SYN, SYN_REPORT, 0);
    }

    pub fn pending_button(&self, button: Button, action: Action) {
        self.lock().button(button, action);
    }

    pub fn switch(&self, set: bool) {
        let mut keys = self.lock();
        keys.switch(set);
        keys.push(EV_SYN, SYN_REPORT, 0);
    }

    pub fn pending_switch(&self, set: bool) {
        self.lock().switch(set);
    }

    pub fn lose_events(&self) {
        let mut keys = self.lock();
        keys.events.clear();
        keys.push(EV_SYN, SYN_DROPPED, 0);
    }

    pub fn report(&self) {
        self.lock().push(EV_SYN, SYN_REPORT, 0);
    }

    pub fn unplug(&self) {
        let mut keys = self.lock();
        keys.events.clear();
        keys.unplugged = true;
    }

    pub fn plug(&self) {
        self.lock().unplugged = false;
    }

    pub fn pending(&self) -> bool {
        let keys = self.lock();
        keys.unplugged || !keys.events.is_empty()
    }
}

fn set_bits(buf: &mut [u8], codes: &[u16]) {
    for code in codes {
        buf[usize::from(code / 8)] |= 1 << (code % 8);
    }
}

impl EventDevice for SimulatedInput {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        Ok(input_info().device)
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        let mut keys = self.lock();
        if keys.unplugged {
            return Err(io::Error::from_raw_os_error(ENODEV));
        }
        let info = input_info();
        buf.fill(0);
        match request {
            EVIOCGID => {
                for (bytes, value) in buf.as_chunks_mut::<2>().0.iter_mut().zip(info.id) {
                    *bytes = value.to_ne_bytes();
                }
            }
            EVIOCGNAME => buf[..info.name.len()].copy_from_slice(info.name.as_bytes()),
            EVIOCGPHYS => buf[..info.phys.len()].copy_from_slice(info.phys.as_bytes()),
            EVIOCGBIT_KEY => set_bits(buf, &Button::ALL.map(Button::code)),
            EVIOCGBIT_SW => set_bits(buf, &[SW_MUTE_DEVICE]),
            EVIOCGKEY => {
                keys.flush(EV_KEY);
                set_bits(buf, &keys.pressed);
            }
            EVIOCGSW => {
                keys.flush(EV_SW);
                if keys.set {
                    set_bits(buf, &[SW_MUTE_DEVICE]);
                }
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        Ok(buf.len())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut keys = self.lock();
        if keys.unplugged {
            return Err(io::Error::from_raw_os_error(ENODEV));
        }
        if keys.events.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut read = 0;
        for record in buf.as_chunks_mut::<EVENT_BYTES>().0 {
            let Some(event) = keys.events.pop_front() else {
                break;
            };
            *record = event;
            read += EVENT_BYTES;
        }
        Ok(read)
    }
}

pub struct SimulatedLeds {
    modules: BTreeMap<String, ModuleState>,
    writes: Vec<(String, Change)>,
    failing: Option<(String, u32)>,
    delay: Duration,
    peak: u32,
}

impl SimulatedLeds {
    pub fn new(ring: &Ring) -> Self {
        SimulatedLeds {
            modules: ring
                .modules
                .iter()
                .map(|m| (m.name.clone(), m.state))
                .collect(),
            writes: Vec::new(),
            failing: None,
            delay: Duration::ZERO,
            peak: 0,
        }
    }

    pub fn fail_writes(&mut self, module: &str, times: u32) {
        self.failing = Some((module.into(), times));
    }

    pub fn delay_writes(&mut self, delay: Duration) {
        self.delay = delay;
    }

    pub fn set(&mut self, module: &str, state: ModuleState) {
        self.modules.insert(module.into(), state);
    }

    pub fn take_writes(&mut self) -> Vec<(String, Change)> {
        std::mem::take(&mut self.writes)
    }

    pub fn peak(&self) -> u32 {
        self.peak
    }
}

impl Leds for SimulatedLeds {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        self.modules
            .get(module)
            .copied()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }
        if let Some((name, times)) = &mut self.failing
            && name == module
            && *times > 0
        {
            *times -= 1;
            return Err(io::Error::other("simulated write error"));
        }
        let state = self
            .modules
            .get_mut(module)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        match change {
            Change::Intensity(v) if v.iter().all(|v| *v <= MAX) => state.intensity = v,
            Change::Brightness(v) if v <= MAX => state.brightness = v,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        for value in state.intensity {
            self.peak = self.peak.max((value * state.brightness).div_ceil(MAX));
        }
        self.writes.push((module.into(), change));
        Ok(())
    }
}
