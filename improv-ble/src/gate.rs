use crate::backend::{Clock, Timed};
use opendot_peripherals::{
    input::{Action, Button, Event, EventDevice, InputInfo, Inputs, Polarity},
    kernel::Evdev,
};
use std::{fs::File, io, path::Path, time::Duration};

const READS: usize = 8;

pub trait ButtonDevice: EventDevice {
    fn wait(&self, timeout: Duration) -> io::Result<bool>;
}

pub struct Panel {
    events: Evdev,
    _owner: File,
}

impl Panel {
    pub fn claim(path: &Path) -> io::Result<Self> {
        let owner = File::open(path)?;
        owner.try_lock()?;
        Ok(Self {
            events: Evdev::open(path)?,
            _owner: owner,
        })
    }
}

impl EventDevice for Panel {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        self.events.device_number()
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        self.events.query(request, buf)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.events.read(buf)
    }
}

impl ButtonDevice for Panel {
    fn wait(&self, timeout: Duration) -> io::Result<bool> {
        self.events.wait(timeout)
    }
}

pub struct Gate<D> {
    keys: Inputs<D>,
    awaiting_switch: bool,
}

impl<D: ButtonDevice> Gate<D> {
    pub fn new(device: D, info: &InputInfo) -> io::Result<Self> {
        let keys =
            Inputs::new_monotonic(device, info, Polarity::Unverified).map_err(io::Error::other)?;
        Ok(Self {
            awaiting_switch: keys.held(Button::Mute),
            keys,
        })
    }

    pub fn events(&mut self, clock: &Clock<'_>, timeout: Duration) -> io::Result<Vec<Timed>> {
        self.keys.device().wait(timeout)?;
        let mut events = Vec::new();
        for _ in 0..READS {
            let batch = self.keys.read_timed().map_err(io::Error::other)?;
            self.awaiting_switch |= self.keys.mute_press_seen() || self.keys.mute_key_active();
            events.extend(batch);
            if !self.keys.device().wait(Duration::ZERO)? {
                return Ok(self.admit(clock, events));
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    fn admit(&mut self, clock: &Clock<'_>, events: Vec<Timed>) -> Vec<Timed> {
        let lost = events.iter().any(|&(_, event)| event == Event::Lost);
        if lost || !self.keys.at_report_boundary() {
            return vec![(clock(), Event::Lost)];
        }
        for &(_, event) in &events {
            match event {
                Event::Button(Button::Mute, Action::Press) => self.awaiting_switch = true,
                Event::MuteSwitch(_) => self.awaiting_switch = false,
                _ => {}
            }
        }
        let action = events
            .iter()
            .any(|&(_, event)| matches!(event, Event::Button(Button::Action, _)));
        if action && (self.awaiting_switch || self.keys.mute_key_active()) {
            return vec![(clock(), Event::Lost)];
        }
        events
    }
}
