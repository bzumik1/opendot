use super::{Session, State};
use crate::{
    input::{Action, Button, Event, InputInfo, Inputs, Polarity},
    kernel::Evdev,
    scene::Mute,
};
use std::{io, path::Path, time::Duration};

fn now() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0
        || time.tv_sec < 0
        || !(0..1_000_000_000).contains(&time.tv_nsec)
    {
        return Duration::MAX;
    }
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Idle,
    Assist,
    Window,
}

pub struct Buttons {
    keys: Inputs<Evdev>,
    session: Session,
    awaiting_switch: bool,
}

impl Buttons {
    pub fn open(path: &Path, info: &InputInfo, polarity: Polarity) -> io::Result<Self> {
        let device = Evdev::open(path)?;
        device.claim_buttons()?;
        let keys = Inputs::new_monotonic(device, info, polarity).map_err(io::Error::other)?;
        Ok(Self {
            awaiting_switch: keys.held(Button::Mute),
            keys,
            session: Session::default(),
        })
    }

    fn drain(keys: &mut Inputs<Evdev>, awaiting: &mut bool) -> io::Result<Vec<(Duration, Event)>> {
        let mut events = Vec::new();
        for _ in 0..8 {
            let batch = keys.read_timed().map_err(io::Error::other)?;
            *awaiting |= keys.mute_press_seen() || keys.mute_key_active();
            events.extend(batch);
            if keys.device().wait(Duration::ZERO)? {
                continue;
            }
            if !keys.at_report_boundary() || events.iter().any(|e| e.1 == Event::Lost) {
                return Ok(vec![(now(), Event::Lost)]);
            }
            for &(_, event) in &events {
                match event {
                    Event::Button(Button::Mute, Action::Press) => *awaiting = true,
                    Event::MuteSwitch(_) => *awaiting = false,
                    _ => {}
                }
            }
            if (*awaiting || keys.mute_key_active())
                && events
                    .iter()
                    .any(|e| matches!(e.1, Event::Button(Button::Action, _)))
            {
                return Ok(vec![(now(), Event::Lost)]);
            }
            return Ok(events);
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    pub fn action_pending(&self) -> bool {
        self.session.pressed.is_some()
    }

    pub fn mute(&self) -> Mute {
        if self.awaiting_switch || self.keys.mute_key_active() {
            Mute::Unknown
        } else {
            self.keys.mute()
        }
    }

    pub fn cancel_window(&mut self) {
        self.session.close();
    }

    pub fn poll_action(
        &mut self,
        timeout: Duration,
    ) -> io::Result<(Decision, Option<Duration>, bool)> {
        let mut pressed = None;
        let mut clean = true;
        let decision = self.read(timeout, |events| {
            for &(at, event) in events {
                match event {
                    Event::Button(Button::Action, Action::Press) => {
                        pressed = Some(at);
                    }
                    Event::Button(Button::Mute, _) | Event::MuteSwitch(_) | Event::Lost => {
                        clean = false
                    }
                    _ => {}
                }
            }
        })?;
        if decision == Decision::Window {
            self.cancel_window();
        }
        Ok((decision, pressed, clean && self.mute() == Mute::Off))
    }

    pub fn poll(&mut self, timeout: Duration) -> io::Result<Decision> {
        let result = self.read(timeout, |_| {});
        if result.is_err() {
            self.session.close();
        }
        result
    }

    fn read(
        &mut self,
        timeout: Duration,
        observe: impl FnOnce(&[(Duration, Event)]),
    ) -> io::Result<Decision> {
        if self.session.window.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.keys.device().wait(timeout)?;
        let events = Self::drain(&mut self.keys, &mut self.awaiting_switch)?;
        let time = now();
        if time == Duration::MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        observe(&events);
        let assist = self.session.route_batch(time, &events);
        Ok(
            if self.session.poll(time) == Some(State::AuthorizationRequired) {
                Decision::Window
            } else if assist && self.keys.mute() == Mute::Off {
                Decision::Assist
            } else {
                Decision::Idle
            },
        )
    }

    #[cfg(feature = "improv-store")]
    pub fn serve_window(&mut self, controller: u16, stop: impl Fn() -> bool) -> io::Result<()> {
        use super::{radio::Radio, wifi::saved_trial};
        if let Err(error) = super::store::Store::check_writable() {
            self.session.close();
            return Err(error);
        }
        let time = now();
        if stop()
            || self.session.poll(time) != Some(State::AuthorizationRequired)
            || time.saturating_sub(self.session.authorize_after) > super::MAX_INPUT_AGE
        {
            self.session.close();
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut radio = Radio::open(&mut self.session, controller, now)?;
        loop {
            self.keys.device().wait(Duration::from_millis(20))?;
            if stop() {
                return radio.close();
            }
            let events = Self::drain(&mut self.keys, &mut self.awaiting_switch)?;
            let Some(next) = radio.step(now, &events, saved_trial)? else {
                return Ok(());
            };
            radio = next;
        }
    }
}
