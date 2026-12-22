use crate::{
    input::{Action, Button, Event},
    ring::{MODULES, Rgb},
};

pub const READY: Rgb = Rgb::new(0, 0, 255);
pub const WAITING: Rgb = Rgb::new(0, 255, 255);
pub const WAITING_DIM: Rgb = Rgb::new(0, 128, 128);
pub const SPEAKING: Rgb = Rgb::new(0, 40, 40);
pub const ERROR: Rgb = Rgb::new(255, 96, 0);
pub const VOLUME: Rgb = Rgb::new(255, 255, 255);

pub type Frame = [Rgb; MODULES];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mute {
    #[default]
    Unknown,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Voice {
    #[default]
    Idle,
    Ready,
    Waiting,
    Speaking,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    NotYet,
    Running,
    Over,
}

impl Voice {
    pub fn from_phase(phase: &str, capture: Capture) -> Option<Voice> {
        match phase {
            "idle" | "aborting" | "draining" => Some(Voice::Idle),
            "starting" | "requested" | "streaming" => Some(match capture {
                Capture::NotYet => Voice::Idle,
                Capture::Running => Voice::Ready,
                Capture::Over => Voice::Waiting,
            }),
            "awaiting the end" => Some(Voice::Waiting),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume(u8);

impl Volume {
    pub const STEP: u8 = 5;

    pub fn new(percent: u8) -> Option<Volume> {
        (percent <= 100).then_some(Volume(percent))
    }

    pub fn percent(self) -> u8 {
        self.0
    }

    pub fn after(self, event: Event) -> Option<Volume> {
        match event {
            Event::Button(_, Action::Release) => None,
            Event::Button(Button::VolumeUp, _) => Some(Volume((self.0 + Self::STEP).min(100))),
            Event::Button(Button::VolumeDown, _) => Some(Volume(self.0.saturating_sub(Self::STEP))),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub mute: Mute,
    pub voice: Voice,
    pub volume: Option<Volume>,
    pub dim: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Unknown,
    Measured([usize; MODULES]),
}

impl Order {
    pub fn measured(positions: [usize; MODULES]) -> Option<Order> {
        (0..MODULES)
            .all(|m| positions.contains(&m))
            .then_some(Order::Measured(positions))
    }
}

fn volume(volume: Volume, order: &Order) -> Frame {
    let percent = usize::from(volume.0);
    match order {
        Order::Unknown => {
            let level = (percent * 255).div_ceil(100) as u8;
            let dim = |v: u8| (u16::from(v) * u16::from(level)).div_ceil(255) as u8;
            [Rgb::new(dim(VOLUME.red), dim(VOLUME.green), dim(VOLUME.blue)); MODULES]
        }
        Order::Measured(positions) => {
            let mut frame = [Rgb::OFF; MODULES];
            for module in &positions[..(percent * MODULES).div_ceil(100)] {
                frame[*module] = VOLUME;
            }
            frame
        }
    }
}

pub fn frame(state: &State, order: &Order) -> Option<Frame> {
    if state.mute != Mute::Off {
        return None;
    }
    match (state.voice, state.volume) {
        (Voice::Ready, _) => Some([READY; MODULES]),
        (Voice::Error, _) => Some([ERROR; MODULES]),
        (_, Some(v)) => Some(volume(v, order)),
        (Voice::Speaking, None) => Some([SPEAKING; MODULES]),
        (Voice::Waiting, None) if state.dim => Some([WAITING_DIM; MODULES]),
        (Voice::Waiting, None) => Some([WAITING; MODULES]),
        (Voice::Idle, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_scenes_light_only_while_unmuted_and_differ_from_the_others() {
        let order = Order::Unknown;
        for mute in [Mute::On, Mute::Unknown] {
            for voice in [Voice::Speaking, Voice::Error] {
                let state = State {
                    mute,
                    voice,
                    ..State::default()
                };
                assert_eq!(frame(&state, &order), None);
            }
        }
        let shown = |voice| {
            frame(
                &State {
                    mute: Mute::Off,
                    voice,
                    ..State::default()
                },
                &order,
            )
        };
        assert_eq!(shown(Voice::Speaking), Some([SPEAKING; MODULES]));
        assert_eq!(shown(Voice::Error), Some([ERROR; MODULES]));
        assert_ne!(SPEAKING, WAITING);
        assert_ne!(SPEAKING, WAITING_DIM);
        assert_ne!(ERROR, Rgb::new(255, 0, 0));
        assert_eq!(shown(Voice::Idle), None);
    }
}
