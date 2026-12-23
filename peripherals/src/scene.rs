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
pub const TIMER: Rgb = Rgb::new(160, 0, 255);
pub const RINGING: [u8; 8] = [255, 208, 144, 80, 40, 80, 144, 208];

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
    Countdown(u8),
    Ringing(u8),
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

fn dimmed(color: Rgb, level: u8) -> Rgb {
    let dim = |v: u8| (u16::from(v) * u16::from(level)).div_ceil(255) as u8;
    Rgb::new(dim(color.red), dim(color.green), dim(color.blue))
}

fn countdown(left: u8, order: &Order) -> Frame {
    let left = usize::from(left).clamp(1, MODULES);
    match order {
        Order::Unknown => [dimmed(TIMER, (left * 255).div_ceil(MODULES) as u8); MODULES],
        Order::Measured(positions) => {
            let mut frame = [Rgb::OFF; MODULES];
            for module in &positions[..left] {
                frame[*module] = TIMER;
            }
            frame
        }
    }
}

fn ringing(step: u8) -> Frame {
    [dimmed(TIMER, RINGING[usize::from(step) % RINGING.len()]); MODULES]
}

fn volume(volume: Volume, order: &Order) -> Frame {
    let percent = usize::from(volume.0);
    match order {
        Order::Unknown => {
            let level = (percent * 255).div_ceil(100) as u8;
            [dimmed(VOLUME, level); MODULES]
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
        (Voice::Countdown(left), None) => Some(countdown(left, order)),
        (Voice::Ringing(step), None) => Some(ringing(step)),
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

    fn timer(voice: Voice, mute: Mute, order: &Order) -> Option<Frame> {
        frame(
            &State {
                mute,
                voice,
                ..State::default()
            },
            order,
        )
    }

    #[test]
    fn every_timer_frame_is_deterministic_and_dark_while_muted() {
        let mut positions = [0; MODULES];
        for (index, position) in positions.iter_mut().enumerate() {
            *position = (index * 5) % MODULES;
        }
        let measured = Order::measured(positions).unwrap();
        for order in [&Order::Unknown, &measured] {
            for value in 0..=u8::MAX {
                for voice in [Voice::Countdown(value), Voice::Ringing(value)] {
                    let shown = timer(voice, Mute::Off, order).unwrap();
                    assert_eq!(timer(voice, Mute::Off, order), Some(shown));
                    assert!(shown.iter().any(|led| *led != Rgb::OFF));
                    assert!(shown.iter().all(|led| led.green == 0));
                    assert_eq!(timer(voice, Mute::On, order), None);
                    assert_eq!(timer(voice, Mute::Unknown, order), None);
                }
            }
        }
    }

    #[test]
    fn a_countdown_loses_one_module_or_one_level_at_a_time() {
        let positions = std::array::from_fn(|index| MODULES - 1 - index);
        let measured = Order::measured(positions).unwrap();
        let mut last = 0;
        for left in 1..=MODULES as u8 {
            let shown = timer(Voice::Countdown(left), Mute::Off, &measured).unwrap();
            let lit: Vec<usize> = (0..MODULES).filter(|m| shown[*m] == TIMER).collect();
            assert_eq!(lit.len(), usize::from(left));
            assert_eq!(
                lit,
                (MODULES - usize::from(left)..MODULES).collect::<Vec<_>>()
            );
            let level = timer(Voice::Countdown(left), Mute::Off, &Order::Unknown).unwrap();
            assert!(level[0].blue > last);
            assert_eq!(level, [level[0]; MODULES]);
            last = level[0].blue;
        }
        assert_eq!(last, TIMER.blue);
    }

    #[test]
    fn a_ringing_ring_breathes_and_repeats() {
        let step = |step| timer(Voice::Ringing(step), Mute::Off, &Order::Unknown).unwrap()[0];
        for index in 0..RINGING.len() as u8 {
            assert_ne!(step(index), step(index + 1));
            assert_eq!(step(index), step(index + RINGING.len() as u8));
        }
        for other in [READY, WAITING, WAITING_DIM, SPEAKING, ERROR, VOLUME] {
            assert_ne!(TIMER, other);
        }
    }
}
