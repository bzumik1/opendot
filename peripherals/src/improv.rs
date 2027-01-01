#[cfg(target_os = "linux")]
pub mod buttons;
mod discovery;
pub mod gatt;
#[cfg(target_os = "linux")]
pub mod lease;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
mod listener;
#[cfg(target_os = "linux")]
mod mgmt;
mod packet;
#[cfg(target_os = "linux")]
pub mod radio;
#[cfg(all(target_os = "linux", feature = "improv-read"))]
pub mod store;
#[cfg(target_os = "linux")]
pub mod wifi;
#[cfg(target_os = "linux")]
mod wpa;

use crate::input::{Action, Button, Event};
pub use packet::Settings;
use std::{sync::Arc, time::Duration};

#[cfg(all(test, target_os = "linux"))]
static FORK: std::sync::RwLock<()> = std::sync::RwLock::new(());

const MAX_INPUT_AGE: Duration = Duration::from_millis(250);
const WINDOW: Duration = Duration::from_secs(300);
const AUTHORIZATION: Duration = Duration::from_secs(60);
const CONNECTION: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    AuthorizationRequired = 1,
    Authorized = 2,
    Provisioning = 3,
    Provisioned = 4,
}

impl State {
    pub fn service_data(self) -> [u8; 6] {
        [self as u8, 0, 0, 0, 0, 0]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Error {
    InvalidPacket = 1,
    UnknownCommand = 2,
    UnableToConnect = 3,
    NotAuthorized = 4,
}

pub struct Attempt(Arc<()>);

struct Pending {
    id: Arc<()>,
    deadline: Duration,
}

struct Window {
    end: Duration,
    authorized: Option<Duration>,
    pending: Option<Pending>,
}

#[derive(Default)]
pub struct Session {
    last: Duration,
    last_edge: Duration,
    authorize_after: Duration,
    pressed: Option<Duration>,
    window: Option<Window>,
}

impl Session {
    pub fn close(&mut self) {
        self.last_edge = self.last_edge.max(self.last);
        self.window = None;
        self.pressed = None;
    }

    pub fn poll(&mut self, now: Duration) -> Option<State> {
        if now < self.last {
            self.close();
            return None;
        }
        self.last = now;
        let window = self.window.as_mut()?;
        if now >= window.end {
            self.close();
            return None;
        }
        if window.authorized.is_some_and(|end| now >= end) {
            self.authorize_after = window.authorized.unwrap();
            window.authorized = None;
        }
        if let Some(pending) = &window.pending {
            if now < pending.deadline {
                return Some(State::Provisioning);
            }
            window.pending = None;
        }
        Some(if window.authorized.is_some() {
            State::Authorized
        } else {
            State::AuthorizationRequired
        })
    }

    pub fn input(&mut self, now: Duration, event: Event) {
        let _ = self.route(now, event);
    }

    pub fn cancel_gesture(&mut self) {
        self.pressed = None;
    }

    #[must_use]
    pub fn route(&mut self, now: Duration, event: Event) -> bool {
        self.route_batch(now, &[(now, event)])
    }

    #[must_use]
    pub fn route_batch(&mut self, now: Duration, events: &[(Duration, Event)]) -> bool {
        if now < self.last {
            self.close();
            return false;
        }
        let state = self.poll(now);
        let mut interrupted = false;
        let mut presses = usize::from(self.pressed.is_some());
        let mut releases = 0;
        for &(at, event) in events {
            if at < self.last_edge || at > now || now - at > MAX_INPUT_AGE || event == Event::Lost {
                self.close();
                return false;
            }
            self.last_edge = at;
            match event {
                Event::Button(Button::Mute, _) | Event::MuteSwitch(_) => interrupted = true,
                Event::Button(Button::Action, Action::Press) => presses += 1,
                Event::Button(Button::Action, Action::Release) => releases += 1,
                _ => {}
            }
        }
        if presses > 1 || releases > 1 {
            self.close();
            return false;
        }
        if interrupted {
            self.cancel_gesture();
            return false;
        }
        let mut assist = false;
        for &(at, event) in events {
            assist |= self.edge(at, event, state);
        }
        assist
    }

    fn edge(&mut self, now: Duration, event: Event, state: Option<State>) -> bool {
        match event {
            Event::Button(Button::Action, Action::Press) => {
                self.pressed = Some(now);
            }
            Event::Button(Button::Action, Action::Release) => {
                let Some(start) = self.pressed.take() else {
                    return false;
                };
                let held = now - start;
                if held >= Duration::from_secs(5) {
                    if self.window.is_some() {
                        self.close();
                    } else if held <= Duration::from_secs(15)
                        && let Some(end) = now.checked_add(WINDOW)
                    {
                        self.authorize_after = now;
                        self.window = Some(Window {
                            end,
                            authorized: None,
                            pending: None,
                        });
                    }
                } else if held <= Duration::from_secs(1) && state.is_none() {
                    return true;
                } else if held <= Duration::from_secs(1)
                    && start >= self.authorize_after
                    && state == Some(State::AuthorizationRequired)
                    && let Some(window) = &mut self.window
                {
                    window.authorized = Some(now.saturating_add(AUTHORIZATION).min(window.end));
                }
            }
            _ => {}
        }
        false
    }

    pub fn begin<'a>(
        &mut self,
        now: Duration,
        packet: &'a [u8],
    ) -> Result<(Attempt, Settings<'a>), Error> {
        if self.poll(now) != Some(State::Authorized) || self.pressed.is_some() {
            return Err(Error::NotAuthorized);
        }
        let settings = packet::parse(packet)?;
        let window = self.window.as_mut().ok_or(Error::NotAuthorized)?;
        let id = Arc::new(());
        window.pending = Some(Pending {
            id: Arc::clone(&id),
            deadline: now.saturating_add(CONNECTION).min(window.end),
        });
        Ok((Attempt(id), settings))
    }

    pub fn active(&mut self, now: Duration, attempt: &Attempt) -> bool {
        self.poll(now) == Some(State::Provisioning)
            && self
                .window
                .as_ref()
                .and_then(|w| w.pending.as_ref())
                .is_some_and(|pending| Arc::ptr_eq(&pending.id, &attempt.0))
    }

    pub fn finish(
        &mut self,
        now: Duration,
        attempt: Attempt,
        persisted: bool,
    ) -> Result<(State, [u8; 3]), Error> {
        if !self.active(now, &attempt) {
            return Err(Error::NotAuthorized);
        }
        if !persisted {
            if let Some(window) = &mut self.window {
                window.pending = None;
            }
            return Err(Error::UnableToConnect);
        }
        self.close();
        Ok((State::Provisioned, [1, 0, 1]))
    }
}
